//! `get_files`: the files of a job on the queue, from its NZB, as `build_file_list` of 4.5.4
//! lists them.
//!
//! The engine knows how far each file is, but only the one job it runs, and the server keeps no
//! per-file progress, so every file is `active` and has all of its size left. SABnzbd also
//! reports `finished` files and `queued` extra PAR2 volumes, which this build has no state for.

use fusenet::JobId;
use fusenet::nzb::NzbFile;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::format::{age, mb2};
use super::reply::SabAnswer;
use crate::domain::Timestamp;

const PREFIX: &str = "SABnzbd_nzf_";
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Serialize)]
struct Entry {
    filename: String,
    mbleft: String,
    mb: String,
    bytes: String,
    age: String,
    nzf_id: String,
    status: &'static str,
}

#[derive(Serialize)]
struct Files {
    files: Vec<Entry>,
}

/// The id of file `index` of the NZB with this digest: the same for the same file whenever it is
/// asked and after a restart, which a client may count on. It is the first 8 bytes of the SHA-256
/// of `nzf`, the digest and the index in 4 little-endian bytes, each taken modulo 36 into `a-z0-9`.
pub fn nzf_id(content: &JobId, index: usize) -> String {
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    let digest = Sha256::new()
        .chain_update(b"nzf")
        .chain_update(content.as_bytes())
        .chain_update(index.to_le_bytes())
        .finalize();
    let suffix: String = digest
        .iter()
        .take(8)
        .map(|byte| char::from(ALPHABET[usize::from(byte % 36)]))
        .collect();
    format!("{PREFIX}{suffix}")
}

/// `{"files":[]}`: what SABnzbd answers for a job it does not have on the queue.
pub fn none() -> SabAnswer {
    answer_of(Vec::new())
}

/// The files of a job whose NZB has digest `content` and lists `files`. A file's size is the sum
/// of its articles' sizes, as the job's is, and its age counts from the date the NZB gives it,
/// which is none when the date is missing, ahead of `now`, or so far behind that the age is no
/// number.
pub fn answer(content: &JobId, files: &[NzbFile], now: Timestamp) -> SabAnswer {
    answer_of(
        files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let bytes = file
                    .segments
                    .iter()
                    .fold(0u64, |sum, segment| sum.saturating_add(segment.bytes));
                let seconds = file
                    .date
                    .and_then(|date| now.secs().checked_sub(date))
                    .and_then(|age| u64::try_from(age).ok())
                    .unwrap_or(0);
                Entry {
                    filename: file
                        .name_guess
                        .clone()
                        .unwrap_or_else(|| file.subject.clone()),
                    mbleft: mb2(bytes),
                    mb: mb2(bytes),
                    bytes: format!("{bytes}.00"),
                    age: age(seconds),
                    nzf_id: nzf_id(content, index),
                    status: "active",
                }
            })
            .collect(),
    )
}

fn answer_of(files: Vec<Entry>) -> SabAnswer {
    SabAnswer::json(&Files { files })
}
