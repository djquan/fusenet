//! Taking over what an earlier run left in the work directory.

use super::*;

impl Scheduler {
    /// Takes over what an earlier run left in its files: those segments are done, as if they
    /// had just been written.
    pub(super) fn restore(&mut self) {
        let resume = std::mem::take(&mut self.job.resume);
        for restored in resume.files {
            let file = restored.file;
            for kept in restored.kept {
                let segment = SegRef {
                    file,
                    segment: kept.segment,
                };
                let Some(facts) = restored.facts.get(usize::from(kept.facts)) else {
                    continue;
                };
                let state = &mut self.files[file.index()];
                let vote = state.tally.vote(facts.clone(), kept.segment);
                if vote == OVERFLOW || self.table.restore(segment, vote).is_err() {
                    continue;
                }
                state.placed.push(Placed {
                    segment: kept.segment,
                    offset: kept.offset,
                    len: kept.len,
                    claim: vote,
                    crowded: false,
                });
                state.created = true;
                state.remaining = state.remaining.saturating_sub(1);
                state.bytes_done += u64::from(kept.len);
                self.counters.segments_done += 1;
                self.counters.bytes_done += u64::from(kept.len);
                self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
                self.resumed += 1;
            }
            self.recount_bytes(file);
            if self.files[file.index()].remaining == 0 {
                self.whole_at_start.push(file);
            }
        }
        self.journal_lost = resume.lost;
    }

    /// Tells the journal and the caller what the earlier run left, and settles the files that
    /// were whole when it ended.
    pub(super) fn resume_from_earlier_run(&mut self) -> Result<(), Stop> {
        for file in std::mem::take(&mut self.journal_lost) {
            self.journal.reset(file.get());
        }
        if self.resumed > 0 {
            self.event(JobEvent::Resumed {
                segments: self.resumed,
                bytes: self.counters.bytes_done,
            });
        }
        for file in std::mem::take(&mut self.whole_at_start) {
            self.finalize_file(file, true)?;
        }
        Ok(())
    }
}
