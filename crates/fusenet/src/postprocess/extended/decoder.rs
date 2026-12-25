//! 7-Zip only lists and streams. It never receives an output path or an entry name.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use fusenet_rar::EntryPath;
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::{Archive, Format};
use crate::error::{ExtractFailure, JobError};

const LIMIT: usize = 8 << 20;
const TOOL: &str = "/usr/bin/7z";
const LIMITER: &str = "/usr/bin/prlimit";

pub(super) struct Entry {
    pub path: EntryPath,
    pub size: u64,
    pub crc: Option<u32>,
    pub encrypted: bool,
}

pub(super) struct Decoder<'a> {
    archive: &'a Archive,
    process: Child,
    deadline: Instant,
    check: &'a dyn Fn() -> bool,
    checked: Instant,
}

impl Drop for Decoder<'_> {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl<'a> Decoder<'a> {
    pub fn start(
        archive: &'a Archive,
        password: Option<&str>,
        list: bool,
        check: &'a dyn Fn() -> bool,
    ) -> Result<Self, JobError> {
        let unavailable = || archive.error(ExtractFailure::DecoderUnavailable);
        if !Path::new(TOOL).is_file() {
            return Err(unavailable());
        }
        if password.is_some_and(|p| p.len() > 1024 || p.contains(['\0', '\r', '\n'])) {
            return Err(JobError::WrongPassword);
        }
        let path =
            fs::canonicalize(&archive.path).map_err(|e| JobError::from_io(&archive.path, e))?;
        let mut cmd = Command::new(LIMITER);
        cmd.env_clear()
            .env("LANG", "C.UTF-8")
            .current_dir("/")
            .args([
                "--as=1073741824",
                "--core=0",
                "--fsize=0",
                if list { "--cpu=30" } else { "--cpu=1800" },
                "--",
                TOOL,
            ]);
        if list {
            cmd.args(["l", "-slt", "-ba"]);
        } else {
            cmd.args(["x", "-so"]);
        }
        let format = match archive.format {
            Format::Zip => "-tzip",
            Format::Seven => "-t7z",
            Format::Rar4 => "-tRar",
            Format::Rar5 => "-tRar5",
        };
        let process = cmd
            .args([format, "-mmt1", "-sccUTF-8", "-bse0", "-bsp0", "-spd", "--"])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        let now = Instant::now();
        let mut decoder = Self {
            archive,
            process,
            deadline: now + Duration::from_secs(if list { 60 } else { 3600 }),
            check,
            checked: now,
        };
        if let Some(mut input) = decoder.process.stdin.take()
            && let Some(word) = password
        {
            // A decoder that needed no password may already have closed the pipe.
            let _ = writeln!(input, "{word}");
        }
        Ok(decoder)
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, JobError> {
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 200_000_000,
        };
        let failed = || self.archive.error(ExtractFailure::DecoderFailed);
        let out = self.process.stdout.as_mut().ok_or_else(failed)?;
        loop {
            if Instant::now() >= self.deadline {
                return Err(self.archive.error(ExtractFailure::ArchiveLimit));
            }
            if self.checked.elapsed() >= Duration::from_millis(200) {
                if !(self.check)() {
                    return Err(failed());
                }
                self.checked = Instant::now();
            }
            match poll(&mut [PollFd::new(out, PollFlags::IN)], Some(&timeout)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return Err(failed()),
                Ok(_) => return out.read(buf).map_err(|_| failed()),
            }
        }
    }

    pub fn success(&mut self) -> bool {
        self.process.wait().is_ok_and(|exit| exit.success())
    }

    pub fn list(mut self, password: Option<&str>) -> Result<Vec<Entry>, JobError> {
        let mut bytes = Vec::new();
        let mut block = [0_u8; 8192];
        loop {
            let count = self.read(&mut block)?;
            if count == 0 {
                break;
            }
            if bytes.len() + count > LIMIT {
                return Err(self.archive.error(ExtractFailure::ArchiveLimit));
            }
            bytes.extend_from_slice(&block[..count]);
        }
        let failed = || self.archive.error(ExtractFailure::DecoderFailed);
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| failed())?
            .trim_start_matches('\n');
        let prompt = text.starts_with("Enter password");
        if !self.success() {
            return Err(if prompt { wrong(password) } else { failed() });
        }
        let text = if prompt {
            text.split_once('\n').ok_or_else(failed)?.1
        } else {
            text
        };
        let mut entries = Vec::new();
        for record in text.trim_end_matches('\n').split("\n\n") {
            let Some(entry) =
                parse(record, self.archive.format).map_err(|reason| self.archive.error(reason))?
            else {
                continue;
            };
            if entry.encrypted && password.is_none() {
                return Err(JobError::PasswordRequired);
            }
            entries.push(entry);
        }
        if entries.is_empty() {
            return Err(failed());
        }
        Ok(entries)
    }
}

pub(super) fn wrong(password: Option<&str>) -> JobError {
    if password.is_some() {
        JobError::WrongPassword
    } else {
        JobError::PasswordRequired
    }
}

fn parse(record: &str, format: Format) -> Result<Option<Entry>, ExtractFailure> {
    let invalid = ExtractFailure::DecoderFailed;
    let mut fields = std::collections::HashMap::new();
    for line in record.split('\n') {
        let (key, value) = line.split_once(" = ").ok_or(invalid.clone())?;
        if fields.len() >= 64 || fields.insert(key, value).is_some() {
            return Err(invalid);
        }
    }
    let get = |key| fields.get(key).copied().unwrap_or_default();
    let name = get("Path");
    let path = EntryPath::new(name)
        .filter(|_| !name.chars().any(char::is_control))
        .ok_or_else(|| ExtractFailure::UnsafeName {
            name: name.to_owned(),
        })?;
    let size = get("Size").parse::<u64>().map_err(|_| invalid.clone())?;
    let attributes = get("Attributes");
    let mut directory = get("Folder") == "+" || attributes.starts_with('D');
    for attr in attributes.split_ascii_whitespace() {
        if attr.len() == 10 {
            match attr.as_bytes()[0] {
                b'd' => directory = true,
                b'-' | b'0' => {}
                _ => return Err(ExtractFailure::SpecialFile),
            }
        }
    }
    if ["Symbolic Link", "Hard Link", "Copy Link", "Reparse", "Link"]
        .iter()
        .any(|key| !get(*key).is_empty())
        || get("Alternate Stream") == "+"
        || get("Anti") == "+"
    {
        return Err(ExtractFailure::SpecialFile);
    }
    if get("Split Before") == "+" || get("Split After") == "+" || !get("Comment").is_empty() {
        return Err(invalid);
    }
    if directory {
        return if size == 0 { Ok(None) } else { Err(invalid) };
    }
    let crc = match get("CRC") {
        "" if matches!(format, Format::Seven) => None,
        "" if size == 0 => Some(0),
        text => Some(u32::from_str_radix(text, 16).map_err(|_| invalid)?),
    };
    Ok(Some(Entry {
        path,
        size,
        crc,
        encrypted: get("Encrypted") == "+",
    }))
}
