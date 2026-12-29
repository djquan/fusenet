//! Every failure message the CLI prints, rendered as a person sees it, compared with
//! `tests/messages.txt`. A change to any message shows up as a diff of that file in review.
//!
//! Set `FUSENET_BLESS=1` to rewrite the file after a deliberate change.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::mem::discriminant;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use clap::Parser;
use fusenet::nzb::{InvalidSegment, ParseError, SegmentNumber, Warning};
use fusenet::{
    ArchiveFormat, Config, ConfigError, ExtractFailure, FileIndex, JobError, JobId, JobWarning,
    RarCorruption, RarUnsupported, RepairFailure, ServerFailure, ServerId, SubmitError,
    UncoveredMissing,
};
use fusenet_config::{Env, Settings, parse_rate};

use crate::config::{Loaded, load};
use crate::exit::{self, Failure};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/messages.txt");

struct List {
    text: String,
    scratch: PathBuf,
}

impl List {
    fn section(&mut self, title: &str) {
        let _ = write!(self.text, "\n# {title}\n");
    }

    fn failure(&mut self, case: &str, failure: &Failure) {
        let _ = write!(
            self.text,
            "\n## {case}\nexit {} {}\n{}\n",
            failure.code,
            failure.kind,
            failure.text()
        );
    }

    fn line(&mut self, case: &str, text: &str) {
        let _ = write!(self.text, "\n## {case}\n{text}\n");
    }

    fn finish(self) -> String {
        let scratch = self.scratch.display().to_string();
        self.text
            .replace(&scratch, "$SCRATCH")
            .trim_start()
            .to_owned()
    }
}

/// A directory of its own for each rendering: the tests that render run in parallel.
fn scratch() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fusenet-cli-messages-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn env() -> Env {
    Env::fixed(Some("/home/me".into()), None, None)
}

fn homeless() -> Env {
    Env::fixed(None, None, None)
}

/// Loads `text` as a config file and starts an engine on it, the way both commands do.
fn configure(dir: &Path, name: &str, text: &str) -> Result<(), Failure> {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    load(Some(&path), &env())?.start().map(drop)
}

fn config_cases(list: &mut List) {
    list.section("config file");
    let dir = list.scratch.join("config");
    std::fs::create_dir_all(&dir).unwrap();
    let missing = load(Some(&dir.join("absent.toml")), &env()).err().unwrap();
    list.failure("the file does not exist", &missing);
    let unplaced = load(None, &homeless()).err().unwrap();
    list.failure("neither HOME nor XDG_CONFIG_HOME is set", &unplaced);
    let server = "[[server]]\nhost = \"news.example\"\n";
    let cases: &[(&str, String)] = &[
        ("not TOML", "server = [".to_owned()),
        ("an unknown key", format!("{server}conections = 4\n")),
        (
            "a server without a host",
            "[[server]]\nport = 563\n".to_owned(),
        ),
        (
            "both password and password_env",
            format!("{server}username = \"u\"\npassword = \"p\"\npassword_env = \"P\"\n"),
        ),
        (
            "password_env names an unset variable",
            format!("{server}username = \"u\"\npassword_env = \"FUSENET_UNSET\"\n"),
        ),
        (
            "password_file names a missing file",
            format!("{server}username = \"u\"\npassword_file = \"absent-secret\"\n"),
        ),
        (
            "both password and password_file",
            format!("{server}username = \"u\"\npassword = \"p\"\npassword_file = \"s\"\n"),
        ),
        (
            "a username without a password",
            format!("{server}username = \"u\"\n"),
        ),
        (
            "a password that is not a quoted string",
            format!("{server}username = \"u\"\npassword = 90817263\n"),
        ),
        (
            "a password without a username",
            format!("{server}password = \"p\"\n"),
        ),
        (
            "ca_file without TLS",
            format!("{server}tls = false\nca_file = \"ca.pem\"\n"),
        ),
        (
            "ca_file does not exist",
            format!("{server}ca_file = \"absent.pem\"\n"),
        ),
        (
            "ca_file is not PEM",
            format!("{server}ca_file = \"junk.pem\"\n"),
        ),
        (
            "rate_limit has no number",
            format!("rate_limit = \"fast\"\n{server}"),
        ),
        ("no server", "work_dir = \"/w\"\n".to_owned()),
        (
            "every server is disabled",
            format!("{server}enabled = false\n"),
        ),
        (
            "a [web] value that is wrong",
            format!("{server}\n[web]\nlisten = \"everywhere\"\n"),
        ),
        (
            "a TLS certificate with no key",
            format!("{server}\n[web]\ntls_cert_file = \"cert.pem\"\n"),
        ),
        (
            "a TLS key with no certificate",
            format!("{server}\n[web]\ntls_key_file = \"key.pem\"\n"),
        ),
        (
            "a [[indexer]] with an id out of range",
            format!(
                "{server}\n[[indexer]]\nid = 1000\nname = \"i\"\nurl = \"https://i.example\"\n"
            ),
        ),
        ("an empty host", "[[server]]\nhost = \" \"\n".to_owned()),
        ("no connections", format!("{server}connections = 0\n")),
        ("pipeline depth 0", format!("{server}pipeline_depth = 0\n")),
        (
            "pipeline depth 65",
            format!("{server}pipeline_depth = 65\n"),
        ),
        (
            "a control character in the login",
            format!("{server}username = \"u\"\npassword = \"p\\n\"\n"),
        ),
        (
            "the second server is wrong",
            format!("{server}{server}connections = 0\n"),
        ),
        (
            "a host that is no TLS name",
            "[[server]]\nhost = \"news example\"\n".to_owned(),
        ),
    ];
    std::fs::write(dir.join("junk.pem"), "not a certificate").unwrap();
    for (case, text) in cases {
        let name = case.replace(' ', "-");
        let failure = configure(&dir, &name, text)
            .err()
            .unwrap_or_else(|| Failure::new(exit::OK, "accepted", "the config was accepted"));
        list.failure(case, &failure);
    }
    let path = dir.join("homeless.toml");
    std::fs::write(&path, "work_dir = \"~/work\"\n").unwrap();
    let error = load(Some(&path), &homeless()).err().unwrap();
    list.failure("work_dir starts with ~ and HOME is not set", &error);
    std::fs::write(&path, "[[server]]\nhost = \"h\"\n").unwrap();
    let error = load(Some(&path), &homeless()).err().unwrap();
    list.failure("no work_dir and HOME is not set", &error);
    let many = (0..300).map(|_| server).collect::<String>();
    list.failure(
        "too many servers",
        &configure(&dir, "many", &many).err().unwrap(),
    );
    list.failure(
        "the post-processing threads cannot start",
        &start_failure(ConfigError::Threads {
            reason: "Resource temporarily unavailable (os error 35)".into(),
        }),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = dir.join("open.toml");
        std::fs::write(
            &open,
            "[[server]]\nhost = \"h\"\nusername = \"u\"\npassword = \"p\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
        let loaded = load(Some(&open), &env()).unwrap();
        list.line(
            "warning: a password others can read",
            &format!("warning: {}", loaded.warnings.join("\nwarning: ")),
        );
    }
}

/// The failure `start` reports for an error a config file cannot provoke on purpose.
fn start_failure(error: ConfigError) -> Failure {
    Loaded {
        output_policy: fusenet::OutputPolicy::default(),
        path: PathBuf::from("$SCRATCH/config.toml"),
        config: Config::new(Vec::new(), "work"),
        servers: Vec::new(),
        tables: 0,
        warnings: Vec::new(),
    }
    .start_error(&error)
}

fn usage_cases(list: &mut List) {
    list.section("usage");
    for args in [
        &["fusenet"][..],
        &["fusenet", "download"],
        &[
            "fusenet",
            "download",
            "a.nzb",
            "--no-unpack",
            "--download-only",
        ],
        &["fusenet", "download", "a.nzb", "--bogus"],
        &["fusenet", "frobnicate"],
        &["fusenet", "serve", "--listen", "127.0.0.1:0"],
        &["fusenet", "serve", "--listen", "everywhere"],
        &["fusenet", "serve", "--umask", "8"],
        &["fusenet", "serve", "--umask", "1000"],
        &["fusenet", "serve", "--umask", "u=rwx"],
    ] {
        let error = crate::Cli::try_parse_from(args).err().unwrap();
        list.line(
            &format!("{} (exit {})", args.join(" "), error.exit_code()),
            error.render().to_string().trim_end(),
        );
    }
    for rate in ["fast", "5 furlongs/s", "0", "1e400", "100Mbps"] {
        let error = parse_rate(rate).err().unwrap();
        list.failure(
            &format!("--rate {rate}"),
            &Failure::new(exit::USAGE, "usage", format!("--rate: {error:#}")),
        );
    }
    let absent = list.scratch.join("absent.nzb");
    let error = std::fs::read(&absent).err().unwrap();
    list.failure(
        "the NZB file does not exist",
        &crate::download::unreadable(&absent, &error),
    );
    let error = crate::inspect::run(&absent).err().unwrap();
    list.line(
        "inspect: the NZB file does not exist",
        &format!("fusenet: {error:#}"),
    );
    let gzip = list.scratch.join("post.nzb.gz");
    std::fs::write(&gzip, [0x1f, 0x8b, 8, 0]).unwrap();
    let error = crate::inspect::run(&gzip).err().unwrap();
    list.line("inspect: a gzip NZB", &format!("fusenet: {error:#}"));
}

fn submit_cases(list: &mut List) {
    list.section("submit");
    let path = PathBuf::from("/out/post");
    let work = PathBuf::from("/work/0123abcd");
    let parse = [
        ParseError::Gzip,
        ParseError::Xml {
            position: 120,
            message: "unexpected end of input".into(),
        },
        ParseError::NotNzb,
        ParseError::NoFiles,
    ];
    for error in parse {
        let case = format!("invalid NZB: {error:?}");
        list.failure(&case, &Failure::submit(&SubmitError::InvalidNzb(error)));
    }
    let cases = [
        ("NothingToDownload", SubmitError::NothingToDownload),
        (
            "OutputExists",
            SubmitError::OutputExists { path: path.clone() },
        ),
        (
            "WorkDirMismatch",
            SubmitError::WorkDirMismatch {
                path: work.clone(),
                reason: "it holds another NZB".into(),
            },
        ),
        (
            "WorkDirInUse",
            SubmitError::WorkDirInUse { path: work.clone() },
        ),
        (
            "DiskFull, work disk",
            SubmitError::DiskFull {
                path: work,
                needed: 48_318_382_080,
                promised: 0,
                available: 12_884_901_888,
            },
        ),
        (
            "DiskFull, output disk",
            SubmitError::DiskFull {
                path: path.clone(),
                needed: 1536,
                promised: 0,
                available: 0,
            },
        ),
        (
            "AlreadyRunning",
            SubmitError::AlreadyRunning {
                job: JobId::from_nzb_bytes(b"<nzb/>"),
            },
        ),
        ("EngineShutDown", SubmitError::EngineShutDown),
        (
            "Io: permission denied",
            SubmitError::Io {
                path: path.clone(),
                source: io::Error::from_raw_os_error(13),
            },
        ),
        (
            "Io: a file is in the way",
            SubmitError::Io {
                path,
                source: io::Error::from_raw_os_error(20),
            },
        ),
    ];
    for (case, error) in cases {
        list.failure(case, &Failure::submit(&error));
    }
}

fn job_cases(list: &mut List) {
    list.section("job");
    let work = PathBuf::from("/work/0123abcd");
    let servers = [
        ServerFailure::AuthFailed("481 Authentication failed".into()),
        ServerFailure::ConnectionLimit("502 too many connections".into()),
        ServerFailure::Unreachable("connection refused".into()),
        ServerFailure::Protocol("invalid peer certificate: UnknownIssuer".into()),
    ];
    let cases = [
        (
            "Incomplete",
            JobError::Incomplete {
                missing_segments: 3,
                total_segments: 120,
                work_dir: work.clone(),
            },
        ),
        (
            "AllServersFailed, one server",
            JobError::AllServersFailed {
                failures: vec![(ServerId::new(0), servers[0].clone())],
            },
        ),
        (
            "AllServersFailed, two servers",
            JobError::AllServersFailed {
                failures: vec![
                    (ServerId::new(0), servers[2].clone()),
                    (ServerId::new(1), servers[1].clone()),
                ],
            },
        ),
        (
            "ServersFailed, one server",
            JobError::ServersFailed {
                lost_segments: 200,
                failures: vec![(ServerId::new(0), servers[2].clone())],
                verdict: Box::new(JobError::Incomplete {
                    missing_segments: 200,
                    total_segments: 200,
                    work_dir: work.clone(),
                }),
            },
        ),
        (
            "ServersFailed, one segment, no server failure on record",
            JobError::ServersFailed {
                lost_segments: 1,
                failures: Vec::new(),
                verdict: Box::new(JobError::Unrepairable {
                    needed: 19,
                    available: 15,
                }),
            },
        ),
        (
            "DiskFull",
            JobError::DiskFull {
                path: work.join("partial/file-0"),
                needed: None,
            },
        ),
        (
            "Io",
            JobError::Io {
                path: PathBuf::from("/out/post"),
                source: io::Error::from_raw_os_error(13),
            },
        ),
        (
            "Damaged",
            JobError::Damaged {
                files: 2,
                blocks_needed: 4,
                blocks_available: 15,
            },
        ),
        (
            "Unrepairable",
            JobError::Unrepairable {
                needed: 19,
                available: 15,
            },
        ),
        ("PasswordRequired", JobError::PasswordRequired),
        ("WrongPassword", JobError::WrongPassword),
        ("Cancelled", JobError::Cancelled),
        (
            "Interrupted",
            JobError::Interrupted {
                work_dir: work.clone(),
            },
        ),
        (
            "Internal",
            JobError::Internal("a segment was written twice".into()),
        ),
    ];
    for (case, error) in cases {
        list.failure(case, &Failure::job(&error));
    }
    for failure in &servers[1..] {
        let error = JobError::AllServersFailed {
            failures: vec![(ServerId::new(0), failure.clone())],
        };
        list.failure(
            &format!("AllServersFailed: {failure:?}"),
            &Failure::job(&error),
        );
    }
    let repairs = [
        RepairFailure::Singular {
            needed: 4,
            determined: 3,
        },
        RepairFailure::TooManyLost {
            lost: 40000,
            max: 32768,
        },
        RepairFailure::TooManySlices { slices: 40000 },
        RepairFailure::BadRecoveryData {
            file: "post.part1.rar".into(),
        },
        RepairFailure::StillDamaged { files: 1 },
        RepairFailure::MultipleRecoverySets { sets: 2 },
        RepairFailure::InconsistentRecoveryData,
    ];
    for reason in repairs {
        let case = format!("RepairFailed: {reason:?}");
        list.failure(&case, &Failure::job(&JobError::RepairFailed { reason }));
    }
    for reason in every_rar_unsupported() {
        let case = format!("UnsupportedArchive: Rar({reason:?})");
        list.failure(
            &case,
            &Failure::job(&JobError::UnsupportedArchive { reason }),
        );
    }
    list.failure(
        "UnwantedFile",
        &Failure::job(&JobError::UnwantedFile {
            file: "setup.exe".into(),
        }),
    );
    list.failure("EmptyOutput", &Failure::job(&JobError::EmptyOutput));
    let mut extracts = vec![
        ExtractFailure::DecoderUnavailable,
        ExtractFailure::DecoderFailed,
        ExtractFailure::ArchiveLimit,
        ExtractFailure::SpecialFile,
        ExtractFailure::MissingVolume { volume: 2 },
        ExtractFailure::Truncated,
        ExtractFailure::ChecksumMismatch {
            file: "movie.mkv".into(),
        },
        ExtractFailure::UnsafeName {
            name: "../../etc/passwd".into(),
        },
        ExtractFailure::PathConflict { path: "a/b".into() },
    ];
    extracts.extend(
        every_rar_corruption()
            .into_iter()
            .map(ExtractFailure::Corrupt),
    );
    for reason in extracts {
        let case = format!("ExtractFailed: {reason:?}");
        let error = JobError::ExtractFailed {
            archive: "post.part1.rar".into(),
            reason,
        };
        list.failure(&case, &Failure::job(&error));
    }
    list.line(
        "--download-only with missing segments (exit 4)",
        &format!(
            "fusenet: {}",
            crate::download::unrepaired(3, Path::new("/out/post"))
        ),
    );
}

/// Every NZB warning as `inspect` prints it.
fn nzb_warning_cases(list: &mut List) {
    list.section("NZB warnings");
    let number = SegmentNumber::new(7).unwrap();
    let mut warnings = vec![Warning::DuplicateSegment { file: 0, number }];
    warnings.extend(
        [
            InvalidSegment::Number,
            InvalidSegment::MessageId,
            InvalidSegment::NumberOutOfRange,
        ]
        .map(|reason| Warning::InvalidSegment { file: 0, reason }),
    );
    warnings.push(Warning::EstimatedBytes { file: 0, number });
    warnings.push(Warning::FileWithoutSegments { file: 0 });
    for warning in &warnings {
        match warning {
            Warning::InvalidSegment {
                reason:
                    InvalidSegment::Number
                    | InvalidSegment::MessageId
                    | InvalidSegment::NumberOutOfRange,
                ..
            }
            | Warning::DuplicateSegment { .. }
            | Warning::EstimatedBytes { .. }
            | Warning::FileWithoutSegments { .. } => {}
        }
        list.line(
            &format!("inspect: {warning:?}"),
            &crate::inspect::warning_line(warning),
        );
    }
}

/// Every job warning as `download` prints it, and the kind its `--json` event names.
fn job_warning_cases(list: &mut List) {
    list.section("job warnings");
    for warning in every_job_warning() {
        list.line(
            &format!("download: {warning:?}"),
            &format!(
                "warning: {}\njson kind: {}",
                crate::download::warning_text(&warning),
                crate::download::warning_kind(&warning)
            ),
        );
    }
}

/// Every variant, some in more than one shape. `JobWarning` is `#[non_exhaustive]`, so the
/// compiler cannot say when one is missing here: add each new variant by hand.
fn every_job_warning() -> Vec<JobWarning> {
    let file = FileIndex::new(2);
    let server = ServerId::new(1);
    let mut all = vec![
        JobWarning::NzbRepaired { warnings: 1 },
        JobWarning::NzbRepaired { warnings: 3 },
        JobWarning::UnsafeFileName { file },
        JobWarning::DisputedFileLayout {
            file,
            rejected_segments: 1,
        },
        JobWarning::DisputedFileLayout {
            file,
            rejected_segments: 4,
        },
    ];
    all.extend(
        [(true, true), (true, false), (false, true)].map(|(overlapping, uncovered)| {
            JobWarning::InconsistentFileLayout {
                file,
                overlapping,
                uncovered,
            }
        }),
    );
    all.extend([
        JobWarning::ConnectionLost {
            server,
            failure: ServerFailure::Unreachable("connection reset by peer".into()),
        },
        JobWarning::ServerPenalised {
            server,
            duration: Duration::from_secs(60),
        },
        JobWarning::ConnectionLimit {
            server,
            connections: 1,
        },
        JobWarning::ConnectionLimit {
            server,
            connections: 8,
        },
        JobWarning::JournalFailed {
            reason: "No space left on device (os error 28)".into(),
        },
        JobWarning::NoUsableRecoveryData,
    ]);
    all.extend([(1, 1, true), (1, 3, false), (2, 5, false)].map(
        |(files, segments, likely_index)| {
            JobWarning::UncoveredSegmentsMissing(UncoveredMissing {
                files,
                segments,
                likely_index,
            })
        },
    ));
    all.extend(
        [
            ("post.7z", ArchiveFormat::SevenZip),
            ("post.zip", ArchiveFormat::Zip),
        ]
        .map(|(name, format)| JobWarning::ArchiveLeftPacked {
            name: name.into(),
            format,
        }),
    );
    all.push(JobWarning::EventsDropped { count: 12 });
    all
}

fn check_cases(list: &mut List) {
    list.section("config check");
    let outcomes = [
        Ok(()),
        Err(ServerFailure::AuthFailed(
            "481 Authentication failed".into(),
        )),
        Err(ServerFailure::ConnectionLimit(
            "502 too many connections".into(),
        )),
        Err(ServerFailure::Unreachable("connection refused".into())),
        Err(ServerFailure::Unreachable("timed out after 10 s".into())),
        Err(ServerFailure::Protocol(
            "invalid peer certificate: UnknownIssuer".into(),
        )),
        Err(ServerFailure::Protocol(
            "unexpected greeting: 'HTTP/1.1 400'".into(),
        )),
    ];
    for outcome in outcomes {
        let status = crate::check::status(&outcome);
        let text = crate::check::server_line(ServerId::new(1), "news.example:563", &outcome, 12);
        list.line(&format!("status {status}"), &text);
    }
    list.line("summary", &crate::check::unusable(1, 2));
}

/// Every variant, so a new one fails to compile here until it is listed.
fn every_rar_unsupported() -> Vec<RarUnsupported> {
    let all = vec![
        RarUnsupported::CompressionVersion(2),
        RarUnsupported::DictionaryTooLarge,
        RarUnsupported::Rar4Encryption,
        RarUnsupported::Rar4Filter,
        RarUnsupported::LegacyMethod,
        RarUnsupported::Rar4Version(36),
        RarUnsupported::Symlink,
        RarUnsupported::Hardlink,
        RarUnsupported::FileCopy,
        RarUnsupported::UnknownRedirection(9),
        RarUnsupported::EncryptionVersion(1),
        RarUnsupported::KdfCount(30),
        RarUnsupported::KdfBudget,
        RarUnsupported::HashType(1),
        RarUnsupported::UnknownSize,
        RarUnsupported::Rar4VolumeNumberMissing,
        RarUnsupported::TooManyEntries,
    ];
    for reason in &all {
        match reason {
            RarUnsupported::CompressionVersion(_)
            | RarUnsupported::DictionaryTooLarge
            | RarUnsupported::Rar4Encryption
            | RarUnsupported::Rar4Filter
            | RarUnsupported::LegacyMethod
            | RarUnsupported::Rar4Version(_)
            | RarUnsupported::Symlink
            | RarUnsupported::Hardlink
            | RarUnsupported::FileCopy
            | RarUnsupported::UnknownRedirection(_)
            | RarUnsupported::EncryptionVersion(_)
            | RarUnsupported::KdfCount(_)
            | RarUnsupported::KdfBudget
            | RarUnsupported::HashType(_)
            | RarUnsupported::UnknownSize
            | RarUnsupported::Rar4VolumeNumberMissing
            | RarUnsupported::TooManyEntries => {}
        }
    }
    all
}

/// Every variant, so a new one fails to compile here until it is listed.
fn every_rar_corruption() -> Vec<RarCorruption> {
    use RarCorruption as C;
    let all = vec![
        C::HeaderCrc,
        C::VintOverflow,
        C::HeaderTooLarge,
        C::HeaderTooShort,
        C::FieldOutOfRange,
        C::NameTooLong,
        C::InvalidName,
        C::MissingMainHeader,
        C::UnexpectedBlock,
        C::DuplicateVolume,
        C::MixedFormats,
        C::BadSplit,
        C::SizeMismatch,
        C::BlockHeader,
        C::BlockTruncated,
        C::MissingTables,
        C::HuffmanTable,
        C::HuffmanCode,
        C::BackReference,
        C::BadFilter,
        C::OutputOverrun,
        C::OutputShort,
        C::Rar4HuffmanTable,
        C::Rar4PrefixCode,
        C::Rar4Distance,
        C::Rar4Filter,
        C::Rar4Ppmd,
        C::Rar4EarlyEnd,
        C::Rar4SolidState,
        C::EncryptedBlockSize,
        C::BadEncryptionRecord,
    ];
    for reason in &all {
        match reason {
            C::HeaderCrc
            | C::VintOverflow
            | C::HeaderTooLarge
            | C::HeaderTooShort
            | C::FieldOutOfRange
            | C::NameTooLong
            | C::InvalidName
            | C::MissingMainHeader
            | C::UnexpectedBlock
            | C::DuplicateVolume
            | C::MixedFormats
            | C::BadSplit
            | C::SizeMismatch
            | C::BlockHeader
            | C::BlockTruncated
            | C::MissingTables
            | C::HuffmanTable
            | C::HuffmanCode
            | C::BackReference
            | C::BadFilter
            | C::OutputOverrun
            | C::OutputShort
            | C::Rar4HuffmanTable
            | C::Rar4PrefixCode
            | C::Rar4Distance
            | C::Rar4Filter
            | C::Rar4Ppmd
            | C::Rar4EarlyEnd
            | C::Rar4SolidState
            | C::EncryptedBlockSize
            | C::BadEncryptionRecord => {}
        }
    }
    all
}

fn serve_cases(list: &mut List) {
    use fusenet_server::store::{LockError, StoreError};
    use fusenet_server::{ServeError, admin};

    list.section("fusenet serve");
    let cases: Vec<(&str, ServeError)> = vec![
        (
            "another fusenet holds the data directory",
            ServeError::Lock(LockError::Held {
                dir: "/config".into(),
                pid: Some(4242),
            }),
        ),
        (
            "another fusenet holds the data directory and has not written its pid yet",
            ServeError::Lock(LockError::Held {
                dir: "/config".into(),
                pid: None,
            }),
        ),
        (
            "the config file cannot be made",
            ServeError::CreateConfig {
                path: "/etc/fusenet/config.toml".into(),
                reason: "Permission denied (os error 13)".into(),
            },
        ),
        (
            "the config file is invalid",
            ServeError::Config(
                Settings::parse("[web]\nauth = \"external\"\nauth_header = \"Remote-User\"\n")
                    .err()
                    .unwrap(),
            ),
        ),
        (
            "the listen address is taken",
            ServeError::Listen {
                address: "0.0.0.0:7272".parse().unwrap(),
                source: io::Error::from(io::ErrorKind::AddrInUse),
            },
        ),
        (
            "the database is from a newer fusenet",
            ServeError::Store(StoreError::SchemaTooNew {
                found: 9,
                supported: 1,
            }),
        ),
    ];
    for (case, error) in &cases {
        list.failure(case, &crate::serve::failure(error));
    }

    import_cases(list);

    list.section("fusenet auth");
    let (reload_refused, reload_failed) = (
        fusenet_server::reload::Reloaded::Refused(401, "{\"error\":\"unauthorized\"}".into()),
        fusenet_server::reload::Reloaded::Refused(422, "{\"reloaded\":false}".into()),
    );
    let changed = |reloaded| admin::Changed {
        path: "/config/config.toml".into(),
        created: false,
        home: fusenet_config::SecretHome::Config,
        reloaded,
    };
    for (case, reloaded) in [
        ("the running server refuses the reload", Ok(reload_refused)),
        (
            "the running server cannot reload the new settings",
            Ok(reload_failed),
        ),
        (
            "the running server cannot be reached",
            Err("connection timed out".to_owned()),
        ),
        (
            "the running server recorded no address",
            Err(admin::NOT_RECORDED.to_owned()),
        ),
    ] {
        let failure = crate::auth::report(&changed(reloaded), "the new password")
            .err()
            .unwrap();
        list.failure(case, &failure);
    }
    for (case, error) in [
        (
            "the password is too short",
            admin::AdminError::Password("the password must have at least 8 characters".into()),
        ),
        (
            "the config file cannot be replaced",
            admin::AdminError::Write(fusenet_config::WriteError::MountPoint {
                path: "/config/config.toml".into(),
            }),
        ),
    ] {
        list.failure(case, &crate::auth::admin_failure(&error));
    }
}

#[path = "../tests/support/stored_zip.rs"]
mod stored_zip;

fn import_cases(list: &mut List) {
    use fusenet_import::{ImportError, read_prowlarr, read_sabnzbd};

    list.section("fusenet import");
    let dir = list.scratch.clone();
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let hostile = stored_zip::stored_zip(&[
        stored_zip::Entry::new("prowlarr.db", b"x"),
        stored_zip::Entry::new("../../outside.txt", b"x"),
    ]);
    let huge = stored_zip::stored_zip(&[
        stored_zip::Entry::new("prowlarr.db", b"x").claiming(3_000_000_000)
    ]);
    let no_database = stored_zip::stored_zip(&[stored_zip::Entry::new("config.xml", b"<Config/>")]);
    let errors: Vec<(&str, ImportError)> = vec![
        (
            "the ini cannot be read",
            read_sabnzbd(&dir.join("missing.ini")).unwrap_err(),
        ),
        (
            "the ini is not a SABnzbd config file",
            read_sabnzbd(&write("garbage.ini", b"[misc]\nthis is no setting\n")).unwrap_err(),
        ),
        (
            "the ini is not text",
            read_sabnzbd(&write("binary.ini", b"[misc]\nk = \xff\n")).unwrap_err(),
        ),
        (
            "the backup cannot be read",
            read_prowlarr(&dir.join("missing.zip")).unwrap_err(),
        ),
        (
            "the backup has a name that could be written outside a folder",
            read_prowlarr(&write("hostile.zip", &hostile)).unwrap_err(),
        ),
        (
            "the backup has a member that claims to be gigabytes",
            read_prowlarr(&write("huge.zip", &huge)).unwrap_err(),
        ),
        (
            "the backup has no database",
            read_prowlarr(&write("nodb.zip", &no_database)).unwrap_err(),
        ),
        (
            "the config file is invalid",
            Settings::parse("[web]\nlisten = \"everywhere\"\n")
                .err()
                .unwrap()
                .into(),
        ),
        (
            "the config file cannot be replaced",
            fusenet_config::WriteError::MountPoint {
                path: "/config/config.toml".into(),
            }
            .into(),
        ),
    ];
    for (case, error) in &errors {
        list.failure(case, &crate::import::failure(error));
    }
}

fn render() -> String {
    let mut list = List {
        text: String::new(),
        scratch: scratch(),
    };
    config_cases(&mut list);
    usage_cases(&mut list);
    submit_cases(&mut list);
    job_cases(&mut list);
    nzb_warning_cases(&mut list);
    job_warning_cases(&mut list);
    check_cases(&mut list);
    serve_cases(&mut list);
    list.section("backup verify");
    use fusenet_server::backup::VerifyError;
    for error in [
        VerifyError::Incomplete,
        VerifyError::Settings,
        VerifyError::Database,
        VerifyError::Newer,
        VerifyError::Queue,
        VerifyError::Checksum,
    ] {
        let failure = crate::backup::failure(error);
        list.failure(failure.kind, &failure);
    }
    list.failure("a panic", &Failure::panic());
    let _ = std::fs::remove_dir_all(&list.scratch);
    list.finish()
}

#[test]
fn every_message_a_user_can_see_matches_the_reviewed_list() {
    let rendered = render();
    if std::env::var_os("FUSENET_BLESS").is_some() {
        std::fs::write(GOLDEN, &rendered).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(GOLDEN)
        .unwrap_or_else(|_| panic!("{GOLDEN} is missing; run with FUSENET_BLESS=1"));
    if golden != rendered {
        let first = golden
            .lines()
            .zip(rendered.lines())
            .position(|(want, got)| want != got)
            .unwrap_or_else(|| golden.lines().count().min(rendered.lines().count()));
        panic!(
            "the messages differ from {GOLDEN} at line {}:\n  want: {:?}\n  got:  {:?}\nrerun with FUSENET_BLESS=1 if the change is deliberate",
            first + 1,
            golden.lines().nth(first),
            rendered.lines().nth(first)
        );
    }
}
#[test]
fn every_message_is_one_line_and_every_failure_names_its_cause() {
    for block in render().split("\n## ").skip(1) {
        let mut lines = block.lines();
        let case = lines.next().unwrap_or_default();
        let Some(header) = lines.next() else { continue };
        if !header.starts_with("exit ") {
            continue;
        }
        let message = lines.next().unwrap_or_default();
        assert!(message.starts_with("fusenet: "), "{case}: {message}");
        assert!(message.len() > "fusenet: ".len() + 10, "{case}: {message}");
        let hints: Vec<_> = lines
            .take_while(|line| !line.is_empty() && !line.starts_with("# "))
            .collect();
        assert!(hints.len() <= 1, "{case}: more than one hint: {hints:?}");
        for hint in hints {
            assert!(
                hint.starts_with("  ") && hint.len() > 12,
                "{case}: {hint:?}"
            );
        }
    }
}

/// The `--json` kind is what a script branches on, so each variant needs one of its own.
#[test]
fn every_job_warning_has_a_json_kind_of_its_own() {
    let mut kinds = HashMap::new();
    for warning in every_job_warning() {
        let kind = crate::download::warning_kind(&warning);
        assert_ne!(kind, "unknown", "{warning:?}");
        let first = *kinds.entry(discriminant(&warning)).or_insert(kind);
        assert_eq!(first, kind, "{warning:?} has two kinds");
    }
    let mut distinct: Vec<_> = kinds.values().collect();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        kinds.len(),
        "two variants share a kind: {kinds:?}"
    );
}
