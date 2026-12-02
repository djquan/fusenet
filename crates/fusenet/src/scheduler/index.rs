//! Reading the post's PAR2 index while it downloads. One reading serves every use of it: the
//! writers hash the slices of the files they write, the fail-fast count places lost slices, and
//! early unpacking of an obfuscated post learns which files are volumes of which sets.
//!
//! The index is the first PAR2 file the download finishes that holds a recovery set. A file is
//! read when its NZB entry says it is PAR2 data, or when its name has no extension, which an
//! obfuscated post's PAR2 files may lack. Its first bytes say whether it is PAR2 data before
//! anything more of it is read, and at most [`MAX_LOOKED_AT`] files are looked at.

use fusenet_par2::RecoverySet;

use super::*;
use crate::hashing::Layout;
use crate::postprocess::{IndexFacts, read_index};

/// How many files of a post are looked at to find its PAR2 index.
const MAX_LOOKED_AT: u32 = 4096;

pub(super) enum Index {
    /// Nothing after the download uses it.
    Unwanted,
    Looking {
        looked_at: u32,
    },
    Read,
}

impl Index {
    pub(super) fn of(job: &Job) -> Self {
        if job.post_process == PostProcess::DownloadOnly {
            Self::Unwanted
        } else {
            Self::Looking { looked_at: 0 }
        }
    }
}

impl Scheduler {
    /// A file is whole in `files/`: reads it off the scheduler's thread if it may be the index.
    pub(super) fn index_look_at(&mut self, file: FileIndex) {
        let Index::Looking { looked_at } = &mut self.index else {
            return;
        };
        let entry = &self.job.plan.nzb.files[file.index()];
        let may_be = match entry.kind {
            FileKind::Par2Index | FileKind::Par2Volume { .. } => true,
            FileKind::Payload => entry
                .name_guess
                .as_deref()
                .is_none_or(|name| !name.contains('.')),
        };
        if !may_be || *looked_at >= MAX_LOOKED_AT {
            return;
        }
        let Some(path) = self.files[file.index()]
            .output
            .as_ref()
            .map(|output| output.path.clone())
        else {
            return;
        };
        *looked_at += 1;
        let inbox = self.inbox_tx.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(set) = read_index(&path) {
                let _ = inbox.blocking_send(Inbound::RecoveryIndex(Box::new(set)));
            }
        });
    }

    /// A PAR2 file said what the post's files are. The first to say it is the index.
    pub(super) fn index_read(&mut self, set: RecoverySet) -> Result<(), Stop> {
        if !matches!(self.index, Index::Looking { .. }) {
            return Ok(());
        }
        self.index = Index::Read;
        if let Some((needed, available)) = self.fast.index_read(IndexFacts::of(&set)) {
            return Err(unrepairable(needed, available));
        }
        if let Some(layout) = Layout::of(&set) {
            let layout = Arc::new(layout);
            for writer in &self.writer_senders {
                let _ = writer.send(WriterCommand::Index(Arc::clone(&layout)));
            }
        }
        self.direct_index(set);
        Ok(())
    }
}
