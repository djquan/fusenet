//! `fusenet download`: submit an NZB to the engine and show what happens.
//!
//! With `--json` every event is one JSON object per line on stdout. The `event` field is one
//! of `job`, `state`, `resumed`, `warning`, `server_unavailable`, `segment_missing`,
//! `file_renamed`, `repair_planned`, `progress`, and finally exactly one of `completed` or
//! `failed`. A `state` event names the stage the job enters (`downloading`, `verifying`,
//! `repairing`, `extracting`), and a `progress` event carries `stage_fraction` while one of
//! the last three runs. In `completed`, each `skipped` volume's `recovery_blocks` is `null`
//! when its name does not say how many blocks it holds. Anything meant for a person goes to
//! stderr.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Args;
use fusenet::{
    DirectUnpackDiscard, Engine, JobError, JobEvent, JobHandle, JobOptions, JobReport, JobState,
    JobWarning, MissingReason, PostProcess, Progress, UncoveredMissing, human_size,
};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::config::{Env, load, parse_rate, start};
use crate::exit::{self, Failure};
use crate::json::{Object, array};
use crate::print_line;
use crate::text::{agree, plural, uncounted_volumes};

#[derive(Debug, Args)]
pub struct DownloadArgs {
    /// The NZB file to download.
    file: PathBuf,
    /// The directory the job's own directory is made in. The current directory by default.
    #[arg(short, long, default_value = ".")]
    output: PathBuf,
    /// The password of the post's archives. The NZB's `password` metas and a `{{password}}` in
    /// its file name are tried after it.
    #[arg(long)]
    password: Option<String>,
    /// The config file. `~/.config/fusenet/config.toml` by default.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Verify and repair, but leave archives packed. The output then holds the archive volumes.
    #[arg(long, conflicts_with = "download_only")]
    no_unpack: bool,
    /// Fetch every file of the post, PAR2 recovery volumes included, and stop. Nothing is
    /// verified, repaired or unpacked.
    #[arg(long)]
    download_only: bool,
    /// Unpack only after the download. By default a RAR set is unpacked while its last volumes
    /// are still arriving, and that is used only if nothing about the volumes is in doubt.
    #[arg(long)]
    no_direct_unpack: bool,
    /// Keep the PAR2 files and the archive volumes that were unpacked in the output.
    #[arg(long)]
    keep: bool,
    /// Limit the download speed, like `50MB/s`. Overrides `rate_limit` in the config file.
    #[arg(long)]
    rate: Option<String>,
    /// Print one JSON event per line on stdout instead of a progress bar.
    #[arg(long)]
    pub(crate) json: bool,
}

impl DownloadArgs {
    fn post_process(&self) -> PostProcess {
        if self.download_only {
            PostProcess::DownloadOnly
        } else if self.no_unpack {
            PostProcess::Repair
        } else {
            PostProcess::Unpack
        }
    }
}

/// Runs the command and returns the process's exit code.
pub fn run(args: DownloadArgs) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("fusenet: cannot start the async runtime: {error}");
            return ExitCode::from(exit::INTERNAL);
        }
    };
    ExitCode::from(runtime.block_on(download(args)))
}

/// Where output goes: JSON lines on stdout, or text on stderr and a summary on stdout.
struct Sink {
    json: bool,
}

impl Sink {
    fn line(&self, object: Object) {
        print_line(&object.finish());
    }

    fn warn(&self, text: &str) {
        if self.json {
            self.line(
                Object::new()
                    .str("event", "warning")
                    .str("kind", "cli")
                    .str("message", text),
            );
        } else {
            eprintln!("warning: {text}");
        }
    }

    /// Reports a failure and returns its exit code.
    fn fail(&self, failure: &Failure) -> u8 {
        if self.json {
            print_line(&failure.json());
        } else {
            eprintln!("{}", failure.text());
        }
        failure.code
    }
}

async fn download(args: DownloadArgs) -> u8 {
    let sink = Sink { json: args.json };
    let env = Env::from_process();
    let path = match &args.config {
        Some(path) => path.clone(),
        None => match env.default_config_path() {
            Ok(path) => path,
            Err(error) => {
                return sink.fail(&Failure::new(exit::USAGE, "config", format!("{error:#}")));
            }
        },
    };
    let lookup = |name: &str| std::env::var(name).ok();
    let loaded = match load(&path, &env, &lookup) {
        Ok(loaded) => loaded,
        Err(error) => {
            return sink.fail(&Failure::new(exit::USAGE, "config", format!("{error:#}")));
        }
    };
    for warning in &loaded.warnings {
        sink.warn(warning);
    }
    let mut config = loaded.config;
    if let Some(rate) = &args.rate {
        match parse_rate(rate) {
            Ok(rate) => config.rate_limit = Some(rate),
            Err(error) => {
                return sink.fail(&Failure::new(
                    exit::USAGE,
                    "usage",
                    format!("--rate: {error:#}"),
                ));
            }
        }
    }
    let nzb = match std::fs::read(&args.file) {
        Ok(nzb) => nzb,
        Err(error) => return sink.fail(&unreadable(&args.file, &error)),
    };
    let engine = match start(config, &path) {
        Ok(engine) => engine,
        Err(failure) => return sink.fail(&failure),
    };
    let post_process = args.post_process();
    let options = JobOptions {
        name: None,
        source_name: args
            .file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        password: args.password.clone(),
        post_process,
        keep_intermediates: args.keep,
        direct_unpack: !args.no_direct_unpack,
        ..JobOptions::new(&args.output)
    };
    let handle = match engine.submit(nzb, options).await {
        Ok(handle) => handle,
        Err(error) => return sink.fail(&Failure::submit(&error)),
    };
    if sink.json {
        sink.line(
            Object::new()
                .str("event", "job")
                .str("id", &handle.id().to_string())
                .str("name", handle.name()),
        );
    }
    follow(handle, &engine, &sink, post_process).await
}

/// Shows the job until it ends and returns the exit code.
async fn follow(handle: JobHandle, engine: &Engine, sink: &Sink, post_process: PostProcess) -> u8 {
    let mut events = handle.events();
    let progress = handle.progress();
    let bar = (!sink.json && std::io::stderr().is_terminal()).then(new_bar);
    let wait = handle.wait();
    tokio::pin!(wait);
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let mut interrupted = false;
    let mut events_open = true;
    let mut shutdown = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let started = Instant::now();
    let result = loop {
        tokio::select! {
            biased;
            event = events.recv(), if events_open => match event {
                Some(event) => show_event(&event, sink, bar.as_ref()),
                None => events_open = false,
            },
            result = &mut wait => break result,
            _ = &mut ctrl_c => {
                if interrupted {
                    eprintln!("fusenet: interrupted again; leaving at once");
                    std::process::exit(i32::from(exit::INTERRUPTED));
                }
                interrupted = true;
                ctrl_c = Box::pin(tokio::signal::ctrl_c());
                let engine = engine.clone();
                shutdown = Some(tokio::spawn(engine.shutdown()));
            }
            _ = tick.tick() => {
                let snapshot = progress.borrow().clone();
                match &bar {
                    Some(bar) => update_bar(bar, &snapshot),
                    None if sink.json => sink.line(progress_line(&snapshot)),
                    None => {}
                }
            }
        }
    };
    while let Some(event) = events.recv().await {
        show_event(&event, sink, bar.as_ref());
    }
    if let Some(bar) = &bar {
        bar.finish_and_clear();
    }
    if let Some(shutdown) = shutdown {
        let _ = shutdown.await;
    }
    finish(result, sink, post_process, started.elapsed())
}

fn finish(
    result: Result<JobReport, JobError>,
    sink: &Sink,
    post_process: PostProcess,
    elapsed: Duration,
) -> u8 {
    match result {
        Ok(report) => {
            let code = exit::for_report(&report, post_process);
            let message = (code != exit::OK)
                .then(|| unrepaired(report.missing_segments(), &report.output_dir));
            if sink.json {
                sink.line(completed_line(&report, code, message.as_deref(), elapsed));
            } else {
                print_summary(&report, elapsed);
                if let Some(message) = &message {
                    eprintln!("fusenet: {message}");
                }
            }
            code
        }
        Err(error) => sink.fail(&Failure::job(&error)),
    }
}

/// The NZB file cannot be read.
pub fn unreadable(path: &Path, error: &std::io::Error) -> Failure {
    Failure::new(
        exit::USAGE,
        "usage",
        format!("cannot read {}: {error}", path.display()),
    )
}

/// What a `--download-only` job that lacks segments tells the user.
pub fn unrepaired(missing: u32, output: &Path) -> String {
    format!(
        "{} {} missing, so the files in {} are damaged; --download-only does not repair",
        plural(missing as usize, "segment"),
        agree(missing as usize, "is", "are"),
        output.display()
    )
}

fn print_summary(report: &JobReport, elapsed: Duration) {
    let bytes: u64 = report.files.iter().map(|file| file.size).sum();
    if report.finished_earlier {
        print_line(&format!(
            "An earlier run had already put {} ({}) in {}; nothing was fetched",
            plural(report.files.len(), "file"),
            human_size(bytes),
            report.output_dir.display()
        ));
        return;
    }
    let seconds = elapsed.as_secs_f64().max(0.001);
    print_line(&format!(
        "{} {} ({}) in {seconds:.1} s ({}/s) to {}",
        if report.extracted_files > 0 {
            "Finished"
        } else {
            "Downloaded"
        },
        plural(report.files.len(), "file"),
        human_size(bytes),
        human_size((bytes as f64 / seconds) as u64),
        report.output_dir.display()
    ));
    if report.damaged_files > 0 {
        let repaired = report.repair.map_or_else(String::new, |repair| {
            format!(
                "; repair rebuilt {} in {:.1} s",
                plural(repair.slices_rebuilt as usize, "slice"),
                report.timings.repair.as_secs_f64()
            )
        });
        print_line(&format!(
            "{} of the post did not verify{repaired}",
            plural(report.damaged_files as usize, "file")
        ));
    }
    if report.extracted_files > 0 {
        let files = plural(report.extracted_files as usize, "file");
        let bytes = human_size(report.extracted_bytes);
        let seconds = report.timings.extract.as_secs_f64();
        print_line(&if report.direct_unpack {
            format!("Unpacked {files} ({bytes}), {seconds:.1} s of it after the download")
        } else {
            format!("Unpacked {files} ({bytes}) in {seconds:.1} s")
        });
    }
    for archive in &report.left_packed {
        print_line(&format!(
            "Left {} packed: fusenet does not unpack {} archives",
            archive.name, archive.format
        ));
    }
    if !report.skipped.is_empty() {
        let (mut blocks, mut uncounted) = (0u64, 0usize);
        for file in &report.skipped {
            match file.recovery_blocks {
                Some(count) => blocks = blocks.saturating_add(u64::from(count)),
                None => uncounted += 1,
            }
        }
        let counted = plural(usize::try_from(blocks).unwrap_or(usize::MAX), "block");
        print_line(&format!(
            "Left {} ({}) on the server; nothing needed {}",
            plural(report.skipped.len(), "PAR2 recovery volume"),
            match (blocks, uncounted) {
                (_, 0) => counted,
                (0, _) => uncounted_volumes(uncounted),
                _ => format!("{counted}, plus {}", uncounted_volumes(uncounted)),
            },
            if report.skipped.len() == 1 {
                "it"
            } else {
                "them"
            }
        ));
    }
}

fn completed_line(
    report: &JobReport,
    code: u8,
    message: Option<&str>,
    elapsed: Duration,
) -> Object {
    let files = array(report.files.iter().map(|file| {
        Object::new()
            .str(
                "name",
                &file
                    .path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            )
            .str("path", &file.path.to_string_lossy())
            .uint("bytes", file.size)
            .finish()
    }));
    let missing = array(report.missing.iter().map(|missing| {
        Object::new()
            .uint("file", u64::from(missing.file.get()))
            .uint("segment", u64::from(missing.segment.get()))
            .str("reason", &reason_text(missing.reason))
            .finish()
    }));
    let skipped = array(report.skipped.iter().map(|file| {
        Object::new()
            .uint("file", u64::from(file.file.get()))
            .str("name", file.name_guess.as_deref().unwrap_or(""))
            .raw(
                "recovery_blocks",
                &file
                    .recovery_blocks
                    .map_or_else(|| "null".to_owned(), |blocks| blocks.to_string()),
            )
            .finish()
    }));
    let servers = array(report.servers.iter().map(|server| {
        Object::new()
            .uint("server", u64::from(server.server.get()))
            .uint("articles_fetched", u64::from(server.articles_fetched))
            .uint("articles_missing", u64::from(server.articles_missing))
            .uint("bytes_fetched", server.bytes_fetched)
            .uint("retries", u64::from(server.retries))
            .str(
                "unavailable",
                &server
                    .unavailable
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string),
            )
            .finish()
    }));
    let left_packed = array(report.left_packed.iter().map(|archive| {
        Object::new()
            .str("name", &archive.name)
            .str("format", &archive.format.to_string())
            .finish()
    }));
    let removed = array(
        report
            .removed
            .iter()
            .map(|name| Object::new().str("name", name).finish()),
    );
    let repair = report.repair.map_or_else(
        || "null".to_owned(),
        |repair| {
            Object::new()
                .uint("slices_rebuilt", u64::from(repair.slices_rebuilt))
                .uint("bytes_written", repair.bytes_written)
                .uint("files_touched", u64::from(repair.files_touched))
                .finish()
        },
    );
    let timings = Object::new()
        .float("download", report.timings.download.as_secs_f64())
        .float("verify", report.timings.verify.as_secs_f64())
        .float("repair", report.timings.repair.as_secs_f64())
        .float("extract", report.timings.extract.as_secs_f64())
        .finish();
    let mut line = Object::new()
        .str("event", "completed")
        .str("id", &report.id.to_string())
        .str("name", &report.name)
        .str("output_dir", &report.output_dir.to_string_lossy())
        .raw("files", &files)
        .raw("missing", &missing)
        .uint("unlisted_segments", u64::from(report.unlisted_segments))
        .uint(
            "uncovered_missing_segments",
            report
                .uncovered_missing
                .map_or(0, |uncovered| u64::from(uncovered.segments)),
        )
        .uint("resumed_segments", u64::from(report.resumed_segments))
        .bool("finished_earlier", report.finished_earlier)
        .raw("skipped", &skipped)
        .uint("damaged_files", u64::from(report.damaged_files))
        .raw("repair", &repair)
        .bool("direct_unpack", report.direct_unpack)
        .uint("extracted_files", u64::from(report.extracted_files))
        .uint("extracted_bytes", report.extracted_bytes)
        .raw("left_packed", &left_packed)
        .raw("removed", &removed)
        .raw("timings", &timings)
        .raw("servers", &servers)
        .uint("buffers_allocated", u64::from(report.buffers.allocated))
        .float("seconds", elapsed.as_secs_f64())
        .uint("exit_code", u64::from(code));
    if let Some(message) = message {
        line = line.str("message", message);
    }
    line
}

fn progress_line(progress: &Progress) -> Object {
    let line = Object::new()
        .str("event", "progress")
        .str("state", progress.state.name())
        .uint("bytes_done", progress.bytes_done)
        .uint("bytes_total", progress.bytes_total)
        .uint("bytes_per_sec", progress.bytes_per_sec)
        .uint("segments_done", u64::from(progress.segments_done))
        .uint("segments_missing", u64::from(progress.segments_missing))
        .uint("segments_total", u64::from(progress.segments_total))
        .uint("connections", u64::from(progress.connections_active));
    match progress.stage_fraction {
        Some(fraction) => line.float("stage_fraction", f64::from(fraction)),
        None => line,
    }
}

fn show_event(event: &JobEvent, sink: &Sink, bar: Option<&ProgressBar>) {
    if sink.json {
        sink.line(event_line(event));
        return;
    }
    let text = match event {
        JobEvent::Warning(warning) => Some(format!("warning: {}", warning_text(warning))),
        JobEvent::ServerUnavailable { server, reason } => {
            Some(format!("server {server} is unavailable: {reason}"))
        }
        JobEvent::Resumed { segments, bytes } => Some(format!(
            "resuming: {} ({}) {} already downloaded",
            plural(*segments as usize, "segment"),
            human_size(*bytes),
            agree(*segments as usize, "is", "are")
        )),
        JobEvent::RepairPlanned {
            blocks_needed,
            blocks_available,
        } => Some(format!(
            "repair needs {}; the post offers {blocks_available}",
            plural(*blocks_needed as usize, "recovery block")
        )),
        JobEvent::FileRenamed { from, to, .. } => Some(format!("renamed {from} to {to}")),
        JobEvent::DirectUnpackStarted { archive } => {
            Some(format!("unpacking {archive} while it downloads"))
        }
        JobEvent::DirectUnpackDiscarded { archive, reason } => Some(format!(
            "what was unpacked of {archive} while downloading is not used ({}); unpacking it after the download",
            discard_text(*reason)
        )),
        JobEvent::StateChanged { from, to } if bar.is_none() => stage_line(*from, *to),
        _ => None,
    };
    if let Some(text) = text {
        match bar {
            Some(bar) => bar.println(text),
            None => eprintln!("{text}"),
        }
    }
}

fn event_line(event: &JobEvent) -> Object {
    match event {
        JobEvent::StateChanged { from, to } => Object::new()
            .str("event", "state")
            .str("from", from.name())
            .str("to", to.name()),
        JobEvent::Resumed { segments, bytes } => Object::new()
            .str("event", "resumed")
            .uint("segments", u64::from(*segments))
            .uint("bytes", *bytes),
        JobEvent::ServerUnavailable { server, reason } => Object::new()
            .str("event", "server_unavailable")
            .uint("server", u64::from(server.get()))
            .str("reason", &reason.to_string()),
        JobEvent::SegmentMissing {
            file,
            segment,
            reason,
        } => Object::new()
            .str("event", "segment_missing")
            .uint("file", u64::from(file.get()))
            .uint("segment", u64::from(segment.get()))
            .str("reason", &reason_text(*reason)),
        JobEvent::FileRenamed { file, from, to } => Object::new()
            .str("event", "file_renamed")
            .uint("file", u64::from(file.get()))
            .str("from", from)
            .str("to", to),
        JobEvent::DirectUnpackStarted { archive } => Object::new()
            .str("event", "direct_unpack_started")
            .str("archive", archive),
        JobEvent::DirectUnpackDiscarded { archive, reason } => Object::new()
            .str("event", "direct_unpack_discarded")
            .str("archive", archive)
            .str("reason", discard_kind(*reason)),
        JobEvent::RepairPlanned {
            blocks_needed,
            blocks_available,
        } => Object::new()
            .str("event", "repair_planned")
            .uint("blocks_needed", u64::from(*blocks_needed))
            .uint("blocks_available", u64::from(*blocks_available)),
        JobEvent::Warning(warning) => Object::new()
            .str("event", "warning")
            .str("kind", warning_kind(warning))
            .str("message", &warning_text(warning)),
        _ => Object::new().str("event", "unknown"),
    }
}

fn discard_kind(reason: DirectUnpackDiscard) -> &'static str {
    match reason {
        DirectUnpackDiscard::DamagedVolume => "damaged_volume",
        DirectUnpackDiscard::Failed => "failed",
        DirectUnpackDiscard::DifferentSet => "different_set",
        DirectUnpackDiscard::NoRoom => "no_room",
        DirectUnpackDiscard::EarlierSet => "earlier_set",
        DirectUnpackDiscard::Password => "password",
        _ => "unknown",
    }
}

fn discard_text(reason: DirectUnpackDiscard) -> &'static str {
    match reason {
        DirectUnpackDiscard::DamagedVolume => "a volume is damaged",
        DirectUnpackDiscard::Failed => "it could not be unpacked as the volumes came",
        DirectUnpackDiscard::DifferentSet => "the post is not the set that was unpacked",
        DirectUnpackDiscard::NoRoom => "the disk is too full for it beside the download",
        DirectUnpackDiscard::EarlierSet => "a set before it is unpacked after the download",
        DirectUnpackDiscard::Password => "another set needs another password",
        _ => "unknown reason",
    }
}

fn reason_text(reason: MissingReason) -> String {
    match reason {
        MissingReason::ArticleNotFound => "article_not_found".to_owned(),
        MissingReason::Outlier => "outlier".to_owned(),
        MissingReason::ServerFailed => "server_failed".to_owned(),
        MissingReason::Corrupt(corrupt) => format!("corrupt_{corrupt:?}").to_lowercase(),
        _ => "unknown".to_owned(),
    }
}

pub fn warning_kind(warning: &JobWarning) -> &'static str {
    match warning {
        JobWarning::NzbRepaired { .. } => "nzb_repaired",
        JobWarning::UnsafeFileName { .. } => "unsafe_file_name",
        JobWarning::DisputedFileLayout { .. } => "disputed_file_layout",
        JobWarning::InconsistentFileLayout { .. } => "inconsistent_file_layout",
        JobWarning::ArticleLargerThanListed { .. } => "article_larger_than_listed",
        JobWarning::ConnectionLost { .. } => "connection_lost",
        JobWarning::ServerPenalised { .. } => "server_penalised",
        JobWarning::ConnectionLimit { .. } => "connection_limit",
        JobWarning::JournalFailed { .. } => "journal_failed",
        JobWarning::NoUsableRecoveryData => "no_usable_recovery_data",
        JobWarning::UncoveredSegmentsMissing { .. } => "uncovered_segments_missing",
        JobWarning::ArchiveLeftPacked { .. } => "archive_left_packed",
        JobWarning::EventsDropped { .. } => "events_dropped",
        _ => "unknown",
    }
}

pub fn warning_text(warning: &JobWarning) -> String {
    match warning {
        JobWarning::NzbRepaired { warnings } => format!(
            "the NZB was sloppy; {} {} dropped or given an estimated size, `fusenet inspect` shows which",
            plural(*warnings, "item"),
            agree(*warnings, "was", "were")
        ),
        JobWarning::UnsafeFileName { file } => {
            format!("file {file} has a name that is not safe to use, so it got a generated one")
        }
        JobWarning::DisputedFileLayout {
            file,
            rejected_segments,
        } => format!(
            "the articles of file {file} disagree about its name or size; {} {} outvoted and rejected",
            plural(*rejected_segments as usize, "segment"),
            agree(*rejected_segments as usize, "was", "were")
        ),
        JobWarning::InconsistentFileLayout {
            file,
            overlapping,
            uncovered,
        } => {
            let what = match (overlapping, uncovered) {
                (true, true) => "wrote some of the same bytes and left others unwritten",
                (true, false) => "wrote some of the same bytes",
                _ => "left bytes unwritten that no missing segment explains",
            };
            format!("the articles of file {file} {what}, so the file is damaged")
        }
        JobWarning::ArticleLargerThanListed { file, segment } => format!(
            "article {segment} of file {file} is larger than the NZB lists, so it was fetched again"
        ),
        JobWarning::ConnectionLost { server, failure } => {
            format!("a connection to server {server} failed and will be retried: {failure}")
        }
        JobWarning::ServerPenalised { server, duration } => format!(
            "server {server} keeps failing, so it gets no connections for {} s",
            duration.as_secs()
        ),
        JobWarning::ConnectionLimit {
            server,
            connections,
        } => format!(
            "server {server} has no room for more, so {} {} used",
            plural(*connections as usize, "connection"),
            agree(*connections as usize, "is", "are")
        ),
        JobWarning::JournalFailed { reason } => format!(
            "the resume journal cannot be written ({reason}); the download goes on, but a rerun cannot resume from here"
        ),
        JobWarning::NoUsableRecoveryData => {
            "the PAR2 files hold no usable recovery set, so the files could not be verified"
                .to_owned()
        }
        JobWarning::UncoveredSegmentsMissing(uncovered) => uncovered_missing(uncovered),
        JobWarning::ArchiveLeftPacked { name, format } => format!(
            "{name} is a {format} archive; fusenet does not unpack that format, so it is in the output as it was posted"
        ),
        JobWarning::EventsDropped { count } => format!("{count} events were dropped"),
        _ => "an unknown warning".to_owned(),
    }
}

/// The warning for files that never arrived and whose names gave no clue.
fn uncovered_missing(uncovered: &UncoveredMissing) -> String {
    let files = uncovered.files as usize;
    let lost = format!(
        "{} ({}) never arrived and {} no clue; every file the PAR2 set describes is complete",
        plural(files, "file"),
        plural(uncovered.segments as usize, "segment"),
        agree(files, "its name gave", "their names gave"),
    );
    if uncovered.likely_index {
        format!(
            "{lost}, no PAR2 index arrived, and the lost file is no larger than the PAR2 files that did, so it was likely the PAR2 index"
        )
    } else {
        format!(
            "{lost}, so {} likely {}, or payload the set does not cover",
            agree(files, "it was", "they were"),
            agree(files, "a PAR2 file", "PAR2 files"),
        )
    }
}

fn stage_line(from: JobState, to: JobState) -> Option<String> {
    let verb = match to {
        JobState::Verifying if from == JobState::Downloading => "downloaded; verifying",
        JobState::Verifying => "verifying",
        JobState::Repairing => "repairing",
        JobState::Extracting => "unpacking",
        JobState::Downloading if from == JobState::Verifying => "fetching PAR2 recovery volumes",
        _ => return None,
    };
    Some(verb.to_owned())
}

const DOWNLOAD_STYLE: &str = "{msg:<22} [{bar:30}] {bytes}/{total_bytes} {bytes_per_sec} eta {eta}";
const STAGE_STYLE: &str = "{msg:<22} [{bar:30}] {percent:>3}%";

fn new_bar() -> ProgressBar {
    let bar = ProgressBar::with_draw_target(None, ProgressDrawTarget::stderr());
    set_style(&bar, DOWNLOAD_STYLE);
    bar
}

fn set_style(bar: &ProgressBar, template: &str) {
    if let Ok(style) = ProgressStyle::with_template(template) {
        bar.set_style(style.progress_chars("=> "));
    }
}

/// Shows the byte count while downloading, and the fraction of the stage while the job
/// verifies, repairs or unpacks.
fn update_bar(bar: &ProgressBar, progress: &Progress) {
    match progress.stage_fraction {
        Some(fraction) => {
            set_style(bar, STAGE_STYLE);
            bar.set_length(1000);
            bar.set_position((f64::from(fraction) * 1000.0) as u64);
            bar.set_message(stage_name(progress.state));
        }
        None if is_stage(progress.state) => {
            set_style(bar, STAGE_STYLE);
            bar.set_length(1000);
            bar.set_position(0);
            bar.set_message(stage_name(progress.state));
        }
        None => {
            set_style(bar, DOWNLOAD_STYLE);
            bar.set_length(progress.bytes_total);
            bar.set_position(progress.bytes_done);
            bar.set_message(format!(
                "{} ({} conn)",
                progress.state, progress.connections_active
            ));
        }
    }
}

fn is_stage(state: JobState) -> bool {
    matches!(
        state,
        JobState::Verifying | JobState::Repairing | JobState::Extracting
    )
}

fn stage_name(state: JobState) -> String {
    match state {
        JobState::Verifying => "verifying".to_owned(),
        JobState::Repairing => "repairing".to_owned(),
        JobState::Extracting => "unpacking".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_reasons_are_stable_snake_case_words() {
        use fusenet::CorruptReason;
        assert_eq!(
            reason_text(MissingReason::ArticleNotFound),
            "article_not_found"
        );
        assert_eq!(reason_text(MissingReason::Outlier), "outlier");
        assert_eq!(
            reason_text(MissingReason::Corrupt(CorruptReason::CrcMismatch)),
            "corrupt_crcmismatch"
        );
    }
}
