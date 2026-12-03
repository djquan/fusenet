//! The end of a job, however it comes: completed, failed, interrupted or cancelled.

use super::*;

impl Scheduler {
    /// The download is done: verify, repair and unpack what it brought, publish the results, and
    /// say goodbye.
    pub(super) async fn complete(mut self) -> Result<JobReport, JobError> {
        let done = match self.post_process().await {
            Ok(done) => done,
            Err(stop) => return self.stop(stop).await,
        };
        let downloaded = self.started.elapsed();
        self.close_connections(true).await;
        self.close_writers().await;
        self.journal.close().await;
        if self.cancel_requested {
            return self.stop(Stop::Cancelled).await;
        }
        let processed = done.report.verify + done.report.repair + done.report.extract;
        let missing = self.missing_segments();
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
        let placed = match self.move_into_output(done.results.clone(), whole).await {
            Ok(placed) => placed,
            Err(stop) => return self.stop(stop).await,
        };
        self.settle(JobState::Completed);
        let plan = &self.job.plan;
        let files = done
            .results
            .iter()
            .zip(placed)
            .map(|(result, (path, size))| OutputFile {
                file: result.file,
                path,
                size,
                kind: result
                    .file
                    .map_or(FileKind::Payload, |file| plan.nzb.files[file.index()].kind),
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
            uncovered_missing_segments: report.uncovered_missing_segments,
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
            servers: self.servers.iter().map(ServerState::report).collect(),
            timings: StageTimings {
                download: downloaded.saturating_sub(processed),
                verify: report.verify,
                repair: report.repair,
                extract: report.extract,
            },
            buffers: self.pool.stats(),
        })
    }

    /// Moves the results into the output directory. A cancel that arrives meanwhile stops the
    /// move at the next file, or the next chunk of a copy, and takes back what was moved. A
    /// shutdown does not: the job is done, and finishing the move is bounded by the disk.
    /// Returns where each result is and how big it is, in the order given. `whole` says the
    /// results are the post as it was posted.
    pub(super) async fn move_into_output(
        &mut self,
        results: Vec<ResultFile>,
        whole: bool,
    ) -> Result<Vec<(PathBuf, u64)>, Stop> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (work, target) = (self.job.work.clone(), self.job.target.clone());
        let flag = Arc::clone(&cancel);
        let moving = tokio::task::spawn_blocking(move || {
            finish::publish_results(&work, &target, &results, whole, &|| {
                flag.load(Ordering::Relaxed)
            })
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
            Ok(Ok(placed)) => Ok(placed),
            Ok(Err(PublishError::Cancelled)) => Err(Stop::Cancelled),
            Ok(Err(PublishError::Failed(failure))) => Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            ))),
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

    pub(super) fn missing_segments(&self) -> Vec<MissingSegment> {
        let mut missing = Vec::new();
        for &file in &self.job.plan.order {
            for (position, state) in self.table.file(file).iter().enumerate() {
                if let SegmentState::Missing { reason, .. } = state {
                    missing.push(MissingSegment {
                        file,
                        segment: SegmentIndex::new(position as u32),
                        reason: *reason,
                    });
                }
            }
        }
        missing
    }

    pub(super) async fn stop(mut self, stop: Stop) -> Result<JobReport, JobError> {
        self.direct_stop();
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
                self.keep_for_resume().await;
                self.settle(JobState::Cancelled);
                Err(JobError::Interrupted {
                    work_dir: self.job.work.root.clone(),
                })
            }
            Stop::Failed(error) => {
                self.keep_for_resume().await;
                self.settle(JobState::Failed);
                Err(error)
            }
        }
    }

    /// Stops everything and leaves the work directory as a later run can continue from: the
    /// partial files as they are, and a journal that says which of their bytes are good.
    pub(super) async fn keep_for_resume(&mut self) {
        self.close_connections(true).await;
        self.close_writers().await;
        self.journal.close().await;
    }

    /// Closes every connection. With `politely` the tasks get a moment to send `QUIT`.
    pub(super) async fn close_connections(&mut self, politely: bool) {
        for slot in &mut self.slots {
            slot.mailbox = None;
        }
        if politely {
            let deadline = tokio::time::sleep(GOODBYE);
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

    /// Reads a message that arrives while the job is closing down. What the writers report
    /// still reaches the journal, and the caller still gets its answers: a cancel is
    /// remembered for the end of whatever is under way.
    pub(super) fn note_while_closing(&mut self, message: Option<Inbound>) {
        match message {
            Some(Inbound::Control(Control::Cancel(ack))) => {
                let _ = ack.send(());
                self.cancel_requested = true;
            }
            Some(Inbound::Control(Control::Pause(ack) | Control::Resume(ack))) => {
                let _ = ack.send(());
            }
            Some(Inbound::Written(report)) if report.result.is_ok() => {
                self.journal_done(report.segment, report.offset, report.len);
            }
            Some(Inbound::Finalized(FinalizeReport {
                file,
                result: Ok(output),
            })) => self.journal_finalized(file, &output),
            _ => {}
        }
    }
}
