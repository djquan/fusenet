//! An NZB as it comes in: unzipped under the cap, parsed, and reduced to the facts a job row
//! keeps. The bytes stay as they are, because their SHA-256 is the job's content id and the
//! file `nzb/` keeps.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use flate2::read::MultiGzDecoder;
use fusenet::nzb::{self, ParseError};

/// The most an NZB may hold once unzipped, as HP12 and HP16 have it.
pub const NZB_CAP: usize = 100 << 20;

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// Why an NZB was not taken in.
#[derive(Debug, thiserror::Error)]
pub enum IntakeError {
    /// The upload could not be read.
    #[error("the upload could not be read: {0}")]
    Read(#[source] io::Error),
    /// A gzip file that is not one.
    #[error("the file is not valid gzip: {0}")]
    Gzip(#[source] io::Error),
    /// More than the cap, once unzipped.
    #[error("the NZB is over {} MiB once unzipped", NZB_CAP >> 20)]
    TooLarge,
    /// Not an NZB, or an NZB with nothing to download.
    #[error("not an NZB: {0}")]
    NotNzb(#[from] ParseError),
}

/// What a job keeps of its NZB's document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The first `title` of the NZB's head.
    pub title: Option<String>,
    /// The first `category` of the NZB's head.
    pub category: Option<String>,
    /// The sum of the segments' sizes.
    pub bytes_total: u64,
    /// The files with at least one valid segment.
    pub files_total: u32,
}

/// An NZB that parsed: its bytes, unzipped, and its facts.
#[derive(Debug)]
pub struct Intake {
    /// The document as bytes. The content id of a job is their SHA-256.
    pub bytes: Vec<u8>,
    /// What the row will hold.
    pub facts: Facts,
}

impl Intake {
    /// The NZB in a file, which may be gzip. Blocking: the parse is the work.
    pub fn from_file(path: &Path) -> Result<Self, IntakeError> {
        Self::from_open(File::open(path).map_err(IntakeError::Read)?)
    }

    /// The NZB in a file that is already open, which may be gzip. Blocking, like
    /// [`from_file`](Self::from_file).
    pub fn from_open(file: File) -> Result<Self, IntakeError> {
        Self::from_reader(BufReader::new(file))
    }

    /// The NZB in `bytes`, which may be gzip. A plain one is parsed where it is.
    pub fn from_vec(bytes: Vec<u8>) -> Result<Self, IntakeError> {
        if bytes.starts_with(&GZIP_MAGIC) {
            return Self::from_reader(bytes.as_slice());
        }
        if bytes.len() > NZB_CAP {
            return Err(IntakeError::TooLarge);
        }
        let facts = parse(&bytes)?;
        Ok(Self { bytes, facts })
    }

    fn from_reader(mut reader: impl Read) -> Result<Self, IntakeError> {
        let mut magic = [0u8; 2];
        let mut have = 0;
        while have < magic.len() {
            match reader.read(&mut magic[have..]) {
                Ok(0) => break,
                Ok(n) => have += n,
                Err(error) => return Err(IntakeError::Read(error)),
            }
        }
        let head = &magic[..have];
        let mut bytes = Vec::new();
        let limit = NZB_CAP as u64 + 1;
        if head == GZIP_MAGIC {
            MultiGzDecoder::new(head.chain(reader))
                .take(limit)
                .read_to_end(&mut bytes)
                .map_err(IntakeError::Gzip)?;
        } else {
            head.chain(reader)
                .take(limit)
                .read_to_end(&mut bytes)
                .map_err(IntakeError::Read)?;
        }
        if bytes.len() > NZB_CAP {
            return Err(IntakeError::TooLarge);
        }
        let facts = parse(&bytes)?;
        Ok(Self { bytes, facts })
    }
}

fn parse(bytes: &[u8]) -> Result<Facts, ParseError> {
    let document = nzb::parse(bytes)?;
    let bytes_total = document
        .files
        .iter()
        .flat_map(|file| &file.segments)
        .fold(0u64, |sum, segment| sum.saturating_add(segment.bytes));
    Ok(Facts {
        title: document.meta.title,
        category: document.meta.category,
        bytes_total,
        files_total: u32::try_from(document.files.len()).unwrap_or(u32::MAX),
    })
}
