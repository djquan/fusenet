//! Newtypes for the identifiers that all look like integers or byte strings.

use std::fmt;

use sha2::{Digest, Sha256};

/// Identifies a job: the SHA-256 of the NZB bytes, so submitting the same NZB again names the
/// same work directory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId([u8; 32]);

impl JobId {
    /// The id of the job an NZB with these exact bytes makes.
    pub fn from_nzb_bytes(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// The raw digest.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The id that [`Display`](fmt::Display) writes as `text`: 64 lowercase hexadecimal digits.
    /// `None` for any other text. A caller that stores ids as text reads them back with this.
    pub fn from_hex(text: &str) -> Option<Self> {
        fn digit(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            }
        }
        let text = text.as_bytes();
        if text.len() != 64 {
            return None;
        }
        let (pairs, _) = text.as_chunks::<2>();
        let mut digest = [0u8; 32];
        for (byte, [high, low]) in digest.iter_mut().zip(pairs) {
            *byte = digit(*high)? << 4 | digit(*low)?;
        }
        Some(Self(digest))
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JobId({self})")
    }
}

macro_rules! index_newtype {
    ($(#[$meta:meta])* $name:ident, shown_from $first:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            /// Wraps a position.
            pub const fn new(index: u32) -> Self {
                Self(index)
            }

            /// The position as a number.
            pub const fn get(self) -> u32 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", u64::from(self.0) + $first)
            }
        }
    };
}

index_newtype!(
    /// A server's position in [`Config::servers`](crate::Config::servers). It is zero-based
    /// for code and for `--json`; [`Display`](fmt::Display) counts from 1, the way a person
    /// counts the `[[server]]` tables, and is the only place text gets that number.
    ServerId,
    shown_from 1
);
index_newtype!(
    /// A file's position in the NZB's file list, [`Nzb::files`](crate::nzb::Nzb::files). It
    /// stays the file's identity when the file is renamed.
    FileIndex,
    shown_from 0
);
index_newtype!(
    /// A segment's zero-based position in [`NzbFile::segments`](crate::nzb::NzbFile::segments),
    /// which is sorted by segment number. It is not the segment number the NZB prints.
    SegmentIndex,
    shown_from 0
);

impl FileIndex {
    pub(crate) fn index(self) -> usize {
        self.get() as usize
    }
}

impl SegmentIndex {
    pub(crate) fn index(self) -> usize {
        self.get() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_id_is_the_sha256_of_the_bytes_in_hex() {
        let id = JobId::from_nzb_bytes(b"abc");
        assert_eq!(
            id.to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(format!("{id:?}"), format!("JobId({id})"));
    }

    #[test]
    fn an_id_is_read_back_from_the_text_it_displays_as_and_from_nothing_else() {
        for seed in [&b"abc"[..], b"", b"another nzb"] {
            let id = JobId::from_nzb_bytes(seed);
            assert_eq!(JobId::from_hex(&id.to_string()), Some(id));
        }
        let text = JobId::from_nzb_bytes(b"abc").to_string();
        assert_eq!(JobId::from_hex(&text.to_uppercase()), None);
        assert_eq!(JobId::from_hex(&text[1..]), None);
        assert_eq!(JobId::from_hex(&format!("{text}0")), None);
        assert_eq!(JobId::from_hex(&format!("g{}", &text[1..])), None);
        assert_eq!(JobId::from_hex(&format!("{text}.removing")), None);
        assert_eq!(JobId::from_hex(""), None);
    }

    #[test]
    fn the_same_bytes_name_the_same_job_and_other_bytes_do_not() {
        assert_eq!(JobId::from_nzb_bytes(b"x"), JobId::from_nzb_bytes(b"x"));
        assert_ne!(JobId::from_nzb_bytes(b"x"), JobId::from_nzb_bytes(b"y"));
    }

    #[test]
    fn indices_round_trip_and_print_as_numbers() {
        assert_eq!(FileIndex::new(7).get(), 7);
        assert_eq!(FileIndex::new(7).to_string(), "7");
        assert_eq!(SegmentIndex::new(3).index(), 3);
    }

    #[test]
    fn a_server_prints_one_higher_than_its_index() {
        assert_eq!(ServerId::new(0).get(), 0);
        assert_eq!(ServerId::new(0).to_string(), "1");
        assert_eq!(ServerId::new(1).to_string(), "2");
        assert_eq!(ServerId::new(u32::MAX).to_string(), "4294967296");
    }
}
