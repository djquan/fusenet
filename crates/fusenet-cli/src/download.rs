//! `fusenet download`: submit an NZB to the engine and show what happens.
//!
//! With `--json` every event is one JSON object per line on stdout. The `event` field is one
//! of `job`, `state`, `warning`, `server_unavailable`, `segment_missing`, `file_renamed`,
//! `progress`, and finally exactly one of `completed` or `failed`. Anything meant for a person
//! goes to stderr.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Args;
use fusenet::{
    Engine, JobError, JobEvent, JobHandle, JobOptions, JobReport, JobWarning, MissingReason,
    PostProcess, Progress,
};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::config::{Env, load, parse_rate};
use crate::exit;
use crate::json::{Object, array};

#[derive(Debug, Args)]
pub struct DownloadArgs {
    /// The NZB file to download.
    file: PathBuf,
    /// The directory the job's own directory is made in. The current directory by default.
    #[arg(short, long, default_value = ".")]
    output: PathBuf,
    /// The password of the post's archives. Unpacking does not exist yet, so nothing uses it.
    #[arg(long)]
    password: Option<String>,
    /// The config file. `~/.config/fusenet/config.toml` by default.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Do not unpack. Unpacking does not exist yet, so this is what every download does; it
    /// still fetches only what verification would need, as an unpacking job does.
    #[arg(long, conflicts_with = "download_only")]
    no_unpack: bool,
    /// Fetch every file of the post, PAR2 recovery volumes included, and stop.
    #[arg(long)]
    download_only: bool,
    /// Keep the PAR2 and archive files in the output. Nothing deletes them yet.
    #[arg(long)]
    keep: bool,
    /// Limit the download speed, like `50MB/s`. Overrides `rate_limit` in the config file.
    #[arg(long)]
    rate: Option<String>,
    /// Print one JSON event per line on stdout instead of a progress bar.
    #[arg(long)]
    json: bool,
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

/// Writes a line to stdout. A closed pipe ends the process with the IO exit code: a download
/// nobody can watch is not worth finishing, and `println!` would panic instead.
fn print_line(text: &str) {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    if let Err(error) = writeln!(stdout, "{text}").and_then(|()| stdout.flush()) {
        eprintln!("fusenet: cannot write to stdout: {error}");
        std::process::exit(i32::from(exit::IO));
    }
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
    fn fail(&self, code: u8, kind: &str, message: &str) -> u8 {
        if self.json {
            self.line(
                Object::new()
                    .str("event", "failed")
                    .str("error", kind)
                    .str("message", message)
                    .uint("exit_code", u64::from(code)),
            );
        } else {
            eprintln!("fusenet: {message}");
        }
        code
    }
}

async fn download(args: DownloadArgs) -> u8 {
    let sink = Sink { json: args.json };
    let env = Env::from_process();
    let path = match &args.config {
        Some(path) => path.clone(),
        None => match env.default_config_path() {
            Ok(path) => path,
            Err(error) => return sink.fail(exit::USAGE, "config", &format!("{error:#}")),
        },
    };
    let lookup = |name: &str| std::env::var(name).ok();
    let loaded = match load(&path, &env, &lookup) {
        Ok(loaded) => loaded,
        Err(error) => return sink.fail(exit::USAGE, "config", &format!("{error:#}")),
    };
    for warning in &loaded.warnings {
        sink.warn(warning);
    }
    let mut config = loaded.config;
    if let Some(rate) = &args.rate {
        match parse_rate(rate) {
            Ok(rate) => config.rate_limit = Some(rate),
            Err(error) => return sink.fail(exit::USAGE, "usage", &format!("--rate: {error:#}")),
        }
    }
    let nzb = match std::fs::read(&args.file) {
        Ok(nzb) => nzb,
        Err(error) => {
            let message = format!("cannot read {}: {error}", args.file.display());
            return sink.fail(exit::USAGE, "usage", &message);
        }
    };
    let engine = match Engine::new(config) {
        Ok(engine) => engine,
        Err(error) => return sink.fail(exit::USAGE, "config", &error.to_string()),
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
        ..JobOptions::new(&args.output)
    };
    let handle = match engine.submit(nzb, options).await {
        Ok(handle) => handle,
        Err(error) => {
            let (code, kind) = exit::for_submit(&error);
            return sink.fail(code, kind, &error.to_string());
        }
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
            let code = exit::for_report(&report);
            let missing = report.missing_segments();
            let message = (code != exit::OK).then(|| {
                let repair = if post_process == PostProcess::DownloadOnly {
                    ""
                } else {
                    " and PAR2 repair is not available yet"
                };
                format!(
                    "{missing} segments are missing{repair}, so the files in {} are damaged",
                    report.output_dir.display()
                )
            });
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
        Err(error) => {
            let (code, kind) = exit::for_job(&error);
            sink.fail(code, kind, &error.to_string())
        }
    }
}

fn print_summary(report: &JobReport, elapsed: Duration) {
    let bytes: u64 = report.files.iter().map(|file| file.size).sum();
    let seconds = elapsed.as_secs_f64().max(0.001);
    print_line(&format!(
        "Downloaded {} {} ({}) in {seconds:.1} s ({}/s) to {}",
        report.files.len(),
        if report.files.len() == 1 {
            "file"
        } else {
            "files"
        },
        human_bytes(bytes),
        human_bytes((bytes as f64 / seconds) as u64),
        report.output_dir.display()
    ));
    if !report.skipped.is_empty() {
        let blocks: u32 = report.skipped.iter().map(|file| file.recovery_blocks).sum();
        print_line(&format!(
            "Skipped {} PAR2 recovery volumes ({blocks} blocks); nothing needed them yet",
            report.skipped.len()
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
            .uint("recovery_blocks", u64::from(file.recovery_blocks))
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
    let mut line = Object::new()
        .str("event", "completed")
        .str("id", &report.id.to_string())
        .str("name", &report.name)
        .str("output_dir", &report.output_dir.to_string_lossy())
        .raw("files", &files)
        .raw("missing", &missing)
        .uint("unlisted_segments", u64::from(report.unlisted_segments))
        .uint("resumed_segments", u64::from(report.resumed_segments))
        .raw("skipped", &skipped)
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
    Object::new()
        .str("event", "progress")
        .str("state", progress.state.name())
        .uint("bytes_done", progress.bytes_done)
        .uint("bytes_total", progress.bytes_total)
        .uint("bytes_per_sec", progress.bytes_per_sec)
        .uint("segments_done", u64::from(progress.segments_done))
        .uint("segments_missing", u64::from(progress.segments_missing))
        .uint("segments_total", u64::from(progress.segments_total))
        .uint("connections", u64::from(progress.connections_active))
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
            "resuming: {segments} segments ({}) are already downloaded",
            human_bytes(*bytes)
        )),
        JobEvent::RepairPlanned {
            blocks_needed,
            blocks_available,
        } => Some(format!(
            "repair needs {blocks_needed} recovery blocks; the post offers {blocks_available}"
        )),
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

fn reason_text(reason: MissingReason) -> String {
    match reason {
        MissingReason::ArticleNotFound => "article_not_found".to_owned(),
        MissingReason::Outlier => "outlier".to_owned(),
        MissingReason::ServerFailed => "server_failed".to_owned(),
        MissingReason::Corrupt(corrupt) => format!("corrupt_{corrupt:?}").to_lowercase(),
        _ => "unknown".to_owned(),
    }
}

fn warning_kind(warning: &JobWarning) -> &'static str {
    match warning {
        JobWarning::PostProcessingUnavailable { .. } => "post_processing_unavailable",
        JobWarning::NzbRepaired { .. } => "nzb_repaired",
        JobWarning::UnsafeFileName { .. } => "unsafe_file_name",
        JobWarning::DisputedFileLayout { .. } => "disputed_file_layout",
        JobWarning::InconsistentFileLayout { .. } => "inconsistent_file_layout",
        JobWarning::ArticleLargerThanListed { .. } => "article_larger_than_listed",
        JobWarning::ConnectionLost { .. } => "connection_lost",
        JobWarning::ServerPenalised { .. } => "server_penalised",
        JobWarning::ConnectionLimit { .. } => "connection_limit",
        JobWarning::NoUsableRecoveryData => "no_usable_recovery_data",
        JobWarning::EventsDropped { .. } => "events_dropped",
        _ => "unknown",
    }
}

fn warning_text(warning: &JobWarning) -> String {
    match warning {
        JobWarning::PostProcessingUnavailable { requested } => format!(
            "{requested:?} was asked for, but verifying, repairing and unpacking do not exist yet; only the download ran"
        ),
        JobWarning::NzbRepaired { warnings } => {
            format!("the NZB was sloppy; {warnings} items were dropped or repaired")
        }
        JobWarning::UnsafeFileName { file } => {
            format!("file {file} has a name that is not safe to use, so it got a generated one")
        }
        JobWarning::DisputedFileLayout {
            file,
            rejected_segments,
        } => format!(
            "the articles of file {file} disagree about its name or size; {rejected_segments} segments were outvoted and rejected"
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
        } => format!("server {server} has no room for more, so {connections} connections are used"),
        JobWarning::NoUsableRecoveryData => {
            "the PAR2 files hold no usable recovery set, so the files could not be verified"
                .to_owned()
        }
        JobWarning::EventsDropped { count } => format!("{count} events were dropped"),
        _ => "an unknown warning".to_owned(),
    }
}

fn new_bar() -> ProgressBar {
    let bar = ProgressBar::with_draw_target(None, ProgressDrawTarget::stderr());
    if let Ok(style) = ProgressStyle::with_template(
        "{msg:<22} [{bar:30}] {bytes}/{total_bytes} {bytes_per_sec} eta {eta}",
    ) {
        bar.set_style(style.progress_chars("=> "));
    }
    bar
}

fn update_bar(bar: &ProgressBar, progress: &Progress) {
    bar.set_length(progress.bytes_total);
    bar.set_position(progress.bytes_done);
    bar.set_message(format!(
        "{} ({} conn)",
        progress.state, progress.connections_active
    ));
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_printed_in_binary_units() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1_572_864), "1.5 MiB");
        assert_eq!(human_bytes(50 * 1024 * 1024 * 1024), "50.0 GiB");
    }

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
