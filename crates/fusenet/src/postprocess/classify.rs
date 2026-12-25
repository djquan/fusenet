//! What a downloaded file is, judged by its content and not by the name a poster gave it.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use fusenet_par2::looks_like_par2;

use crate::report::ArchiveFormat;

/// How many leading bytes tell the formats apart.
const PREFIX: usize = 8;

const RAR4: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5: &[u8] = b"Rar!\x1a\x07\x01\x00";
const SEVEN_ZIP: &[u8] = b"7z\xbc\xaf\x27\x1c";
const ZIP: &[u8] = b"PK\x03\x04";

/// Extensions of formats that are RAR archives read whole by the programs that open them, such
/// as a comic book reader.
const BUILT_ON_RAR: &[&str] = &[".cbr"];

/// What a file's first bytes, and for the formats that need it its name, say it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Signature {
    /// PAR2 data, an index or a recovery volume.
    Par2,
    /// A RAR 4 or RAR 5 volume.
    Rar,
    /// An archive the engine leaves packed by default.
    Packed(ArchiveFormat),
    /// Anything else: a result as it is.
    Other,
}

impl Signature {
    /// Reads the start of `path` and judges it with `name`, which is what the file is called,
    /// not necessarily what it is called on disk.
    pub(super) fn of(path: &Path, name: &str) -> io::Result<Self> {
        let mut prefix = [0u8; PREFIX];
        let mut filled = 0;
        let mut file = File::open(path)?;
        while filled < PREFIX {
            match file.read(&mut prefix[filled..])? {
                0 => break,
                read => filled += read,
            }
        }
        Ok(Self::sniff(&prefix[..filled], name))
    }

    /// A PAR2 file whose first packet was damaged has no magic, but its later packets still
    /// count, so a `.par2` name is enough. A zip signature alone would also claim documents and
    /// packages that are zip containers, so a zip needs its extension as well. A RAR archive is
    /// unpacked under any name but that of a format built on RAR.
    fn sniff(prefix: &[u8], name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if looks_like_par2(prefix) || lower.ends_with(".par2") {
            Self::Par2
        } else if BUILT_ON_RAR
            .iter()
            .any(|extension| lower.ends_with(extension))
        {
            Self::Other
        } else if prefix.starts_with(RAR4) || prefix.starts_with(RAR5) {
            Self::Rar
        } else if prefix.starts_with(SEVEN_ZIP) {
            Self::Packed(ArchiveFormat::SevenZip)
        } else if prefix.starts_with(ZIP) && lower.ends_with(".zip") {
            Self::Packed(ArchiveFormat::Zip)
        } else {
            Self::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_decides_and_the_name_only_helps_where_content_is_damaged() {
        let cases: [(&[u8], &str, Signature); 14] = [
            (b"PAR2\0PKT", "a1b2c3", Signature::Par2),
            (b"\0\0\0\0\0\0\0\0", "x.vol1+2.PAR2", Signature::Par2),
            (b"Rar!\x1a\x07\x00\xcf", "a1b2c3", Signature::Rar),
            (b"Rar!\x1a\x07\x01\x00", "movie.mkv", Signature::Rar),
            (b"Rar!\x1a\x07\x02\x00", "x.rar", Signature::Other),
            (b"Rar!\x1a\x07", "x.rar", Signature::Other),
            (
                b"7z\xbc\xaf\x27\x1c\0\x04",
                "blob",
                Signature::Packed(ArchiveFormat::SevenZip),
            ),
            (
                b"PK\x03\x04\x14\0\0\0",
                "a.zip",
                Signature::Packed(ArchiveFormat::Zip),
            ),
            (
                b"PK\x03\x04\x14\0\0\0",
                "A.ZIP",
                Signature::Packed(ArchiveFormat::Zip),
            ),
            (b"PK\x03\x04\x14\0\0\0", "book.epub", Signature::Other),
            (b"PK\x03\x04\x14\0\0\0", "app.jar", Signature::Other),
            (b"", "empty", Signature::Other),
            (b"MZ\x90\0", "setup.exe", Signature::Other),
            (b"hello", "readme.txt", Signature::Other),
        ];
        for (prefix, name, want) in cases {
            assert_eq!(Signature::sniff(prefix, name), want, "{name}");
        }
    }

    #[test]
    fn a_format_built_on_rar_is_a_result_whatever_its_content() {
        for name in ["comic.cbr", "Comic 001.CBR"] {
            for prefix in [&b"Rar!\x1a\x07\x00\xcf"[..], b"Rar!\x1a\x07\x01\x00"] {
                assert_eq!(Signature::sniff(prefix, name), Signature::Other, "{name}");
            }
        }
    }

    #[test]
    fn a_file_shorter_than_the_prefix_is_read_whole() {
        let dir = std::env::temp_dir().join(format!("fusenet-classify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("short"), b"PAR2").unwrap();
        std::fs::write(dir.join("rar"), b"Rar!\x1a\x07\x00").unwrap();
        std::fs::write(dir.join("empty"), b"").unwrap();
        assert_eq!(
            Signature::of(&dir.join("short"), "short").unwrap(),
            Signature::Other
        );
        assert_eq!(
            Signature::of(&dir.join("rar"), "rar").unwrap(),
            Signature::Rar
        );
        assert_eq!(
            Signature::of(&dir.join("empty"), "empty").unwrap(),
            Signature::Other
        );
        assert_eq!(
            Signature::of(&dir.join("missing"), "missing")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
