//! The end of a job, however it comes: completed, failed, interrupted or cancelled.

use super::*;

impl Scheduler {
    /// The download is done: say goodbye to the servers, leave the download gate, and verify,
    /// repair and unpack what it brought once the post gate lets the job in, then publish the
    /// results.
    pub(super) async fn complete(mut self) -> Result<JobReport, JobError> {
        // The next job downloads while this one post-processes.
        self.close_connections(true).await;
        self.seat = None;
        self.first_pass = false;
        if let Err(stop) = self.take_post_gate().await {
            return self.stop(stop).await;
        }
        let done = match self.post_process().await {
            Ok(done) => done,
            Err(stop) => return self.stop(stop).await,
        };
        let downloaded = self.started.elapsed().saturating_sub(self.waited);
        self.close_writers().await;
        self.journal.close().await;
        if self.cancel_requested {
            return self.stop(Stop::Cancelled).await;
        }
        let processed = done.report.verify + done.report.repair + done.report.extract;
        let (missing, servers) = self.final_segments();
        let unlisted = self
            .job
            .plan
            .order
            .iter()
            .map(|file| self.job.plan.files[file.index()].gaps)
            .sum::<u32>()
            + self.counters.inconsistent_files;
        let whole = self.job.post_process != PostProcess::DownloadOnly
            || (missing.is_empty() && unlisted == 0);
        let placed = match self.move_into_output(done.results, whole).await {
            Ok(placed) => placed,
            Err(stop) => return self.stop(stop).await,
        };
        self.settle(JobState::Completed);
        let plan = &self.job.plan;
        let files = placed
            .into_iter()
            .map(|(file, path, size)| OutputFile {
                file,
                path,
                size,
                kind: file.map_or(FileKind::Payload, |file| plan.nzb.files[file.index()].kind),
            })
            .collect();
        let report = &done.report;
        Ok(JobReport {
            id: self.job.id,
            name: self.job.name.clone(),
            output_dir: self.job.target.clone(),
            files,
            skipped: plan.skipped.clone(),
            missing,
            unlisted_segments: unlisted,
            uncovered_missing: report.uncovered_missing,
            resumed_segments: self.resumed,
            finished_earlier: false,
            damaged_files: report.damaged_files,
            repair: report.repaired.map(|stats| RepairReport {
                slices_rebuilt: stats.slices_repaired,
                bytes_written: stats.bytes_written,
                files_touched: stats.files_touched,
            }),
            left_packed: report.left_packed.clone(),
            direct_unpack: report.direct_unpack,
            extracted_files: report.extracted_files,
            extracted_bytes: report.extracted_bytes,
            removed: done.removed.iter().map(|(_, name)| name.clone()).collect(),
            servers,
            timings: StageTimings {
                download: downloaded.saturating_sub(processed),
                verify: report.verify,
                repair: report.repair,
                extract: report.extract,
            },
            buffers: self.chunk_stats(),
        })
    }

    /// Moves the results into the output directory. A cancel that arrives meanwhile stops the
    /// move at the next file, or the next chunk of a copy, and takes back what was moved. A
    /// shutdown does not, since the job is done, until the engine's caller stops waiting for it:
    /// then a copy ends at its next chunk, and what was moved stays for the next run.
    /// Returns which file of the NZB each result is, where it is and how big it is, in the order
    /// given. `whole` says the results are the post as it was posted.
    pub(super) async fn move_into_output(
        &mut self,
        results: Vec<ResultFile>,
        whole: bool,
    ) -> Result<Vec<(Option<FileIndex>, PathBuf, u64)>, Stop> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (work, target) = (self.job.work.clone(), self.job.target.clone());
        let copies = self.job.reservation.copies();
        let flag = Arc::clone(&cancel);
        let given_up = Arc::clone(&self.resources.given_up);
        let moving = tokio::task::spawn_blocking(move || {
            let cancelled = || flag.load(Ordering::Relaxed);
            let given_up = || given_up.load(Ordering::Relaxed);
            let placed =
                finish::publish_results(&work, &target, &results, whole, &cancelled, &given_up)
                    .map_err(|error| {
                        let failure = match error {
                            PublishError::Cancelled => return Stop::Cancelled,
                            PublishError::GivenUp => return Stop::Interrupted,
                            PublishError::Failed(failure) => failure,
                        };
                        let in_output = !failure.path.starts_with(&work.root);
                        let error = JobError::from_io(failure.path, failure.source);
                        Stop::Failed(if copies && in_output {
                            error.needing(finish::bytes_to_place(&target, &results))
                        } else {
                            error
                        })
                    })?;
            let files = results.iter().map(|result| result.file);
            Ok(files
                .zip(placed)
                .map(|(file, (path, size))| (file, path, size))
                .collect())
        });
        tokio::pin!(moving);
        let done = loop {
            tokio::select! {
                done = &mut moving => break done,
                message = self.inbox.recv() => {
                    self.note_while_closing(message);
                    if self.cancel_requested {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
        };
        match done {
            Ok(published) => published,
            Err(error) => Err(internal(&format!("publishing panicked: {error}"))),
        }
    }

    /// Moves to a final state at the end of the job. The job is over either way, so a bug in
    /// the table is logged, not turned into a second error.
    pub(super) fn settle(&mut self, to: JobState) {
        if self.enter(to).is_err() {
            tracing::error!(from = %self.state, to = %to, "the job's last state change is not in the table");
        }
    }

    /// Count a segment once, against its last supplier. A decoded article
    /// alone is insufficient: a later vote can send it back to the queue.
    fn final_segments(&self) -> (Vec<MissingSegment>, Vec<crate::report::ServerReport>) {
        let primary = self.servers.iter().map(|s| s.runtime.priority).min();
        let mut reports: Vec<_> = self
            .servers
            .iter()
            .map(|server| {
                let mut report = server.report();
                report.is_backup = Some(server.runtime.priority) != primary;
                report
            })
            .collect();
        let mut missing = Vec::new();
        for &file in &self.job.plan.order {
            for (position, state) in self.table.file(file).iter().enumerate() {
                if let SegmentState::Done { by, tried, .. } = state
                    && let Some(report) = by.supplier().and_then(|index| reports.get_mut(index))
                {
                    report.segments_supplied += 1;
                    report.segments_rescued += u32::from(!tried.is_empty());
                } else if let SegmentState::Missing { reason, .. } = state {
                    missing.push(MissingSegment {
                        file,
                        segment: SegmentIndex::new(position as u32),
                        reason: *reason,
                    });
                }
            }
        }
        (missing, reports)
    }

    pub(super) async fn stop(mut self, stop: Stop) -> Result<JobReport, JobError> {
        let elapsed = self.started.elapsed().saturating_sub(self.waited);
        self.stopped_after = Some(RunTime {
            download: elapsed.saturating_sub(self.processing),
            processing: self.processing,
        });
        self.direct_stop().await;
        match stop {
            Stop::Cancelled => {
                self.close_connections(false).await;
                self.close_writers().await;
                self.journal.close().await;
                let work = self.job.work.clone();
                let removed = tokio::task::spawn_blocking(move || work.remove()).await;
                if !matches!(removed, Ok(Ok(()))) {
                    tracing::warn!(dir = %self.job.work.root.display(), "could not remove the work directory");
                }
                self.settle(JobState::Cancelled);
                Err(JobError::Cancelled)
            }
            Stop::Interrupted => {
                self.keep_for_resume(false).await;
                self.settle(JobState::Cancelled);
                Err(JobError::Interrupted {
                    work_dir: self.job.work.root.clone(),
                })
            }
            Stop::Suspended => {
                self.keep_for_resume(false).await;
                self.settle(JobState::Cancelled);
                Err(JobError::Suspended {
                    work_dir: self.job.work.root.clone(),
                })
            }
            Stop::Failed(error) => {
                self.keep_for_resume(true).await;
                self.settle(JobState::Failed);
                Err(self.judged(error))
            }
        }
    }

    /// What the job fails with. A verdict about the post that rests on segments the servers
    /// failed to deliver is a verdict about the servers: the post may be whole, and the same
    /// error from a post whose articles are gone would send the caller away from a job that a
    /// rerun completes.
    fn judged(&self, error: JobError) -> JobError {
        let about_the_post = matches!(
            error,
            JobError::Incomplete { .. }
                | JobError::Unrepairable { .. }
                | JobError::Damaged { .. }
                | JobError::RepairFailed { .. }
                | JobError::ExtractFailed { .. }
        );
        if !about_the_post || self.counters.lost_to_servers == 0 {
            return error;
        }
        JobError::ServersFailed {
            lost_segments: self.counters.lost_to_servers,
            failures: self
                .servers
                .iter()
                .filter_map(|server| Some((server.id(), server.last_failure.clone()?)))
                .collect(),
            verdict: Box::new(error),
        }
    }

    /// Stops everything and leaves the work directory as a later run can continue from: the
    /// partial files as they are, and a journal that says which of their bytes are good.
    /// `politely` is as for [`close_connections`](Self::close_connections).
    pub(super) async fn keep_for_resume(&mut self, politely: bool) {
        self.close_connections(politely).await;
        self.close_writers().await;
        self.journal.close().await;
    }

    /// Closes every connection. With `politely` the tasks get [`Tuning::goodbye`] to finish the
    /// article in hand and send `QUIT`; without, they are cut off. An article that arrives while
    /// the job closes is dropped, so a job that is interrupted or cancelled does not wait for the
    /// ones in flight: it would only be slower to stop, and the rerun asks for them again.
    pub(super) async fn close_connections(&mut self, politely: bool) {
        for slot in &mut self.slots {
            slot.mailbox = None;
        }
        if politely {
            let deadline = tokio::time::sleep(self.tuning.goodbye);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    ended = self.tasks.join_next() => {
                        if ended.is_none() {
                            break;
                        }
                    }
                    () = &mut deadline => break,
                    message = self.inbox.recv() => {
                        self.note_while_closing(message);
                        if self.cancel_requested {
                            break;
                        }
                    }
                }
            }
        }
        self.tasks.abort_all();
        while self.tasks.join_next().await.is_some() {}
        self.counters.open_connections = 0;
    }

    /// Lets the writers finish what is queued, then waits for them. What they report meanwhile
    /// still reaches the journal, so a segment that was written in the last moment is not
    /// fetched again by the next run, and a full inbox cannot hold a writer back.
    pub(super) async fn close_writers(&mut self) {
        self.writer_senders.clear();
        for join in std::mem::take(&mut self.writer_joins) {
            tokio::pin!(join);
            loop {
                tokio::select! {
                    _ = &mut join => break,
                    message = self.inbox.recv() => self.note_while_closing(message),
                }
            }
        }
        while let Ok(message) = self.inbox.try_recv() {
            self.note_while_closing(Some(message));
        }
    }

    /// Reads a message that arrives while the job is closing down. An article a writer reports
    /// whole still reaches the journal, and one that landed crowded does not, as while the job
    /// runs. The caller still gets its answers: a cancel or a suspend is remembered for the end
    /// of whatever is under way.
    pub(super) fn note_while_closing(&mut self, message: Option<Inbound>) {
        match message {
            Some(Inbound::Control(Control::Cancel(ack))) => {
                let _ = ack.send(());
                self.cancel_requested = true;
            }
            Some(Inbound::Control(Control::Suspend)) => self.suspend_requested = true,
            Some(Inbound::Control(Control::Files(ask))) => {
                let _ = ask.send(self.file_statuses());
            }
            Some(Inbound::Control(Control::Pause(ack) | Control::Resume(ack))) => {
                let _ = ack.send(());
            }
            Some(Inbound::Written(report)) if matches!(report.result, Ok(Landed::Whole)) => {
                self.journal_done(report.segment, report.offset, report.len);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};

    use crate::writer::slow_disk;
    use crate::{Config, Engine, JobOptions, PostProcess, ServerConfig, TlsMode};

    use super::*;

    /// Bytes that do not compress, different for each `seed`.
    fn noise(seed: u64, len: u64) -> Vec<u8> {
        (0..len)
            .map(|i| crate::tuning::mix(seed << 32 | i) as u8)
            .collect()
    }

    /// Fails the test instead of hanging it.
    async fn patiently<T>(work: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(60), work)
            .await
            .expect("the engine hung")
    }

    /// The server answers a.bin's part 1 with b.bin's part 2, whose bytes claim a.bin's part
    /// 2's first 30 KB and commit first. Part 2, the right article, lands crowded around them,
    /// and its report reaches the scheduler only once the job is stopping: the run is shut down
    /// while the disk still holds part 2's commit. The rerun must not take part 2 as whole: once
    /// it rejects the wrong article, part 2 is fetched again and a.bin is a.bin.
    #[tokio::test]
    async fn an_article_that_lands_crowded_while_the_job_stops_is_fetched_again_by_the_rerun() {
        const PART: u64 = 70_000;
        let a_bin = noise(1, 3 * PART);
        let b_bin = noise(2, PART + 30_000);
        let source = ArticleSource::Files {
            files: vec![
                ("a.bin".into(), a_bin.clone()),
                ("b.bin".into(), b_bin.clone()),
            ],
            part_size: PART as usize,
        };
        let root =
            std::env::temp_dir().join(format!("fusenet-closing-crowded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let server = TestServer::start(ServerSetup {
            faults: Faults {
                serve_instead: [(source.message_id(0, 1), source.message_id(1, 2))].into(),
                ..Faults::default()
            },
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        setup.max_connections = 1;
        let config = Config::new(vec![setup], root.join("work"));
        let options = JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(root.join("out"))
        };
        let nzb = source.nzb("news.test").into_bytes();

        let part_2 = SegRef {
            file: FileIndex::new(0),
            segment: SegmentIndex::new(1),
        };
        let (arrived, mut at_disk) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = std::sync::Mutex::new(released);
        let slow = slow_disk::before_commits(root.join("work"), move |segment| {
            if segment == part_2 {
                let _ = arrived.send(());
                if let Ok(released) = released.lock() {
                    let _ = released.recv();
                }
            }
        });
        let engine = Engine::new(config.clone()).unwrap();
        let handle = engine.submit(nzb.clone(), options.clone()).await.unwrap();
        patiently(at_disk.recv()).await.unwrap();
        // Part 3 is asked for once the scheduler has heard that part 2 arrived.
        let part_3 = source.message_id(0, 3);
        patiently(async {
            while server.stats().body_count(&part_3) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let shutting = tokio::spawn(engine.clone().shutdown());
        // The scheduler stops for the shutdown before the disk gives it part 2: it closes the
        // connections first, and only then waits for the writer that part 2 holds up.
        patiently(async {
            while server.open_sessions() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        release.send(()).unwrap();
        assert!(matches!(
            patiently(handle.wait()).await,
            Err(JobError::Interrupted { .. })
        ));
        patiently(shutting).await.unwrap();
        drop(slow);

        server.set_faults(Faults::default());
        let engine = Engine::new(config).unwrap();
        let handle = engine.submit(nzb, options).await.unwrap();
        let report = patiently(handle.wait()).await.unwrap();
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        let output = std::fs::read(root.join("out/job/a.bin")).unwrap();
        assert!(
            output[PART as usize..][..30_000] != b_bin[PART as usize..],
            "b.bin's part 2 stayed in a.bin"
        );
        assert!(output == a_bin, "a.bin is a.bin");
        assert_eq!(
            report.resumed_segments, 1,
            "only the wrong article, which landed whole, is taken from the first run"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A disk that holds a write for longer than the stall limit holds up every connection, and
    /// no byte of an article comes in meanwhile. That is no fault of the servers: the job goes on
    /// when the disk does.
    #[tokio::test]
    async fn a_disk_that_stalls_for_longer_than_the_stall_limit_does_not_fail_the_servers() {
        const PART: u64 = 70_000;
        let source = ArticleSource::Files {
            files: vec![("a.bin".into(), noise(21, 6 * PART))],
            part_size: PART as usize,
        };
        let root = std::env::temp_dir().join(format!("fusenet-disk-stall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let server = TestServer::start(ServerSetup::new(source.clone()))
            .await
            .unwrap();
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        setup.max_connections = 2;
        let config = Config::new(vec![setup], root.join("work"));
        let stall_limit = config.tuning.stall_limit;
        let (arrived, mut at_disk) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = std::sync::Mutex::new(Some(released));
        let slow = slow_disk::before_commits(root.join("work"), move |_| {
            let _ = arrived.send(());
            let held = released.lock().ok().and_then(|mut held| held.take());
            if let Some(held) = held {
                let _ = held.recv();
            }
        });
        let engine = Engine::new(config).unwrap();
        let options = JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(root.join("out"))
        };
        let nzb = source.nzb("news.test").into_bytes();
        let handle = engine.submit(nzb, options).await.unwrap();
        patiently(at_disk.recv()).await.unwrap();
        // Each connection holds one article that waits for the disk, and has the next one coming.
        patiently(async {
            while server.stats().bodies_read < 3 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        tokio::time::pause();
        for _ in 0..2 * stall_limit.as_secs() {
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        tokio::time::resume();
        release.send(()).unwrap();
        let report = patiently(handle.wait()).await.unwrap();
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        drop(slow);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A writer that is gone is at no work. It dies in the middle of the job's only article, so that no
    /// other finds its channel closed: the stall limit is what ends the job.
    #[tokio::test]
    async fn a_job_whose_writer_died_at_work_ends() {
        let source = ArticleSource::Files {
            files: vec![("a.bin".into(), noise(22, 50_000))],
            part_size: 50_000,
        };
        let root = std::env::temp_dir().join(format!("fusenet-dead-writer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let server = TestServer::start(ServerSetup::new(source.clone()))
            .await
            .unwrap();
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        setup.max_connections = 1;
        let mut config = Config::new(vec![setup], root.join("work"));
        config.tuning = crate::tuning::Tuning::quick();
        let slow = slow_disk::before_commits(root.join("work"), |_| panic!("the writer dies"));
        let engine = Engine::new(config).unwrap();
        let options = JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(root.join("out"))
        };
        let nzb = source.nzb("news.test").into_bytes();
        let handle = engine.submit(nzb, options).await.unwrap();
        patiently(handle.wait()).await.unwrap_err();
        drop(slow);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// a.bin's part 3 is b.bin's part 3 (same offsets, a file one byte longer), and the run
    /// stops before a.bin is finalized, with every segment of a.bin in the journal. The rerun has nothing to
    /// fetch when it is submitted; finalizing a.bin as it settles what the first run left rejects
    /// part 3 and asks for it again, so the rerun asks for the slot then and fetches it.
    #[tokio::test]
    async fn a_rerun_that_asks_for_an_article_again_as_it_settles_fetches_it() {
        const PART: u64 = 70_000;
        let a_bin = noise(11, 3 * PART);
        let b_bin = noise(12, 3 * PART + 1);
        let source = ArticleSource::Files {
            files: vec![
                ("a.bin".into(), a_bin.clone()),
                ("b.bin".into(), b_bin.clone()),
            ],
            part_size: PART as usize,
        };
        let root = std::env::temp_dir().join(format!("fusenet-settle-asks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let server = TestServer::start(ServerSetup {
            faults: Faults {
                serve_instead: [(source.message_id(0, 3), source.message_id(1, 3))].into(),
                ..Faults::default()
            },
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        setup.max_connections = 1;
        let mut config = Config::new(vec![setup], root.join("work"));
        config.tuning = crate::tuning::Tuning::quick();
        let options = JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(root.join("out"))
        };
        // a.bin alone: b.bin's articles are only what the server serves in place of a.bin's.
        let full = source.nzb("news.test");
        let first = full.find(" <file ").unwrap();
        let second = full[first + 1..].find(" <file ").unwrap() + first + 1;
        let end = full.rfind("</nzb>").unwrap();
        let nzb = format!("{}{}", &full[..second], &full[end..]).into_bytes();

        let part_3 = SegRef {
            file: FileIndex::new(0),
            segment: SegmentIndex::new(2),
        };
        let (arrived, mut at_disk) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = std::sync::Mutex::new(released);
        let slow = slow_disk::before_commits(root.join("work"), move |segment| {
            if segment == part_3 {
                let _ = arrived.send(());
                if let Ok(released) = released.lock() {
                    let _ = released.recv();
                }
            }
        });
        let engine = Engine::new(config.clone()).unwrap();
        let handle = engine.submit(nzb.clone(), options.clone()).await.unwrap();
        patiently(at_disk.recv()).await.unwrap();
        let shutting = tokio::spawn(engine.clone().shutdown());
        tokio::time::sleep(Duration::from_millis(300)).await;
        release.send(()).unwrap();
        assert!(matches!(
            patiently(handle.wait()).await,
            Err(JobError::Interrupted { .. })
        ));
        patiently(shutting).await.unwrap();
        drop(slow);

        server.set_faults(Faults::default());
        let engine = Engine::new(config).unwrap();
        let handle = engine.submit(nzb, options).await.unwrap();
        let outcome = patiently(handle.wait()).await;
        let report = outcome.unwrap_or_else(|error| panic!("the rerun failed: {error:?}"));
        assert_eq!(
            report.resumed_segments, 3,
            "every segment was in the journal"
        );
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        assert!(
            std::fs::read(root.join("out/job/a.bin")).unwrap() == a_bin,
            "a.bin is a.bin"
        );
        assert_eq!(server.stats().body_count(&source.message_id(0, 3)), 2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
