//! Post-processing as the scheduler drives it.
//!
//! The processor runs on a thread of its own, inside the engine's rayon pool. What it reports
//! becomes the job's state, its progress fraction and its events. When it asks for PAR2
//! recovery volumes, they are fetched by the machinery that fetched everything else, and it
//! runs again. Those volumes are fetched with the download slot borrowed from the job that holds
//! it.

use std::num::NonZeroU64;

use super::*;
use crate::hold;
use crate::postprocess::{
    AbsentFile, DirectUnpack, DownloadedFile, Finished as Processed, PostInput, PostOutcome,
    PostProcessor, Update,
};

impl Scheduler {
    /// Runs post-processing until it has results, fetching the recovery volumes it asks for.
    pub(super) async fn post_process(&mut self) -> Result<Processed, Stop> {
        let direct = self.direct_handoff();
        let mut processor = PostProcessor::new(self.post_input(direct));
        loop {
            let start = Instant::now();
            let pass = self.run_processor(processor).await;
            self.processing += start.elapsed();
            let (spent, outcome) = pass?;
            processor = spent;
            match outcome.map_err(Stop::Failed)? {
                PostOutcome::Finished(done) => return Ok(done),
                PostOutcome::NeedRecoveryVolumes { volumes, shortfall } => {
                    tracing::debug!(
                        volumes = volumes.len(),
                        shortfall,
                        "fetching recovery volumes"
                    );
                    let arrived = self.fetch_volumes(&volumes).await?;
                    processor.volumes_arrived(arrived, self.job.plan.segments_total);
                }
            }
        }
    }

    /// Says the download is over, then waits for the post gate: one job post-processes at a
    /// time. A cancel, a suspend or a shutdown meanwhile stops the job.
    pub(super) async fn take_post_gate(&mut self) -> Result<(), Stop> {
        let waiting = Instant::now();
        self.waiting_to_post = self.resources.post.available_permits() == 0;
        self.publish();
        let taken = self.wait_for_post_gate().await;
        self.waited += waiting.elapsed();
        if std::mem::take(&mut self.waiting_to_post) {
            self.publish();
        }
        self.post = Some(taken?);
        Ok(())
    }

    async fn wait_for_post_gate(&mut self) -> Result<OwnedSemaphorePermit, Stop> {
        let permit = Arc::clone(&self.resources.post).acquire_owned();
        tokio::pin!(permit);
        loop {
            if self.cancel_requested {
                return Err(Stop::Cancelled);
            }
            if self.suspend_requested {
                return Err(Stop::Suspended);
            }
            if *self.resources.shutdown.borrow() {
                return Err(Stop::Interrupted);
            }
            tokio::select! {
                permit = &mut permit => {
                    return permit.map_err(|_| internal("the engine's post gate closed"));
                }
                message = self.inbox.recv() => self.note_while_closing(message),
                _ = self.resources.shutdown.changed() => {}
            }
        }
    }

    /// Runs the processor once on the pool and follows it. A cancel, a suspend or a shutdown
    /// meanwhile halts it at its next checkpoint, and takes effect when it stops.
    async fn run_processor(
        &mut self,
        mut processor: PostProcessor,
    ) -> Result<(PostProcessor, Result<PostOutcome, JobError>), Stop> {
        let (updates_tx, mut updates) = mpsc::unbounded_channel();
        let pool = Arc::clone(&self.resources.pool);
        let halt = Arc::new(AtomicBool::new(false));
        let halted = Arc::clone(&halt);
        let work = self.job.work.root.clone();
        let working = tokio::task::spawn_blocking(move || {
            let observe = move |update: Update| {
                let entered = match update {
                    Update::Stage(stage) => Some(stage.hold_point()),
                    _ => None,
                };
                let _ = updates_tx.send(update);
                if let Some(point) = entered {
                    hold::at(&work, point, &|| halt.load(Ordering::Relaxed));
                }
                !halt.load(Ordering::Relaxed)
            };
            let outcome = pool.install(|| processor.run(&observe));
            (processor, outcome)
        });
        tokio::pin!(working);
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let ended = loop {
            tokio::select! {
                ended = &mut working => break ended,
                Some(update) = updates.recv() => self.take_update(update)?,
                message = self.inbox.recv() => {
                    self.note_while_closing(message);
                    if self.cancel_requested || self.suspend_requested {
                        halted.store(true, Ordering::Relaxed);
                    }
                }
                _ = self.resources.shutdown.changed() => {
                    if *self.resources.shutdown.borrow() {
                        halted.store(true, Ordering::Relaxed);
                    }
                }
                _ = tick.tick() => self.publish(),
            }
        };
        while let Ok(update) = updates.try_recv() {
            self.take_update(update)?;
        }
        let (processor, outcome) =
            ended.map_err(|error| internal(&format!("post-processing panicked: {error}")))?;
        if self.cancel_requested {
            return Err(Stop::Cancelled);
        }
        if self.suspend_requested {
            return Err(Stop::Suspended);
        }
        if *self.resources.shutdown.borrow() {
            return Err(Stop::Interrupted);
        }
        Ok((processor, outcome))
    }

    /// What the processor says becomes what the job says.
    fn take_update(&mut self, update: Update) -> Result<(), Stop> {
        match update {
            Update::Stage(stage) => self.enter(stage.state()),
            Update::Fraction(fraction) => {
                self.stage_fraction = Some(fraction);
                self.publish();
                Ok(())
            }
            Update::Event(event) => {
                self.event(event);
                Ok(())
            }
        }
    }

    /// The files the download left, and the ones it left nothing of.
    fn post_input(&self, direct: Vec<DirectUnpack>) -> PostInput {
        let plan = &self.job.plan;
        let mut files = Vec::new();
        let mut absent = Vec::new();
        for (position, entry) in plan.files.iter().enumerate().filter(|(_, e)| e.scheduled) {
            let file = FileIndex::new(position as u32);
            match &self.files[position].output {
                Some(output) => files.push(DownloadedFile {
                    file,
                    path: output.path.clone(),
                    missing_segments: self.lost_segments(file),
                    hashes: output.hashes.clone(),
                }),
                None => {
                    let listed = &plan.nzb.files[position];
                    let sized = listed.lists_every_article() && !listed.size_estimated();
                    absent.push(AbsentFile {
                        name: listed.name_guess.clone(),
                        segments: entry.segments.saturating_add(entry.gaps),
                        bytes: sized
                            .then_some(entry.estimated_bytes)
                            .and_then(NonZeroU64::new),
                    });
                }
            }
        }
        PostInput {
            job_name: self.job.name.clone(),
            work: self.job.work.clone(),
            files,
            absent,
            skipped: plan.skipped.clone(),
            passwords: self.job.passwords.clone(),
            mode: self.job.post_process,
            keep_intermediates: self.job.keep_intermediates,
            output_policy: self.job.output_policy.clone(),
            dictionary_cap: self.resources.dictionary_cap,
            total_segments: plan.segments_total,
            direct,
            written: self.job.reservation.written(),
        }
    }

    /// Segments of a file that are not in it: the ones that failed, the numbers the NZB leaves
    /// out, and one for a file whose articles contradict each other.
    pub(super) fn lost_segments(&self, file: FileIndex) -> u32 {
        let failed = self
            .table
            .file(file)
            .iter()
            .filter(|state| matches!(state, SegmentState::Missing { .. }))
            .count();
        u32::try_from(failed)
            .unwrap_or(u32::MAX)
            .saturating_add(self.job.plan.files[file.index()].gaps)
            .saturating_add(u32::from(self.files[file.index()].inconsistent))
    }

    /// Fetches skipped recovery volumes and returns the ones that arrived. The fetch asks the
    /// download gate for a recovery turn, which the job that downloads yields to it, and gives the
    /// slot back when the volumes are in.
    async fn fetch_volumes(&mut self, volumes: &[FileIndex]) -> Result<Vec<DownloadedFile>, Stop> {
        for &volume in volumes {
            self.activate(volume)?;
        }
        self.seat = Some(self.resources.gate.request(Class::Recovery));
        self.await_turn().await?;
        self.reconnect()?;
        self.pump().await?;
        self.close_connections(true).await;
        self.seat = None;
        if self.cancel_requested {
            return Err(Stop::Cancelled);
        }
        if self.suspend_requested {
            return Err(Stop::Suspended);
        }
        Ok(volumes
            .iter()
            .filter_map(|&file| {
                let output = self.files[file.index()].output.as_ref()?;
                Some(DownloadedFile {
                    file,
                    path: output.path.clone(),
                    missing_segments: self.lost_segments(file),
                    hashes: output.hashes.clone(),
                })
            })
            .collect())
    }

    /// Makes a file the job skipped one it fetches, and says so in the journal, so a run that
    /// dies before the job ends leaves what it fetched of the file for the next.
    fn activate(&mut self, file: FileIndex) -> Result<(), Stop> {
        if !self.job.plan.activate(file) {
            return Ok(());
        }
        self.journal.scheduled(file.get());
        let entry = &self.job.plan.files[file.index()];
        let (segments, gaps, bytes) = (entry.segments, entry.gaps, entry.estimated_bytes);
        for segment in 0..segments {
            self.table.unskip(SegRef {
                file,
                segment: SegmentIndex::new(segment),
            })?;
        }
        self.queue.extend(file);
        let state = &mut self.files[file.index()];
        state.remaining = segments;
        state.counted_bytes = bytes;
        self.counters.bytes_total = self.counters.bytes_total.saturating_add(bytes);
        self.counters.unresolved = self.counters.unresolved.saturating_add(segments);
        self.counters.segments_missing = self.counters.segments_missing.saturating_add(gaps);
        Ok(())
    }
}
