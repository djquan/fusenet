//! On-demand inspection of a file already recorded in a library. The client names a movie
//! or episode. Only a bounded prefix of the open video reaches ffprobe, through a pipe.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use rustix::fs::{AtFlags, Dir, FileType, Mode, open, openat, statat};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;

use super::Visit;
use crate::collect::Library;
use crate::collect::files::video_extension;
use crate::http::{pages::render, reply};
use crate::unfollowed::{FOLDER, READ, regular};

const PROBE: &str = "/usr/bin/ffprobe";
const LIMITER: &str = "/usr/bin/prlimit";
const MAX_INPUT: u64 = 32 << 20;
const MAX_OUTPUT: u64 = 256 << 10;
static READERS: Semaphore = Semaphore::const_new(2);

type Facts = Vec<(&'static str, String)>;

#[derive(askama::Template)]
#[template(path = "media.html")]
struct Details {
    facts: Facts,
}

pub(super) async fn details(
    visit: &Visit,
    library: Library,
    title: i64,
    path: Option<PathBuf>,
) -> Response<Body> {
    let Ok(_reader) = READERS.try_acquire() else {
        return reply::text(StatusCode::OK, "Media reader busy");
    };
    let Ok(library) = library.for_title(visit.app.store(), title).await else {
        return reply::empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    let mut facts = Vec::new();
    if let Some(path) = path
        && library.is_there(visit.app.store()).await.unwrap_or(false)
        && let Ok(Ok(video)) =
            tokio::task::spawn_blocking(move || local(library.root(), &path)).await
    {
        if let Some(tracks) = probe(Path::new(PROBE), video.file, video.format).await {
            facts = tracks;
        }
        facts.extend(
            video
                .sidecars
                .into_iter()
                .map(|name| ("Subtitle file", name)),
        );
    }
    reply::html(StatusCode::OK, render(&Details { facts }))
}

struct Video {
    file: File,
    format: &'static str,
    sidecars: Vec<String>,
}

fn local(root: &Path, path: &Path) -> io::Result<Video> {
    let invalid = io::ErrorKind::InvalidInput;
    let format = match video_extension(path) {
        Some("mkv") => "matroska",
        Some("mp4" | "m4v") => "mov",
        Some("ts") => "mpegts",
        Some("avi") => "avi",
        Some("wmv") => "asf",
        _ => return Err(invalid.into()),
    };
    let stem = path.file_stem().and_then(OsStr::to_str).ok_or(invalid)?;
    let mut folder = open(root, FOLDER, Mode::empty())?;
    for part in path.parent().ok_or(invalid)?.components() {
        let Component::Normal(name) = part else {
            return Err(invalid.into());
        };
        folder = openat(&folder, name, FOLDER, Mode::empty())?;
    }
    let file = regular(openat(
        &folder,
        path.file_name().ok_or(invalid)?,
        READ,
        Mode::empty(),
    )?)?;
    let mut sidecars = Vec::new();
    for entry in Dir::read_from(&folder)?.take(4096) {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        let Some(name) = name.to_str() else { continue };
        let Some(tail) = name.strip_prefix(stem).and_then(|s| s.strip_prefix('.')) else {
            continue;
        };
        let extension = tail
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            extension.as_str(),
            "srt" | "ass" | "ssa" | "vtt" | "sub" | "idx" | "sup"
        ) && let Ok(info) = statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW)
            && FileType::from_raw_mode(info.st_mode) == FileType::RegularFile
        {
            sidecars.push(name.to_owned());
            if sidecars.len() == 32 {
                break;
            }
        }
    }
    sidecars.sort();
    Ok(Video {
        file,
        format,
        sidecars,
    })
}

async fn probe(tool: &Path, file: File, format: &str) -> Option<Facts> {
    let mut child = tokio::process::Command::new(LIMITER)
        .env_clear()
        .current_dir("/")
        .args(["--as=536870912", "--core=0", "--fsize=0", "--cpu=5", "--"])
        .arg(tool)
        .args([
            "-v", "error", "-protocol_whitelist", "pipe", "-f", format,
            "-threads", "1", "-max_alloc", "33554432", "-probesize", "8388608",
            "-analyzeduration", "5000000", "-show_entries",
            "stream=codec_name,codec_type,width,height,color_transfer,channels:stream_tags=language:stream_disposition=forced,hearing_impaired,attached_pic",
            "-of", "json", "-i", "pipe:0",
        ])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .kill_on_drop(true).spawn().ok()?;
    let mut input = child.stdin.take()?;
    let mut output = child.stdout.take()?.take(MAX_OUTPUT + 1);
    let run = async {
        let send = async move {
            let mut data = tokio::fs::File::from_std(file).take(MAX_INPUT);
            // ffprobe normally closes its end once it has read the headers.
            let _ = tokio::io::copy(&mut data, &mut input).await;
        };
        let mut bytes = Vec::new();
        let (_, read, exit) = tokio::join!(send, output.read_to_end(&mut bytes), child.wait());
        if read.ok()? as u64 > MAX_OUTPUT || !exit.ok()?.success() {
            return None;
        }
        let report: Report = serde_json::from_slice(&bytes).ok()?;
        Some(report.facts())
    };
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .ok()?
}

#[derive(Deserialize)]
struct Report {
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: String,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    channels: Option<u32>,
    color_transfer: Option<String>,
    tags: Option<Tags>,
    #[serde(default)]
    disposition: Disposition,
}

#[derive(Deserialize)]
struct Tags {
    language: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Disposition {
    attached_pic: u8,
    forced: u8,
    hearing_impaired: u8,
}

impl Report {
    fn facts(self) -> Facts {
        let mut facts = Vec::new();
        for stream in self.streams.into_iter().take(64) {
            let mut value = stream.codec_name.unwrap_or_else(|| "unknown".into());
            let label = match stream.codec_type.as_str() {
                "video" if stream.disposition.attached_pic == 0 => {
                    if let (Some(width), Some(height)) = (stream.width, stream.height) {
                        value.push_str(&format!(" · {width} × {height}"));
                    }
                    match stream.color_transfer.as_deref() {
                        Some("smpte2084") => value.push_str(" · HDR (PQ)"),
                        Some("arib-std-b67") => value.push_str(" · HDR (HLG)"),
                        _ => {}
                    }
                    "Video"
                }
                "audio" => {
                    if let Some(channels) = stream.channels {
                        value.push_str(&format!(" · {channels} ch"));
                    }
                    "Audio"
                }
                "subtitle" => {
                    if stream.disposition.forced != 0 {
                        value.push_str(" · forced");
                    }
                    if stream.disposition.hearing_impaired != 0 {
                        value.push_str(" · SDH");
                    }
                    "Subtitle"
                }
                _ => continue,
            };
            if let Some(language) = stream.tags.and_then(|tags| tags.language)
                && language.len() <= 32
                && language != "und"
                && !language.is_empty()
                && language
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            {
                value.push_str(" · ");
                value.push_str(&language);
            }
            facts.push((label, value));
        }
        facts
    }
}

#[cfg(test)]
mod tests;
