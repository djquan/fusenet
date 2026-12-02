//! What became of the segments and files of a job: articles that arrived or did not, bytes
//! that were written, files that were settled and moved.

use super::*;

impl Scheduler {
    /// The article that `finished` reports cost what it cost; the limit was charged the NZB's
    /// size for it.
    pub(super) fn charge_actual(&mut self, finished: &Finished) {
        let (Finished::Decoded {
            segment,
            wire_bytes,
            ..
        }
        | Finished::Missing {
            segment,
            wire_bytes,
            ..
        }) = finished;
        self.settle_rate(*segment, *wire_bytes);
    }

    pub(super) fn settle_rate(&mut self, segment: SegRef, wire_bytes: u64) {
        if self.limiter.is_none() {
            return;
        }
        if let Ok((_, listed)) = self.listed_segment(segment)
            && let Some(bucket) = &mut self.limiter
        {
            bucket.settle(listed, wire_bytes);
        }
    }

    pub(super) fn finished(&mut self, conn: ConnId, finished: Finished) -> Result<(), Stop> {
        let server = self.server_of(conn).unwrap_or(ServerId::new(0));
        match finished {
            Finished::Decoded {
                segment,
                facts,
                offset,
                len,
                wire_bytes,
                refetched,
            } => {
                let file = &mut self.files[segment.file.index()];
                let vote = file.tally.vote(facts, segment.segment);
                file.placed.push(Placed {
                    segment: segment.segment,
                    offset,
                    len: u32::try_from(len).unwrap_or(u32::MAX),
                    claim: vote,
                });
                if refetched {
                    file.size_floor = file.size_floor.max(len);
                }
                self.table.decoded(segment, vote)?;
                self.counters.writing += 1;
                let stats = &mut self.state_mut(server).stats;
                stats.articles_fetched += 1;
                stats.bytes_fetched += wire_bytes;
                if refetched {
                    self.warn(JobWarning::ArticleLargerThanListed {
                        file: segment.file,
                        segment: segment.segment,
                    });
                }
                self.recount_bytes(segment.file);
            }
            Finished::Missing {
                segment,
                reason,
                buffer,
                wire_bytes,
            } => {
                self.pool.put(buffer);
                let stats = &mut self.state_mut(server).stats;
                stats.articles_missing += 1;
                stats.bytes_fetched += wire_bytes;
                self.setback(segment, server, Setback::Answered(reason))?;
            }
        }
        Ok(())
    }

    /// A segment did not come from `server`. It goes to the next server that has not been
    /// asked, or it is missing.
    pub(super) fn setback(
        &mut self,
        segment: SegRef,
        server: ServerId,
        setback: Setback,
    ) -> Result<(), Stop> {
        let fate = self.table.setback(
            segment,
            server,
            setback,
            self.tuning.transient_retries,
            self.usable,
        )?;
        match fate {
            Fate::Requeued { tried } => match setback {
                Setback::Answered(_) => self.queue.push_back(segment, tried),
                Setback::Transient => {
                    if !tried.contains(server) {
                        self.state_mut(server).stats.retries += 1;
                    }
                    self.queue.push_front(segment, tried);
                }
                Setback::Abandoned => self.queue.push_front(segment, tried),
            },
            Fate::Lost(reason) => self.resolve_missing(segment, reason)?,
        }
        Ok(())
    }

    /// A segment that will not be in its file.
    pub(super) fn resolve_missing(
        &mut self,
        segment: SegRef,
        reason: MissingReason,
    ) -> Result<(), Stop> {
        self.counters.segments_missing += 1;
        self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
        self.event(JobEvent::SegmentMissing {
            file: segment.file,
            segment: segment.segment,
            reason,
        });
        self.direct_lost(segment.file);
        self.segment_resolved(segment.file)
    }

    /// One more segment of the file is settled; finalize the file when none is left.
    pub(super) fn segment_resolved(&mut self, file: FileIndex) -> Result<(), Stop> {
        let state = &mut self.files[file.index()];
        state.remaining = state.remaining.saturating_sub(1);
        if state.remaining == 0 {
            if state.created {
                self.finalize_file(file, true)?;
            } else if let Some(name) = self.job.plan.nzb.files[file.index()].name_guess.clone()
                && let Some((needed, available)) = self.fast.lost(hope::Loss::Whole { name })
            {
                return Err(unrepairable(needed, available));
            }
        }
        Ok(())
    }

    pub(super) fn written(&mut self, report: WriteReport) -> Result<(), Stop> {
        self.pool.put(report.buffer);
        if let Err(failure) = report.result {
            return Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            )));
        }
        self.counters.writing = self.counters.writing.saturating_sub(1);
        self.last_progress = Instant::now();
        let facts = self.table.written(report.segment)?;
        self.files[report.segment.file.index()].created = true;
        if facts == OVERFLOW {
            self.table.outlier(report.segment, ServerSet::default())?;
            self.resolve_missing(report.segment, MissingReason::Outlier)?;
        } else {
            self.journal_done(report.segment, report.offset, report.len);
            self.counters.segments_done += 1;
            self.counters.bytes_done += report.len as u64;
            self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
            self.segment_resolved(report.segment.file)?;
        }
        self.assign()
    }

    /// The bytes of a segment are in its file: the journal says so.
    pub(super) fn journal_done(&mut self, segment: SegRef, offset: u64, len: usize) {
        let Some(SegmentState::Writing { facts, .. } | SegmentState::Done { facts, .. }) =
            self.table.get(segment)
        else {
            return;
        };
        let Some(claim) = self.files[segment.file.index()].tally.claim(facts) else {
            return;
        };
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        self.journal.done(
            segment.file.get(),
            segment.segment.get(),
            &claim.facts,
            offset,
            len,
        );
    }

    /// A file is in `files/`: the journal says where.
    pub(super) fn journal_finalized(&self, file: FileIndex, output: &FinalFile) {
        if let Some(name) = output.path.file_name() {
            self.journal
                .finalized(file.get(), name.to_string_lossy().into_owned(), output.size);
        }
    }

    /// Reads the PAR2 index the download just settled, off the scheduler's thread.
    fn read_index(&self, path: PathBuf) {
        let inbox = self.inbox_tx.clone();
        tokio::task::spawn_blocking(move || {
            let facts = crate::postprocess::read_index(&path);
            let _ = inbox.blocking_send(Inbound::RecoveryIndex(facts));
        });
    }

    pub(super) fn finalized(&mut self, report: FinalizeReport) -> Result<(), Stop> {
        self.counters.finalizing = self.counters.finalizing.saturating_sub(1);
        match report.result {
            Ok(file) => {
                self.journal_finalized(report.file, &file);
                if self.job.plan.nzb.files[report.file.index()].kind == FileKind::Par2Index
                    && self.job.post_process != PostProcess::DownloadOnly
                    && !std::mem::replace(&mut self.index_asked, true)
                {
                    self.read_index(file.path.clone());
                }
                self.files[report.file.index()].output = Some(file);
                self.direct_arrived(report.file);
                Ok(())
            }
            Err(failure) => Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            ))),
        }
    }

    /// Settles a file: the majority names it and sizes it, the minority is asked for again
    /// from another server or rejected, and its writer gives the partial file its final name
    /// and size. With `refetch` false nothing is asked for again: the job is stopping.
    pub(super) fn finalize_file(&mut self, file: FileIndex, refetch: bool) -> Result<(), Stop> {
        let Some((leader, name, size)) = self.files[file.index()]
            .tally
            .leader()
            .map(|(id, claim)| (id, claim.facts.name.clone(), claim.facts.size))
        else {
            return Err(internal("a file that was written has no votes"));
        };
        let outliers: Vec<usize> = self
            .table
            .file(file)
            .iter()
            .enumerate()
            .filter_map(|(position, state)| match state {
                SegmentState::Done { facts, .. } if *facts != leader => Some(position),
                _ => None,
            })
            .collect();
        let mut asked_again = false;
        for &position in &outliers {
            let segment = SegRef {
                file,
                segment: SegmentIndex::new(position as u32),
            };
            asked_again |= self.reject_outlier(segment, refetch)?;
        }
        if !outliers.is_empty() {
            self.warn(JobWarning::DisputedFileLayout {
                file,
                rejected_segments: outliers.len() as u32,
            });
        }
        if asked_again {
            return Ok(());
        }
        let mut holes = Vec::new();
        if self.files[file.index()].remaining == 0 {
            self.check_layout(file, leader, size);
            holes = layout::holes(&self.files[file.index()].placed, leader, size);
        }
        self.files[file.index()].placed = Vec::new();
        let name = match name {
            Some(name) => name,
            None => {
                self.warn(JobWarning::UnsafeFileName { file });
                generated_file_name(file.index())
            }
        };
        let name = self.names.claim(&name);
        if !holes.is_empty()
            && let Some((needed, available)) = self.fast.lost(hope::Loss::Holes {
                name: name.clone(),
                size,
                ranges: holes,
            })
        {
            return Err(unrepairable(needed, available));
        }
        let guess = self.job.plan.nzb.files[file.index()].name_guess.clone();
        if let Some(from) = guess.filter(|guess| *guess != name) {
            self.event(JobEvent::FileRenamed {
                file,
                from,
                to: name.clone(),
            });
        }
        self.files[file.index()].finalizing = true;
        self.counters.finalizing += 1;
        self.set_counted_bytes(file, size);
        let shard = file.index() % self.writer_senders.len().max(1);
        let sent = self
            .writer_senders
            .get(shard)
            .map(|writer| writer.send(WriterCommand::Finalize { file, name, size }));
        match sent {
            Some(Ok(())) => Ok(()),
            _ => Err(internal("a writer stopped before its files were finalized")),
        }
    }

    /// The article of a segment disagrees with the rest of its file. Another server gets to
    /// try if there is one that has not delivered it; else it is missing. Returns whether it
    /// was asked for again.
    pub(super) fn reject_outlier(&mut self, segment: SegRef, refetch: bool) -> Result<bool, Stop> {
        let usable = if refetch {
            self.usable
        } else {
            ServerSet::default()
        };
        let Some(SegmentState::Done { facts, .. }) = self.table.get(segment) else {
            return Err(internal("an outlier is not in its file"));
        };
        let fate = self.table.outlier(segment, usable)?;
        let state = &mut self.files[segment.file.index()];
        let at = state
            .placed
            .iter()
            .position(|placed| placed.segment == segment.segment);
        let len = at.map_or(0, |at| u64::from(state.placed.swap_remove(at).len));
        self.counters.segments_done = self.counters.segments_done.saturating_sub(1);
        match fate {
            Fate::Requeued { tried } => {
                state.tally.retract(facts);
                state.remaining += 1;
                self.counters.bytes_done = self.counters.bytes_done.saturating_sub(len);
                self.counters.unresolved += 1;
                self.queue.push_back(segment, tried);
                Ok(true)
            }
            Fate::Lost(reason) => {
                self.counters.segments_missing += 1;
                self.event(JobEvent::SegmentMissing {
                    file: segment.file,
                    segment: segment.segment,
                    reason,
                });
                Ok(false)
            }
        }
    }

    /// A complete file whose articles overlap, or leave bytes that no missing segment accounts
    /// for, is damaged in a way nothing else counts.
    pub(super) fn check_layout(&mut self, file: FileIndex, winner: FactsId, size: u64) {
        let layout = layout::check(&mut self.files[file.index()].placed, winner, size);
        let accounted = self.job.plan.files[file.index()].gaps > 0
            || self
                .table
                .file(file)
                .iter()
                .any(|state| matches!(state, SegmentState::Missing { .. }));
        if layout.overlapping || (layout.uncovered && !accounted) {
            self.counters.inconsistent_files += 1;
            self.files[file.index()].inconsistent = true;
            self.warn(JobWarning::InconsistentFileLayout {
                file,
                overlapping: layout.overlapping,
                uncovered: layout.uncovered,
            });
        }
    }

    /// What a file adds to the byte total: its size once the articles have said it, else the
    /// NZB's estimate.
    pub(super) fn recount_bytes(&mut self, file: FileIndex) {
        let size = self.files[file.index()]
            .tally
            .leader()
            .map(|(_, claim)| claim.facts.size);
        if let Some(size) = size {
            self.set_counted_bytes(file, size);
        }
    }

    pub(super) fn set_counted_bytes(&mut self, file: FileIndex, size: u64) {
        let state = &mut self.files[file.index()];
        self.counters.bytes_total = self
            .counters
            .bytes_total
            .saturating_sub(state.counted_bytes)
            .saturating_add(size);
        state.counted_bytes = size;
    }
}
