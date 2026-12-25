//! Extra formats and nested archives. Each level adds its files to the same publication plan.
//! Only opaque numbers become names in staging. The final paths go through the RAR path checks.

mod decoder;

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fusenet_rar::EntryPath;

use super::extract::{self, Archives, Claims, Unpacked};
use super::{Held, Observe, PostProcessor, ResultFile, Signature, Update};
use crate::error::{ExtractFailure, JobError};
use crate::report::ArchiveFormat;
use crate::space::Writes;
use decoder::Decoder;

const MAX_ARCHIVES: usize = 128;
const MAX_FILES: usize = 16_384;
const MAX_DEPTH: u8 = 4;
const MAX_BYTES: u64 = 256 << 30;
const MAX_NAMES: usize = 16 << 20;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Zip,
    Seven,
    Rar4,
    Rar5,
}

impl From<ArchiveFormat> for Format {
    fn from(format: ArchiveFormat) -> Self {
        match format {
            ArchiveFormat::Zip => Self::Zip,
            ArchiveFormat::SevenZip => Self::Seven,
        }
    }
}

pub(super) fn separate(archives: &mut Archives, held: &[Held]) -> Vec<(usize, Format)> {
    let mut extra: Vec<_> = archives
        .packed
        .drain(..)
        .map(|(position, format)| (position, format.into()))
        .collect();
    archives.sets.retain(|set| {
        if let [position] = set.volumes.as_slice()
            && extract::encrypted_rar4(&held[*position].path)
        {
            extra.push((*position, Format::Rar4));
            return false;
        }
        true
    });
    extra
}

struct Archive {
    path: PathBuf,
    relative: PathBuf,
    format: Format,
    depth: u8,
}

impl Archive {
    fn error(&self, reason: ExtractFailure) -> JobError {
        extract::failed(&self.relative.to_string_lossy(), reason)
    }

    fn nested(file: &ResultFile, depth: u8) -> Result<Option<Self>, JobError> {
        let name = file.relative.to_string_lossy();
        let io = |e| JobError::from_io(&file.path, e);
        let format = match Signature::of(&file.path, &name).map_err(io)? {
            Signature::Packed(format) => format.into(),
            Signature::Rar => {
                let mut magic = [0; 7];
                File::open(&file.path)
                    .and_then(|mut f| f.read_exact(&mut magic))
                    .map_err(io)?;
                if magic[6] == 0 {
                    Format::Rar4
                } else {
                    Format::Rar5
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(Self {
            path: file.path.clone(),
            relative: file.relative.clone(),
            format,
            depth,
        }))
    }
}

struct Expansion<'a> {
    staging: &'a Path,
    written: &'a Writes,
    claims: Claims,
    bytes_left: u64,
    files_left: usize,
    names_left: usize,
    made: u64,
    started: Instant,
}

impl PostProcessor {
    pub(super) fn expand(
        &self,
        unpacked: &mut Unpacked,
        extra: Vec<(usize, Format)>,
        mut claims: Claims,
        observe: &Observe<'_>,
    ) -> Result<(), JobError> {
        let mut queue = VecDeque::new();
        for (position, format) in extra {
            let file = &self.held[position];
            queue.push_back(Archive {
                path: file.path.clone(),
                relative: file.name().into(),
                format,
                depth: 1,
            });
        }
        for file in &unpacked.results {
            if !claims.claim_exact(&file.relative) {
                return Err(JobError::Internal("a RAR entry lost its path".into()));
            }
        }
        collect(unpacked, &mut queue, self.keep_intermediates, 2)?;
        if queue.is_empty() {
            observe(Update::Fraction(1.0));
            return Ok(());
        }
        let packed = queue.iter().try_fold(0_u64, |sum, archive| {
            let length = fs::metadata(&archive.path)
                .map_err(|e| JobError::from_io(&archive.path, e))?
                .len();
            Ok::<_, JobError>(sum.saturating_add(length))
        })?;
        let staging = self.work.root.join("extended");
        extract::prepare(&staging)?;
        let mut run = Expansion {
            staging: &staging,
            written: &self.written,
            claims,
            bytes_left: packed
                .saturating_mul(256)
                .saturating_add(64 << 20)
                .min(MAX_BYTES),
            files_left: MAX_FILES,
            names_left: MAX_NAMES,
            made: 0,
            started: Instant::now(),
        };
        let result = run.expand(self, unpacked, queue, observe);
        if result.is_err() && fs::remove_dir_all(&staging).is_ok() {
            self.written.removed(run.made);
        }
        result
    }
}

fn collect(
    unpacked: &mut Unpacked,
    queue: &mut VecDeque<Archive>,
    keep: bool,
    depth: u8,
) -> Result<(), JobError> {
    let mut results = Vec::new();
    for file in unpacked.results.drain(..) {
        if let Some(archive) = Archive::nested(&file, depth)? {
            if depth > MAX_DEPTH || queue.len() >= MAX_ARCHIVES {
                return Err(archive.error(ExtractFailure::ArchiveLimit));
            }
            queue.push_back(archive);
            if !keep {
                continue;
            }
        }
        results.push(file);
    }
    unpacked.results = results;
    Ok(())
}

impl Expansion<'_> {
    fn expand(
        &mut self,
        job: &PostProcessor,
        unpacked: &mut Unpacked,
        mut queue: VecDeque<Archive>,
        observe: &Observe<'_>,
    ) -> Result<(), JobError> {
        let mut fraction = 0.0f32;
        let mut count = 0;
        while let Some(archive) = queue.pop_front() {
            count += 1;
            if count + queue.len() > MAX_ARCHIVES
                || self.started.elapsed() > Duration::from_secs(7200)
            {
                return Err(archive.error(ExtractFailure::ArchiveLimit));
            }
            let check = || observe(Update::Fraction(fraction));
            if !check() {
                return Err(archive.error(ExtractFailure::DecoderFailed));
            }
            let mut words = job.passwords.iter().map(String::as_str);
            let mut password = words.next();
            let mut batch = loop {
                let before = self.made;
                let stage = self.staging.join(count.to_string());
                let result = self.unpack(&archive, password, &stage, &check);
                match result {
                    Err(JobError::WrongPassword) if words.len() > 0 => {
                        password = words.next();
                        if stage.exists() {
                            fs::remove_dir_all(&stage).map_err(|e| JobError::from_io(&stage, e))?;
                        }
                        self.written.removed(self.made - before);
                        self.made = before;
                    }
                    other => break other?,
                }
            };
            collect(
                &mut batch,
                &mut queue,
                job.keep_intermediates,
                archive.depth + 1,
            )?;
            unpacked.files = unpacked.files.saturating_add(batch.files);
            unpacked.bytes = unpacked.bytes.saturating_add(batch.bytes);
            unpacked.results.extend(batch.results);
            fraction = fraction.max(count as f32 / (count + queue.len()) as f32);
        }
        observe(Update::Fraction(1.0));
        Ok(())
    }

    fn unpack(
        &mut self,
        archive: &Archive,
        password: Option<&str>,
        stage: &Path,
        check: &dyn Fn() -> bool,
    ) -> Result<Unpacked, JobError> {
        let entries = Decoder::start(archive, password, true, check)?.list(password)?;
        let over = || archive.error(ExtractFailure::ArchiveLimit);
        let total = entries
            .iter()
            .try_fold(0_u64, |bytes, entry| bytes.checked_add(entry.size))
            .ok_or_else(over)?;
        if entries.len() > self.files_left || total > self.bytes_left {
            return Err(over());
        }
        if fs4::available_space(self.staging).is_ok_and(|free| total > free) {
            return Err(JobError::DiskFull {
                path: self.staging.to_owned(),
                needed: Some(total),
            });
        }
        let parent = archive.relative.parent().unwrap_or_else(|| Path::new(""));
        let mut names = 0usize;
        let mut paths = Vec::with_capacity(entries.len());
        for entry in &entries {
            let joined = parent.join(entry.path.as_str());
            let path = EntryPath::new(&joined.to_string_lossy()).ok_or_else(over)?;
            names += path.as_str().len();
            if names > self.names_left {
                return Err(over());
            }
            paths.push(path);
        }
        fs::create_dir(stage).map_err(|e| JobError::from_io(stage, e))?;
        let mut stream = Decoder::start(archive, password, false, check)?;
        let mut buf = vec![0; 128 << 10];
        let encrypted = entries.iter().any(|entry| entry.encrypted);
        for (index, entry) in entries.iter().enumerate() {
            let path = stage.join(index.to_string());
            let io = |e| JobError::from_io(&path, e);
            let mut file = File::create_new(&path).map_err(io)?;
            let mut left = entry.size;
            let mut crc = crc32fast::Hasher::new();
            while left != 0 {
                let want = left.min(buf.len() as u64) as usize;
                let n = stream.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(if encrypted {
                        decoder::wrong(password)
                    } else {
                        archive.error(ExtractFailure::Truncated)
                    });
                }
                file.write_all(&buf[..n]).map_err(io)?;
                crc.update(&buf[..n]);
                self.written.unpacked(n as u64);
                self.made += n as u64;
                left -= n as u64;
            }
            if entry.crc.is_some_and(|expected| crc.finalize() != expected) {
                return Err(if entry.encrypted {
                    decoder::wrong(password)
                } else {
                    archive.error(ExtractFailure::ChecksumMismatch {
                        file: entry.path.to_string(),
                    })
                });
            }
        }
        if stream.read(&mut buf[..1])? != 0 || !stream.success() {
            return Err(archive.error(ExtractFailure::DecoderFailed));
        }
        self.files_left -= entries.len();
        self.names_left -= names;
        self.bytes_left -= total;
        let mut results = Vec::with_capacity(entries.len());
        for (index, entry) in paths.iter().enumerate() {
            let relative = self
                .claims
                .claim(entry)
                .map_err(|path| archive.error(ExtractFailure::PathConflict { path }))?;
            results.push(ResultFile {
                file: None,
                path: stage.join(index.to_string()),
                relative,
            });
        }
        Ok(Unpacked {
            files: entries.len() as u32,
            bytes: total,
            results,
        })
    }
}
