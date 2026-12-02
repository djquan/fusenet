use std::fmt::Write as _;
use std::ops::Range;

use fusenet_yenc::{EncodeOptions, PartInfo, encode_article};
use sha2::{Digest, Sha256};

use crate::synthetic;

/// The newsgroup the generated NZBs list. A server that wants a `GROUP` first accepts this one.
pub const GROUP: &str = "alt.binaries.fusenet.test";

/// Where the articles come from.
#[derive(Debug, Clone)]
pub enum ArticleSource {
    /// Real files, each split into parts of `part_size` bytes.
    Files {
        files: Vec<(String, Vec<u8>)>,
        part_size: usize,
    },
    /// Files of the given sizes whose bytes are a seeded pseudo-random stream keyed by the file
    /// index and the offset (see the `synthetic` module), so 50 GB of articles need no storage
    /// and any range, or the whole file's hash, can be recomputed.
    Synthetic {
        seed: u64,
        files: Vec<(String, u64)>,
        part_size: usize,
    },
}

const HASH_CHUNK: usize = 1 << 20;

impl ArticleSource {
    pub fn file_count(&self) -> usize {
        match self {
            Self::Files { files, .. } => files.len(),
            Self::Synthetic { files, .. } => files.len(),
        }
    }

    pub fn file_name(&self, file: usize) -> Option<&str> {
        match self {
            Self::Files { files, .. } => files.get(file).map(|(name, _)| name.as_str()),
            Self::Synthetic { files, .. } => files.get(file).map(|(name, _)| name.as_str()),
        }
    }

    pub fn file_size(&self, file: usize) -> Option<u64> {
        match self {
            Self::Files { files, .. } => files.get(file).map(|(_, data)| data.len() as u64),
            Self::Synthetic { files, .. } => files.get(file).map(|&(_, size)| size),
        }
    }

    /// Bytes per part. A configured size of 0 acts as 1.
    pub fn part_size(&self) -> u64 {
        let configured = match self {
            Self::Files { part_size, .. } | Self::Synthetic { part_size, .. } => *part_size,
        };
        configured.max(1) as u64
    }

    /// Parts in a file; an empty file has none and is left out of the NZB.
    pub fn part_count(&self, file: usize) -> Option<u32> {
        let parts = self.file_size(file)?.div_ceil(self.part_size());
        Some(u32::try_from(parts).unwrap_or(u32::MAX))
    }

    /// The message-id of part `part` (1-based) of a file. Fixed by the position, so every
    /// server serving this source, and every NZB made from it, uses the same ids.
    pub fn message_id(&self, file: usize, part: u32) -> String {
        format!("{file}.{part}@fusenet.test")
    }

    /// The file and part a message-id names, if this source has them.
    pub(crate) fn locate(&self, message_id: &str) -> Option<(usize, u32)> {
        let (position, _) = message_id.split_once('@')?;
        let (file, part) = position.split_once('.')?;
        let file: usize = file.parse().ok()?;
        let part: u32 = part.parse().ok()?;
        if self.message_id(file, part) != message_id {
            return None;
        }
        self.part_range(file, part).map(|_| (file, part))
    }

    /// The decoded bytes of `range` within a file, or `None` when the file or range is not there.
    pub fn read(&self, file: usize, range: Range<u64>) -> Option<Vec<u8>> {
        if range.start > range.end || range.end > self.file_size(file)? {
            return None;
        }
        let len = usize::try_from(range.end - range.start).ok()?;
        match self {
            Self::Files { files, .. } => {
                let data = &files.get(file)?.1;
                data.get(usize::try_from(range.start).ok()?..usize::try_from(range.end).ok()?)
                    .map(<[u8]>::to_vec)
            }
            Self::Synthetic { seed, .. } => {
                let mut bytes = vec![0; len];
                synthetic::fill(synthetic::file_key(*seed, file), range.start, &mut bytes);
                Some(bytes)
            }
        }
    }

    /// The byte range of part `part` (1-based) within its file.
    pub fn part_range(&self, file: usize, part: u32) -> Option<Range<u64>> {
        let size = self.file_size(file)?;
        let index = u64::from(part.checked_sub(1)?);
        let start = index.checked_mul(self.part_size())?;
        (start < size).then(|| start..(start + self.part_size()).min(size))
    }

    /// The BODY payload of a part: yEnc keyword lines and data, dot stuffed, ending in
    /// `CRLF . CRLF`.
    pub fn article(&self, file: usize, part: u32) -> Option<Vec<u8>> {
        let range = self.part_range(file, part)?;
        let data = self.read(file, range.clone())?;
        let name: Vec<u8> = self
            .file_name(file)?
            .bytes()
            .map(|b| if matches!(b, b'\r' | b'\n') { b'_' } else { b })
            .collect();
        let options = EncodeOptions {
            name: &name,
            file_size: self.file_size(file)?,
            part: Some(PartInfo {
                number: part,
                total: self.part_count(file)?,
                begin: range.start + 1,
            }),
            ..EncodeOptions::default()
        };
        Some(encode_article(&data, &options))
    }

    /// SHA-256 of a whole file. For a synthetic file this generates every byte, so it costs
    /// time proportional to the file's size.
    pub fn expected_sha256(&self, file: usize) -> Option<[u8; 32]> {
        let size = self.file_size(file)?;
        let mut hasher = Sha256::new();
        match self {
            Self::Files { files, .. } => hasher.update(&files.get(file)?.1),
            Self::Synthetic { seed, .. } => {
                let key = synthetic::file_key(*seed, file);
                let mut buffer = vec![0u8; HASH_CHUNK];
                let mut offset = 0;
                while offset < size {
                    let len = HASH_CHUNK.min((size - offset) as usize);
                    synthetic::fill(key, offset, &mut buffer[..len]);
                    hasher.update(&buffer[..len]);
                    offset += len as u64;
                }
            }
        }
        Some(hasher.finalize().into())
    }

    /// An NZB for everything this source serves. `server_name` becomes the poster's domain.
    ///
    /// Each segment's `bytes` is an estimate of the encoded size (the decoded size plus about
    /// 1.6 percent), because the exact size would mean generating every article.
    pub fn nzb(&self, server_name: &str) -> String {
        let mut xml = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" ",
            "\"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n",
            "<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n",
        ));
        let files: Vec<usize> = (0..self.file_count())
            .filter(|&file| self.part_count(file).is_some_and(|parts| parts > 0))
            .collect();
        for (position, &file) in files.iter().enumerate() {
            let (Some(name), Some(parts)) = (self.file_name(file), self.part_count(file)) else {
                continue;
            };
            let _ = write!(
                xml,
                " <file poster=\"{}\" date=\"1700000000\" subject=\"[{}/{}] - &quot;{}&quot; yEnc (1/{parts})\">\n  <groups><group>{GROUP}</group></groups>\n  <segments>\n",
                escape(&format!("poster@{server_name}")),
                position + 1,
                files.len(),
                escape(name),
            );
            for part in 1..=parts {
                let decoded = self
                    .part_range(file, part)
                    .map_or(0, |range| range.end - range.start);
                let encoded = decoded + decoded / 64 + 200;
                let _ = writeln!(
                    xml,
                    "   <segment bytes=\"{encoded}\" number=\"{part}\">{}</segment>",
                    self.message_id(file, part),
                );
            }
            xml.push_str("  </segments>\n </file>\n");
        }
        xml.push_str("</nzb>\n");
        xml
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> ArticleSource {
        ArticleSource::Files {
            files: vec![
                ("a.bin".into(), (0..=255u8).cycle().take(1000).collect()),
                ("b \"q\" & <c>.bin".into(), vec![7; 250]),
                ("empty.bin".into(), vec![]),
            ],
            part_size: 400,
        }
    }

    #[test]
    fn parts_cover_each_file_exactly() {
        let source = files();
        assert_eq!(source.part_count(0), Some(3));
        assert_eq!(source.part_count(1), Some(1));
        assert_eq!(source.part_count(2), Some(0));
        assert_eq!(source.part_count(3), None);
        assert_eq!(source.part_range(0, 1), Some(0..400));
        assert_eq!(source.part_range(0, 3), Some(800..1000));
        assert_eq!(source.part_range(0, 4), None);
        assert_eq!(source.part_range(0, 0), None);
    }

    #[test]
    fn message_ids_round_trip_and_only_canonical_ones_resolve() {
        let source = files();
        for (file, part) in [(0, 1), (0, 3), (1, 1)] {
            assert_eq!(
                source.locate(&source.message_id(file, part)),
                Some((file, part))
            );
        }
        for id in [
            "0.4@fusenet.test",
            "0.0@fusenet.test",
            "3.1@fusenet.test",
            "2.1@fusenet.test",
            "00.1@fusenet.test",
            "0.01@fusenet.test",
            "+0.1@fusenet.test",
            "0.1@other.test",
            "0.1",
            "x.y@fusenet.test",
            "",
        ] {
            assert_eq!(source.locate(id), None, "{id}");
        }
    }

    #[test]
    fn expected_hash_of_files_is_the_sha256_of_the_bytes() {
        let source = files();
        let want: [u8; 32] = Sha256::digest(vec![7u8; 250]).into();
        assert_eq!(source.expected_sha256(1), Some(want));
        assert_eq!(source.expected_sha256(9), None);
    }

    #[test]
    fn synthetic_hash_matches_the_concatenated_parts() {
        let source = ArticleSource::Synthetic {
            seed: 99,
            files: vec![("s.bin".into(), 3_000_001)],
            part_size: 700_000,
        };
        let mut hasher = Sha256::new();
        for part in 1..=source.part_count(0).unwrap() {
            let range = source.part_range(0, part).unwrap();
            hasher.update(source.read(0, range).unwrap());
        }
        let want: [u8; 32] = hasher.finalize().into();
        assert_eq!(source.expected_sha256(0), Some(want));
    }

    #[test]
    fn synthetic_reads_are_random_access_and_bounded() {
        let source = ArticleSource::Synthetic {
            seed: 5,
            files: vec![("big.bin".into(), 50_000_000_000)],
            part_size: 716_800,
        };
        assert_eq!(source.part_count(0), Some(69_755));
        let tail = source.part_range(0, 69_755).unwrap();
        assert_eq!(tail.end, 50_000_000_000);
        assert_eq!(
            source.read(0, tail.clone()).map(|b| b.len() as u64),
            Some(tail.end - tail.start)
        );
        assert_eq!(source.read(0, 49_999_999_999..50_000_000_001), None);
        assert_eq!(source.read(1, 0..1), None);
    }

    #[test]
    fn nzb_lists_every_part_with_escaped_names_and_skips_empty_files() {
        let nzb = files().nzb("news.example");
        assert!(
            nzb.contains("&quot;b &quot;q&quot; &amp; &lt;c&gt;.bin&quot;"),
            "{nzb}"
        );
        assert!(nzb.contains(">0.3@fusenet.test<"));
        assert!(nzb.contains(">1.1@fusenet.test<"));
        assert!(!nzb.contains("empty.bin"));
        assert!(nzb.contains("[2/2]"));
        assert!(nzb.contains("poster@news.example"));
    }

    #[test]
    fn article_is_a_decodable_part_with_its_file_position() {
        let source = files();
        let body = source.article(0, 2).unwrap();
        let mut decoder = fusenet_yenc::Decoder::new();
        let mut out = vec![0; 400];
        let feed = decoder.feed(&body, &mut out).unwrap();
        let fusenet_yenc::Status::Done(part) = feed.status else {
            panic!("not done");
        };
        assert_eq!((part.begin, part.end, part.file_size), (401, 800, 1000));
        assert_eq!(part.part, Some(2));
        assert_eq!(part.total, Some(3));
        assert_eq!(&out[..part.len], &source.read(0, 400..800).unwrap()[..]);
        assert_eq!(feed.consumed, body.len());
    }
}
