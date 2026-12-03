//! What a job will fetch and in which order, decided once from the NZB.

use std::sync::Arc;

use fusenet_nzb::{FileKind, Nzb};
use sha2::{Digest, Sha256};

use crate::error::SubmitError;
use crate::ids::FileIndex;
use crate::options::PostProcess;
use crate::report::SkippedFile;

/// What the job knows about one NZB file before any article arrives.
#[derive(Debug, Clone)]
pub(crate) struct FilePlan {
    /// Whether the job fetches the file at all.
    pub(crate) scheduled: bool,
    /// Listed segments.
    pub(crate) segments: u32,
    /// Segment numbers the NZB leaves out.
    pub(crate) gaps: u32,
    /// Of the gaps, those past the last listed segment. Only the subject's total says they
    /// exist, and articles that reach the file's end say they do not.
    pub(crate) tail_gaps: u32,
    /// The NZB's total for the file's segments, in encoded bytes.
    pub(crate) estimated_bytes: u64,
    /// The group a server that wants one for `BODY` gets: the first the NZB names.
    pub(crate) group: Option<Arc<str>>,
}

impl FilePlan {
    /// Whether the file's segments can be told apart without a `=ypart` line.
    pub(crate) fn is_multi_segment(&self) -> bool {
        self.segments.saturating_add(self.gaps) > 1
    }
}

#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) nzb: Arc<Nzb>,
    pub(crate) files: Vec<FilePlan>,
    /// The scheduled files in fetch order.
    pub(crate) order: Vec<FileIndex>,
    /// Listed segments of every file, scheduled or not, indexed by file.
    pub(crate) segment_counts: Vec<u32>,
    /// What the job needs: scheduled segments plus the gaps in scheduled files.
    pub(crate) segments_total: u32,
    /// Scheduled bytes, as the NZB lists them.
    pub(crate) bytes_estimate: u64,
    pub(crate) skipped: Vec<SkippedFile>,
    /// A digest of every file's segment count and message-ids in order, so a journal can tell
    /// whether the numbering it recorded is the one this plan has.
    pub(crate) layout: [u8; 32],
}

impl Plan {
    /// Fetch order: the PAR2 index first (it names the files early), then the payload in NZB
    /// order, then, only when the job wants everything, the recovery volumes. Recovery volumes
    /// the job does not fetch are recorded as skipped. Every volume describes the set as the
    /// index does, so a post with payload that names no index has its smallest volume fetched
    /// in its place.
    pub(crate) fn build(nzb: Arc<Nzb>, post_process: PostProcess) -> Result<Self, SubmitError> {
        let fetch_volumes = post_process == PostProcess::DownloadOnly;
        let bytes_of = |file: &fusenet_nzb::NzbFile| {
            file.segments
                .iter()
                .fold(0u64, |sum, segment| sum.saturating_add(segment.bytes))
        };
        let names_no_index = nzb
            .files
            .iter()
            .all(|file| file.kind != FileKind::Par2Index);
        let has_payload = nzb.files.iter().any(|file| file.kind == FileKind::Payload);
        let stand_in = if names_no_index && has_payload {
            nzb.files
                .iter()
                .enumerate()
                .filter(|(_, file)| matches!(file.kind, FileKind::Par2Volume { .. }))
                .min_by_key(|(position, file)| (bytes_of(file), *position))
                .map(|(position, _)| position)
        } else {
            None
        };
        let mut files = Vec::with_capacity(nzb.files.len());
        let (mut indexes, mut payload, mut volumes, mut skipped) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (position, file) in nzb.files.iter().enumerate() {
            let index = FileIndex::new(u32::try_from(position).unwrap_or(u32::MAX));
            let kind = if stand_in == Some(position) {
                FileKind::Par2Index
            } else {
                file.kind
            };
            let scheduled = fetch_volumes || !matches!(kind, FileKind::Par2Volume { .. });
            let last = file.segments.last().map(|segment| segment.number);
            let tail = file.gaps.iter().filter(|&&gap| Some(gap) > last).count();
            files.push(FilePlan {
                scheduled,
                segments: u32::try_from(file.segments.len()).unwrap_or(u32::MAX),
                gaps: u32::try_from(file.gaps.len()).unwrap_or(u32::MAX),
                tail_gaps: u32::try_from(tail).unwrap_or(u32::MAX),
                estimated_bytes: bytes_of(file),
                group: file.groups.first().map(|group| Arc::from(group.as_str())),
            });
            match kind {
                FileKind::Par2Index => indexes.push(index),
                FileKind::Par2Volume { .. } if scheduled => volumes.push(index),
                FileKind::Par2Volume { blocks } => skipped.push(SkippedFile {
                    file: index,
                    name_guess: file.name_guess.clone(),
                    recovery_blocks: blocks,
                    estimated_bytes: bytes_of(file),
                    size_guessed: file.size_estimated(),
                }),
                FileKind::Payload => payload.push(index),
            }
        }
        indexes.sort_by_key(|index| (files[index.index()].estimated_bytes, *index));
        let order: Vec<FileIndex> = indexes.into_iter().chain(payload).chain(volumes).collect();
        if order.is_empty() {
            return Err(SubmitError::NothingToDownload);
        }
        let scheduled = order.iter().map(|index| &files[index.index()]);
        let segments_total = scheduled.clone().fold(0u32, |sum, file| {
            sum.saturating_add(file.segments).saturating_add(file.gaps)
        });
        let bytes_estimate =
            scheduled.fold(0u64, |sum, file| sum.saturating_add(file.estimated_bytes));
        let segment_counts = files.iter().map(|file| file.segments).collect();
        let layout = layout_digest(&nzb);
        Ok(Self {
            nzb,
            files,
            order,
            segment_counts,
            segments_total,
            bytes_estimate,
            skipped,
            layout,
        })
    }
}

impl Plan {
    /// Makes a file the plan skipped one the job fetches, after everything else. Returns
    /// whether it was skipped.
    pub(crate) fn activate(&mut self, file: FileIndex) -> bool {
        let Some(entry) = self.files.get_mut(file.index()) else {
            return false;
        };
        if entry.scheduled {
            return false;
        }
        entry.scheduled = true;
        self.order.push(file);
        self.segments_total = self
            .segments_total
            .saturating_add(entry.segments)
            .saturating_add(entry.gaps);
        self.bytes_estimate = self.bytes_estimate.saturating_add(entry.estimated_bytes);
        self.skipped.retain(|skipped| skipped.file != file);
        true
    }

    /// The articles of `file` reach its end, so no segment of it lies past the last one the NZB
    /// lists, whatever the subject's total said. Returns how many gaps that takes away.
    pub(crate) fn end_arrived(&mut self, file: FileIndex) -> u32 {
        let Some(entry) = self.files.get_mut(file.index()) else {
            return 0;
        };
        let tail = std::mem::take(&mut entry.tail_gaps);
        entry.gaps = entry.gaps.saturating_sub(tail);
        if entry.scheduled {
            self.segments_total = self.segments_total.saturating_sub(tail);
        }
        tail
    }
}

fn layout_digest(nzb: &Nzb) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for file in &nzb.files {
        hasher.update((file.segments.len() as u64).to_le_bytes());
        for segment in &file.segments {
            hasher.update(segment.message_id.as_str().as_bytes());
            hasher.update([0]);
        }
    }
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nzb(files: &[(&str, &[u64])]) -> Arc<Nzb> {
        let mut xml = String::from("<nzb>");
        for (name, sizes) in files {
            xml.push_str(&format!(
                "<file poster=\"p\" date=\"1\" subject=\"&quot;{name}&quot; yEnc (1/{})\"><groups><group>g.one</group><group>g.two</group></groups><segments>",
                sizes.len()
            ));
            for (number, bytes) in sizes.iter().enumerate() {
                xml.push_str(&format!(
                    "<segment bytes=\"{bytes}\" number=\"{}\">{name}-{number}@x</segment>",
                    number + 1
                ));
            }
            xml.push_str("</segments></file>");
        }
        xml.push_str("</nzb>");
        Arc::new(fusenet_nzb::parse(xml.as_bytes()).unwrap())
    }

    fn post() -> Arc<Nzb> {
        nzb(&[
            ("a.rar", &[100, 100]),
            ("p.vol000+01.par2", &[50]),
            ("p.par2", &[30, 30]),
            ("b.rar", &[100]),
            ("p.vol001+02.par2", &[70, 70]),
        ])
    }

    fn names(plan: &Plan) -> Vec<&str> {
        plan.order
            .iter()
            .map(|index| plan.nzb.files[index.index()].name_guess.as_deref().unwrap())
            .collect()
    }

    #[test]
    fn the_par2_index_comes_first_then_payload_in_nzb_order_and_volumes_are_skipped() {
        let plan = Plan::build(post(), PostProcess::Unpack).unwrap();
        assert_eq!(names(&plan), ["p.par2", "a.rar", "b.rar"]);
        assert_eq!(plan.segments_total, 2 + 2 + 1);
        assert_eq!(plan.bytes_estimate, 60 + 200 + 100);
        let skipped: Vec<_> = plan
            .skipped
            .iter()
            .map(|s| (s.file.get(), s.recovery_blocks, s.name_guess.as_deref()))
            .collect();
        assert_eq!(
            skipped,
            [
                (1, Some(1), Some("p.vol000+01.par2")),
                (4, Some(2), Some("p.vol001+02.par2"))
            ]
        );
        assert!(!plan.files[1].scheduled && plan.files[0].scheduled);
    }

    #[test]
    fn download_only_fetches_the_volumes_last() {
        let plan = Plan::build(post(), PostProcess::DownloadOnly).unwrap();
        assert_eq!(
            names(&plan),
            [
                "p.par2",
                "a.rar",
                "b.rar",
                "p.vol000+01.par2",
                "p.vol001+02.par2"
            ]
        );
        assert!(plan.skipped.is_empty());
        assert_eq!(plan.segments_total, 2 + 2 + 1 + 1 + 2);
    }

    #[test]
    fn an_activated_volume_is_fetched_last_and_counted_once() {
        let mut plan = Plan::build(post(), PostProcess::Unpack).unwrap();
        assert!(plan.activate(FileIndex::new(4)));
        assert!(!plan.activate(FileIndex::new(4)), "already fetched");
        assert!(!plan.activate(FileIndex::new(0)), "never skipped");
        assert!(!plan.activate(FileIndex::new(99)), "not in the NZB");
        assert_eq!(
            names(&plan),
            ["p.par2", "a.rar", "b.rar", "p.vol001+02.par2"]
        );
        assert!(plan.files[4].scheduled);
        assert_eq!(plan.segments_total, 2 + 2 + 1 + 2);
        assert_eq!(plan.bytes_estimate, 60 + 200 + 100 + 140);
        let skipped: Vec<u32> = plan.skipped.iter().map(|s| s.file.get()).collect();
        assert_eq!(skipped, [1]);
    }

    #[test]
    fn every_stage_beyond_the_download_skips_the_volumes() {
        for mode in [
            PostProcess::Verify,
            PostProcess::Repair,
            PostProcess::Unpack,
        ] {
            let plan = Plan::build(post(), mode).unwrap();
            assert_eq!(plan.order.len(), 3, "{mode:?}");
        }
    }

    #[test]
    fn the_smallest_par2_index_goes_first() {
        let plan = Plan::build(
            nzb(&[("big.par2", &[500]), ("small.par2", &[10]), ("x.bin", &[1])]),
            PostProcess::Unpack,
        )
        .unwrap();
        assert_eq!(names(&plan), ["small.par2", "big.par2", "x.bin"]);
    }

    #[test]
    fn a_post_that_names_no_index_fetches_its_smallest_volume_first_in_the_index_s_place() {
        let skipped =
            |plan: &Plan| -> Vec<u32> { plan.skipped.iter().map(|s| s.file.get()).collect() };
        let uncounted = Plan::build(
            nzb(&[
                ("p.vol-02.par2", &[70, 70]),
                ("a.rar", &[100]),
                ("p.vol-01.par2", &[50]),
                ("p.vol-03.par2", &[90, 90, 90]),
            ]),
            PostProcess::Unpack,
        )
        .unwrap();
        assert_eq!(names(&uncounted), ["p.vol-01.par2", "a.rar"]);
        assert_eq!(skipped(&uncounted), [0, 3]);

        let counted = Plan::build(
            nzb(&[
                ("p.vol001+02.par2", &[70, 70]),
                ("a.rar", &[100]),
                ("p.vol000+01.par2", &[50]),
            ]),
            PostProcess::Unpack,
        )
        .unwrap();
        assert_eq!(names(&counted), ["p.vol000+01.par2", "a.rar"]);
        assert_eq!(skipped(&counted), [0]);
    }

    #[test]
    fn a_post_without_par2_skips_nothing_and_names_its_group() {
        let plan = Plan::build(nzb(&[("a.bin", &[10])]), PostProcess::Unpack).unwrap();
        assert!(plan.skipped.is_empty());
        assert_eq!(plan.files[0].group.as_deref(), Some("g.one"));
    }

    #[test]
    fn a_post_of_only_skipped_volumes_has_nothing_to_download() {
        let only_volumes = nzb(&[("p.vol000+01.par2", &[5])]);
        assert!(matches!(
            Plan::build(only_volumes.clone(), PostProcess::Unpack),
            Err(SubmitError::NothingToDownload)
        ));
        assert!(Plan::build(only_volumes, PostProcess::DownloadOnly).is_ok());
    }

    #[test]
    fn gaps_count_toward_the_total_of_scheduled_files_only() {
        let xml = "<nzb><file poster=\"p\" date=\"1\" subject=\"&quot;a.bin&quot; yEnc (1/4)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">a1@x</segment><segment bytes=\"9\" number=\"4\">a4@x</segment></segments></file></nzb>";
        let plan = Plan::build(
            Arc::new(fusenet_nzb::parse(xml.as_bytes()).unwrap()),
            PostProcess::Unpack,
        )
        .unwrap();
        assert_eq!(plan.files[0].gaps, 2);
        assert_eq!(plan.segments_total, 4);
        assert!(plan.files[0].is_multi_segment());
    }

    #[test]
    fn a_file_whose_end_arrived_loses_only_the_gaps_past_its_last_listed_segment() {
        let xml = "<nzb><file poster=\"p\" date=\"1\" subject=\"&quot;a.bin&quot; yEnc (1/9)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">a1@x</segment><segment bytes=\"9\" number=\"4\">a4@x</segment></segments></file><file poster=\"p\" date=\"1\" subject=\"&quot;p.vol0+1.par2&quot; yEnc (1/3)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">v1@x</segment></segments></file><file poster=\"p\" date=\"1\" subject=\"&quot;p.par2&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"9\" number=\"1\">i1@x</segment></segments></file></nzb>";
        let mut plan = Plan::build(
            Arc::new(fusenet_nzb::parse(xml.as_bytes()).unwrap()),
            PostProcess::Unpack,
        )
        .unwrap();
        assert_eq!((plan.files[0].gaps, plan.files[0].tail_gaps), (7, 5));
        assert_eq!(plan.segments_total, 1 + 9);
        assert_eq!(plan.end_arrived(FileIndex::new(0)), 5);
        assert_eq!((plan.files[0].gaps, plan.files[0].tail_gaps), (2, 0));
        assert_eq!(
            plan.segments_total,
            1 + 4,
            "the two holes between 1 and 4 stay"
        );
        assert_eq!(plan.end_arrived(FileIndex::new(0)), 0, "once");
        assert_eq!(plan.end_arrived(FileIndex::new(1)), 2);
        assert_eq!(
            plan.segments_total,
            1 + 4,
            "a skipped volume was never in the total"
        );
        assert_eq!(plan.end_arrived(FileIndex::new(9)), 0, "not in the NZB");
    }
}
