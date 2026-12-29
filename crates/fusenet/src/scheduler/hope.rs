//! Telling, while the download runs, that PAR2 repair has become impossible.
//!
//! A post that cannot be repaired is better failed after its first few lost files than after the
//! last gigabyte. Once the PAR2 index is read, the slice size and the names of the protected
//! files are known, and every file the download settles with bytes missing damages a number of
//! slices that no more fetching changes. Each damaged slice needs one recovery block, and the
//! blocks that exist are the ones the NZB lists in its recovery volumes.
//!
//! The count is a lower bound. A loss only counts when it can be placed in the set by name, and
//! articles still to come can only add damage, so a verdict of "hopeless" is never wrong. A post
//! with obfuscated names never trips it, and is judged after the download as before.
//!
//! A volume whose name does not say how many blocks it holds counts for as many as its size in
//! the NZB could hold once the slice size is known, which is at least what it holds. When the
//! NZB left out the size of any of its articles, that size is a guess, so the volume counts
//! for as many blocks as any loss needs.

use std::collections::HashSet;

use fusenet_nzb::{FileKind, Nzb};

use crate::options::PostProcess;
use crate::postprocess::{IndexFacts, blocks_at_most};

/// What a settled file lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Loss {
    /// None of the file arrived.
    Whole { name: String },
    /// A file of `size` bytes that has holes where articles are missing, as `start..end` ranges.
    Holes {
        name: String,
        size: u64,
        ranges: Vec<(u64, u64)>,
    },
}

/// The slices a set file loses to `ranges`, each slice counted once.
fn slices_in(ranges: &mut [(u64, u64)], slice_size: u64) -> u64 {
    let mut counted_through: Option<u64> = None;
    let mut slices = 0;
    ranges.sort_unstable();
    for &(start, end) in ranges.iter() {
        if end <= start {
            continue;
        }
        let last = (end - 1) / slice_size;
        let first = (start / slice_size).max(counted_through.map_or(0, |through| through + 1));
        if last >= first {
            slices += last - first + 1;
        }
        counted_through = Some(counted_through.map_or(last, |through| through.max(last)));
    }
    slices
}

/// The running count of lost slices against recovery blocks on offer.
pub(super) struct FailFast {
    enabled: bool,
    /// Another file of the post can supply what a missing one of that name did not.
    ambiguous: HashSet<String>,
    available: u32,
    /// The NZB's sizes of the volumes whose names do not say how many blocks they hold, or
    /// `None` for one whose size the NZB guessed at.
    uncounted: Vec<Option<u64>>,
    index: Option<IndexFacts>,
    /// Losses of files settled before the index was read.
    waiting: Vec<Loss>,
    needed: u64,
}

impl FailFast {
    /// Repair is possible only in the modes that repair.
    pub(super) fn new(nzb: &Nzb, mode: PostProcess) -> Self {
        let mut available = 0u32;
        let mut uncounted = Vec::new();
        for file in &nzb.files {
            match file.kind {
                FileKind::Par2Volume {
                    blocks: Some(blocks),
                } => available = available.saturating_add(blocks),
                FileKind::Par2Volume { blocks: None } => {
                    uncounted.push((!file.size_estimated()).then(|| {
                        file.segments
                            .iter()
                            .fold(0u64, |sum, segment| sum.saturating_add(segment.bytes))
                    }))
                }
                FileKind::Par2Index | FileKind::Payload => {}
            }
        }
        let enabled = matches!(mode, PostProcess::Repair | PostProcess::Unpack)
            && (available > 0 || !uncounted.is_empty());
        let mut ambiguous = HashSet::new();
        if enabled {
            let mut seen = HashSet::new();
            for name in nzb.files.iter().filter_map(|file| file.name_guess.as_ref()) {
                if !seen.insert(name) {
                    ambiguous.insert(name.clone());
                }
            }
        }
        Self {
            enabled,
            ambiguous,
            available,
            uncounted,
            index: None,
            waiting: Vec::new(),
            needed: 0,
        }
    }

    /// Without a possible verdict the scheduler can skip collecting names and holes.
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    /// The index the caller read. Returns `(needed, available)` if repair cannot work.
    pub(super) fn index_read(&mut self, index: IndexFacts) -> Option<(u32, u32)> {
        if !self.enabled {
            return None;
        }
        for bytes in std::mem::take(&mut self.uncounted) {
            self.available = self.available.saturating_add(
                bytes.map_or(u32::MAX, |bytes| blocks_at_most(bytes, index.slice_size)),
            );
        }
        if self.available == 0 || self.available == u32::MAX {
            self.enabled = false;
            self.waiting = Vec::new();
            return None;
        }
        self.index = Some(index);
        for loss in std::mem::take(&mut self.waiting) {
            self.count(loss);
        }
        self.verdict()
    }

    /// A file settled with something missing. Returns `(needed, available)` if repair cannot
    /// work.
    pub(super) fn lost(&mut self, loss: Loss) -> Option<(u32, u32)> {
        if !self.enabled {
            return None;
        }
        if self.index.is_some() {
            self.count(loss);
        } else {
            self.waiting.push(loss);
        }
        self.verdict()
    }

    fn count(&mut self, loss: Loss) {
        let Some(index) = &mut self.index else {
            return;
        };
        let (name, holes) = match loss {
            Loss::Whole { name } => (name, None),
            Loss::Holes { name, size, ranges } => (name, Some((size, ranges))),
        };
        let Some(Some(length)) = index.files.get(&name).copied() else {
            return;
        };
        if self.ambiguous.contains(&name) {
            return;
        }
        let lost = match holes {
            Some((size, _)) if size != length => return,
            Some((_, mut ranges)) => slices_in(&mut ranges, index.slice_size),
            None => length.div_ceil(index.slice_size),
        };
        // A second report of the same name cannot prove a second loss of these slices.
        index.files.remove(&name);
        self.needed = self.needed.saturating_add(lost);
    }

    /// A post with no recovery blocks is left to post-processing, which says what is missing.
    fn verdict(&self) -> Option<(u32, u32)> {
        let needed = u32::try_from(self.needed).unwrap_or(u32::MAX);
        (self.available > 0 && needed > self.available).then_some((needed, self.available))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> IndexFacts {
        IndexFacts {
            slice_size: 8_000,
            files: [
                ("a.bin".into(), Some(150_000)),
                ("b.bin".into(), Some(70_000)),
            ]
            .into(),
        }
    }

    fn nzb(blocks: &[u32]) -> Nzb {
        let mut xml = String::from("<nzb>");
        for (position, count) in blocks.iter().enumerate() {
            xml.push_str(&format!(
                "<file poster=\"p\" date=\"1\" subject=\"&quot;p.vol{:03}+{count:02}.par2&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">v{position}@x</segment></segments></file>",
                position * 10
            ));
        }
        xml.push_str("</nzb>");
        fusenet_nzb::parse(xml.as_bytes()).unwrap()
    }

    #[test]
    fn slices_are_counted_once_however_many_holes_touch_them() {
        assert_eq!(slices_in(&mut [(20_000, 30_000)], 8_000), 2);
        assert_eq!(slices_in(&mut [(16_000, 16_001)], 8_000), 1);
        assert_eq!(slices_in(&mut [(7_999, 8_001)], 8_000), 2);
        assert_eq!(
            slices_in(&mut [(100, 200), (300, 400), (7_000, 7_100)], 8_000),
            1
        );
        assert_eq!(
            slices_in(&mut [(20_000, 30_000), (30_000, 40_000)], 8_000),
            3
        );
        assert_eq!(
            slices_in(&mut [(24_000, 32_000), (20_000, 30_000)], 8_000),
            2
        );
        assert_eq!(slices_in(&mut [(5, 5)], 8_000), 0);
    }

    #[test]
    fn a_post_is_hopeless_when_the_lost_slices_outnumber_the_blocks() {
        let mut fast = FailFast::new(&nzb(&[1, 2, 4, 8]), PostProcess::Unpack);
        assert_eq!(fast.available, 15);
        assert_eq!(fast.index_read(index()), None);
        let hole = |from, to| Loss::Holes {
            name: "b.bin".into(),
            size: 70_000,
            ranges: vec![(from, to)],
        };
        assert_eq!(fast.lost(hole(10_000, 20_000)), None, "2 slices of 15");
        assert_eq!(
            fast.lost(Loss::Whole {
                name: "a.bin".into()
            }),
            Some((21, 15)),
            "19 more slices"
        );
    }

    #[test]
    fn what_was_lost_before_the_index_arrived_counts_when_it_does() {
        let mut fast = FailFast::new(&nzb(&[1]), PostProcess::Repair);
        assert_eq!(
            fast.lost(Loss::Whole {
                name: "a.bin".into()
            }),
            None
        );
        assert_eq!(fast.index_read(index()), Some((19, 1)));
    }

    #[test]
    fn a_loss_that_the_set_does_not_describe_counts_for_nothing() {
        let mut fast = FailFast::new(&nzb(&[1]), PostProcess::Unpack);
        fast.index_read(index());
        assert_eq!(
            fast.lost(Loss::Whole {
                name: "other.bin".into()
            }),
            None
        );
        assert_eq!(
            fast.lost(Loss::Holes {
                name: "a.bin".into(),
                size: 149_999,
                ranges: vec![(0, 149_999)],
            }),
            None,
            "a file of another length is not the set's file"
        );
    }

    #[test]
    fn a_volume_whose_name_gives_no_count_holds_at_most_what_its_size_allows() {
        // A recovery block takes its slice and 68 bytes of packet framing.
        let blocks_in = |blocks: u64| blocks * (8_000 + 68);
        let post = |bytes: &[u64]| {
            let mut xml = String::from("<nzb>");
            for (position, bytes) in bytes.iter().enumerate() {
                xml.push_str(&format!(
                    "<file poster=\"p\" date=\"1\" subject=\"&quot;p.vol-{:02}.par2&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"{bytes}\" number=\"1\">v{position}@x</segment></segments></file>",
                    position + 1
                ));
            }
            xml.push_str("</nzb>");
            fusenet_nzb::parse(xml.as_bytes()).unwrap()
        };
        let whole_a = || Loss::Whole {
            name: "a.bin".into(),
        };

        let mut fast = FailFast::new(
            &post(&[blocks_in(1), blocks_in(2) + 8_067]),
            PostProcess::Unpack,
        );
        assert_eq!(fast.index_read(index()), None);
        assert_eq!(fast.lost(whole_a()), Some((19, 3)));

        let mut fast = FailFast::new(&post(&[blocks_in(1), blocks_in(18)]), PostProcess::Unpack);
        assert_eq!(fast.index_read(index()), None);
        assert_eq!(fast.lost(whole_a()), None, "19 blocks may be there");
    }

    #[test]
    fn a_volume_whose_name_gives_no_count_and_whose_nzb_size_is_a_guess_could_hold_enough() {
        let index = IndexFacts {
            slice_size: 1_000_000,
            files: [("a.bin".into(), Some(30_000_000))].into(),
        };
        let segment = |number: u32, bytes: Option<u64>| {
            let bytes = bytes.map_or_else(String::new, |bytes| format!(" bytes=\"{bytes}\""));
            format!("<segment{bytes} number=\"{number}\">u{number}@x</segment>")
        };
        let post = |segments: &[String]| {
            let xml = format!(
                "<nzb><file poster=\"p\" date=\"1\" subject=\"&quot;p.vol000+01.par2&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">c@x</segment></segments></file><file poster=\"p\" date=\"1\" subject=\"&quot;p.vol-01.par2&quot; yEnc (1/2)\"><groups><group>g</group></groups><segments>{}</segments></file></nzb>",
                segments.concat()
            );
            fusenet_nzb::parse(xml.as_bytes()).unwrap()
        };
        let whole_a = || Loss::Whole {
            name: "a.bin".into(),
        };

        let mut fast = FailFast::new(&post(&[segment(1, Some(500_000))]), PostProcess::Unpack);
        assert_eq!(fast.index_read(index.clone()), None);
        assert_eq!(
            fast.lost(whole_a()),
            Some((30, 1)),
            "a listed size bounds the volume"
        );

        for guessed in [
            vec![segment(1, None)],
            vec![segment(1, Some(500_000)), segment(2, None)],
        ] {
            let mut fast = FailFast::new(&post(&guessed), PostProcess::Unpack);
            assert_eq!(fast.index_read(index.clone()), None);
            assert_eq!(
                fast.lost(whole_a()),
                None,
                "articles of any size may hide behind a guessed size"
            );
        }
    }

    #[test]
    fn a_second_copy_of_a_file_may_cover_the_one_that_was_lost() {
        let mut post = nzb(&[1]);
        for _ in 0..2 {
            let mut payload = post.files[0].clone();
            payload.name_guess = Some("a.bin".into());
            payload.kind = FileKind::Payload;
            post.files.push(payload);
        }
        let mut fast = FailFast::new(&post, PostProcess::Repair);
        fast.index_read(index());
        assert_eq!(
            fast.lost(Loss::Whole {
                name: "a.bin".into()
            }),
            None
        );
        assert_eq!(
            fast.lost(Loss::Whole {
                name: "b.bin".into()
            }),
            Some((9, 1))
        );
    }

    #[test]
    fn a_set_file_can_only_spend_its_repair_budget_once() {
        let mut fast = FailFast::new(&nzb(&[20]), PostProcess::Repair);
        for _ in 0..2 {
            fast.lost(Loss::Whole {
                name: "a.bin".into(),
            });
        }
        assert_eq!(fast.index_read(index()), None);
        assert_eq!(fast.needed, 19);
    }

    #[test]
    fn jobs_that_do_not_repair_never_fail_fast() {
        for mode in [PostProcess::DownloadOnly, PostProcess::Verify] {
            let mut fast = FailFast::new(&nzb(&[1]), mode);
            assert_eq!(fast.index_read(index()), None);
            assert_eq!(
                fast.lost(Loss::Whole {
                    name: "a.bin".into()
                }),
                None
            );
        }
        let payload_only = fusenet_nzb::parse(
            b"<nzb><file poster=\"p\" date=\"1\" subject=\"&quot;a.bin&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">a@x</segment></segments></file></nzb>",
        )
        .unwrap();
        let mut no_volumes = FailFast::new(&payload_only, PostProcess::Unpack);
        no_volumes.lost(Loss::Whole {
            name: "a.bin".into(),
        });
        assert!(
            no_volumes.waiting.is_empty(),
            "without volumes, no index can give a verdict"
        );
        assert_eq!(no_volumes.index_read(index()), None);
        assert_eq!(
            no_volumes.lost(Loss::Whole {
                name: "a.bin".into()
            }),
            None,
            "no recovery blocks, nothing to count against"
        );
    }
}
