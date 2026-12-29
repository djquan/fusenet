//! What became of the segments and files of a job: articles that arrived or did not, bytes
//! that were written, files that were settled and moved.

use super::*;

impl Scheduler {
    /// Correct the estimate for an article that was assigned under the limit.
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
        if let Some(bucket) = &mut self.limiter {
            bucket.finish(segment, wire_bytes);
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
            } => {
                let file = &mut self.files[segment.file.index()];
                let vote = file.tally.vote(facts, segment.segment);
                file.placed.push(Placed {
                    segment: segment.segment,
                    offset,
                    len: u32::try_from(len).unwrap_or(u32::MAX),
                    claim: vote,
                    crowded: false,
                });
                self.table.decoded(segment, server, vote)?;
                self.counters.writing += 1;
                let stats = &mut self.state_mut(server).stats;
                stats.articles_fetched += 1;
                stats.bytes_fetched += wire_bytes;
                self.recount_bytes(segment.file);
            }
            Finished::Missing {
                segment,
                reason,
                wire_bytes,
            } => {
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
            Retries::new(self.tuning.transient_retries, self.servers.len()),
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
        if reason == MissingReason::ServerFailed {
            self.counters.lost_to_servers += 1;
        }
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
            } else if self.fast.enabled()
                && let Some(name) = self.job.plan.nzb.files[file.index()].name_guess.clone()
                && let Some((needed, available)) = self.fast.lost(hope::Loss::Whole { name })
            {
                return Err(unrepairable(needed, available));
            }
        }
        Ok(())
    }

    pub(super) fn written(&mut self, report: WriteReport) -> Result<(), Stop> {
        let landed = match report.result {
            Ok(landed) => landed,
            Err(failure) => {
                return Err(Stop::Failed(JobError::from_io(
                    failure.path,
                    failure.source,
                )));
            }
        };
        self.counters.writing = self.counters.writing.saturating_sub(1);
        self.last_progress = Instant::now();
        let facts = self.table.written(report.segment)?;
        let file = report.segment.file;
        if !std::mem::replace(&mut self.files[file.index()].created, true) {
            self.direct_first_bytes(file);
        }
        if facts == OVERFLOW {
            self.disown(report.segment, report.offset, report.len as u64)?;
            self.table.outlier(report.segment, ServerSet::default())?;
            self.resolve_missing(report.segment, MissingReason::Outlier)?;
        } else {
            match landed {
                Landed::Whole => self.journal_done(report.segment, report.offset, report.len),
                Landed::Crowded => self.crowded(report.segment),
            }
            self.counters.segments_done += 1;
            self.counters.bytes_done += report.len as u64;
            self.files[file.index()].bytes_done += report.len as u64;
            self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
            self.segment_resolved(report.segment.file)?;
        }
        self.assign()
    }

    /// The segment's article committed over bytes another had committed first, which stayed:
    /// its file's finalize decides whose they should be, and the journal does not vouch for it.
    fn crowded(&mut self, segment: SegRef) {
        if let Some(placed) = self.files[segment.file.index()]
            .placed
            .iter_mut()
            .rev()
            .find(|placed| placed.segment == segment.segment)
        {
            placed.crowded = true;
        }
    }

    /// The bytes the segment's article put at `offset` are not its file's: the next article
    /// that claims them may write them.
    fn disown(&self, segment: SegRef, offset: u64, len: u64) -> Result<(), Stop> {
        let sent = self.writer_of(segment.file).map(|writer| {
            writer.send(WriterCommand::Disown {
                segment,
                offset,
                len,
            })
        });
        match sent {
            Some(Ok(())) => Ok(()),
            _ => Err(internal("a writer stopped before its files were finalized")),
        }
    }

    /// The journal forgets what it recorded of the file and is told again what is in it now, so
    /// a rerun never trusts bytes an article the file disowned put there, which the next
    /// article to claim them may already have written.
    fn rejournal(&mut self, file: FileIndex, winner: FactsId) {
        self.journal.reset(file.get());
        let state = &self.files[file.index()];
        let Some(claim) = state.tally.claim(winner) else {
            return;
        };
        for article in &state.placed {
            if article.claim == winner && !article.crowded {
                self.journal.done(
                    file.get(),
                    article.segment.get(),
                    &claim.facts,
                    article.offset,
                    article.len,
                );
            }
        }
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

    pub(super) fn finalized(&mut self, report: FinalizeReport) -> Result<(), Stop> {
        self.counters.finalizing = self.counters.finalizing.saturating_sub(1);
        match report.result {
            Ok(file) => {
                self.files[report.file.index()].output = Some(file);
                self.index_look_at(report.file);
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
        let displaced = layout::displaced(&self.files[file.index()].placed, leader);
        // An article the tally refused was disowned when it landed; once the articles it may
        // have displaced are found, it is no longer in the file in any way. The rejected are
        // taken out in the same pass, each segment's first placement.
        let mut rejected: HashMap<SegmentIndex, Option<Placed>> = outliers
            .iter()
            .map(|&position| SegmentIndex::new(position as u32))
            .chain(displaced.iter().copied())
            .map(|segment| (segment, None))
            .collect();
        self.files[file.index()].placed.retain(|article| {
            if article.claim == OVERFLOW {
                return false;
            }
            match rejected.get_mut(&article.segment) {
                Some(taken @ None) => {
                    *taken = Some(*article);
                    false
                }
                _ => true,
            }
        });
        let mut asked_again = false;
        let blamed = outliers
            .iter()
            .map(|&position| (SegmentIndex::new(position as u32), true));
        for (segment, blamed) in blamed.chain(displaced.iter().map(|&segment| (segment, false))) {
            let placed = rejected.remove(&segment).flatten();
            asked_again |=
                self.reject_outlier(SegRef { file, segment }, placed, refetch, blamed)?;
        }
        if !outliers.is_empty() {
            self.warn(JobWarning::DisputedFileLayout {
                file,
                rejected_segments: outliers.len() as u32,
            });
        }
        if !outliers.is_empty() || !displaced.is_empty() {
            self.rejournal(file, leader);
        }
        if asked_again {
            return Ok(());
        }
        if layout::reaches_end(&self.files[file.index()].placed, leader, size) {
            let disproved = self.job.plan.end_arrived(file);
            self.counters.segments_missing =
                self.counters.segments_missing.saturating_sub(disproved);
        }
        let mut holes = Vec::new();
        if self.files[file.index()].remaining == 0 {
            holes = self.check_layout(file, leader, size);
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
        self.files[file.index()].name = Some(name.clone());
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
        let sent = self
            .writer_of(file)
            .map(|writer| writer.send(WriterCommand::Finalize { file, name, size }));
        match sent {
            Some(Ok(())) => Ok(()),
            _ => Err(internal("a writer stopped before its files were finalized")),
        }
    }

    /// The article of a segment is not to stay in its file: it disagrees with the rest of it
    /// (`blamed`), or such an article's bytes kept some of its place. Its bytes, `placed`, are
    /// disowned. A server gets to try again if there is one that may, which for a blamed article
    /// is one that has not delivered it; else it is missing. Returns whether it was asked for
    /// again.
    fn reject_outlier(
        &mut self,
        segment: SegRef,
        placed: Option<Placed>,
        refetch: bool,
        blamed: bool,
    ) -> Result<bool, Stop> {
        let usable = if refetch {
            self.usable
        } else {
            ServerSet::default()
        };
        let Some(SegmentState::Done { facts, .. }) = self.table.get(segment) else {
            return Err(internal("an outlier is not in its file"));
        };
        let fate = if blamed {
            self.table.outlier(segment, usable)?
        } else {
            self.table.displaced(segment, usable)?
        };
        let len = placed.map_or(0, |placed| u64::from(placed.len));
        if let Some(placed) = placed {
            self.disown(segment, placed.offset, len)?;
        }
        let state = &mut self.files[segment.file.index()];
        self.counters.segments_done = self.counters.segments_done.saturating_sub(1);
        match fate {
            Fate::Requeued { tried } => {
                state.tally.retract(facts);
                state.remaining += 1;
                state.bytes_done = state.bytes_done.saturating_sub(len);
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
    fn check_layout(&mut self, file: FileIndex, winner: FactsId, size: u64) -> Vec<(u64, u64)> {
        let mut holes = Vec::new();
        let count = self.fast.enabled();
        let layout = layout::check(
            &mut self.files[file.index()].placed,
            winner,
            size,
            |start, end| {
                if count {
                    holes.push((start, end));
                }
            },
        );
        let accounted = !layout.uncovered
            || self.job.plan.files[file.index()].gaps > 0
            || self
                .table
                .file(file)
                .iter()
                .any(|state| matches!(state, SegmentState::Missing { .. }));
        if layout.overlapping || !accounted {
            self.counters.inconsistent_files += 1;
            self.files[file.index()].inconsistent = true;
            self.warn(JobWarning::InconsistentFileLayout {
                file,
                overlapping: layout.overlapping,
                uncovered: layout.uncovered,
            });
        }
        holes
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
