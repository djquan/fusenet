//! Rows and columns for the tests of the job model and of the store: every stage a job can be in,
//! and the combinations of columns the plan rules out. The store's tests insert the same ones, so
//! the table's `CHECK`s and the parser are held to one list.

use std::path::PathBuf;

use fusenet::JobId;

use super::{JobColumns, JobRow};
use crate::domain::Storage;
use crate::domain::{
    CategoryName, Credential, FailKind, FetchUrl, Fetched, GrabOrigin, Hold, NzoId, Outcome, Phase,
    PostInput, PostStep, Pp, Priority, QueueState, ReleaseLink, Rename, Report, ScriptName,
    ScriptOutput, Source, StageEntry, Target, Timestamp,
};

pub(crate) fn nzo(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

pub(crate) fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(1_800_000_000 + secs)
}

pub(crate) fn target() -> Target {
    Target {
        output_dir: PathBuf::from("/data/complete/tv"),
        folder: "Some.Show.S01E01".into(),
    }
}

pub(crate) fn fetched() -> Fetched {
    Fetched {
        content: JobId::from_nzb_bytes(b"<nzb>some show</nzb>"),
        target: target(),
    }
}

pub(crate) fn report() -> Report {
    Report {
        download_secs: 120,
        postproc_secs: 9,
        bytes_fetched: 1_300_000,
        stage_log: vec![
            StageEntry {
                name: "Download".into(),
                actions: vec!["Downloaded in 2 minutes at 10.8 MB/s".into()],
            },
            StageEntry {
                name: "Servers".into(),
                actions: vec!["news.example.com=1.2 MB".into()],
            },
        ],
        script: None,
    }
}

pub(crate) fn post_input() -> PostInput {
    PostInput {
        files: vec![
            PathBuf::from("/data/complete/tv/Some.Show.S01E01/a.mkv"),
            PathBuf::from("/data/complete/tv/Some.Show.S01E01/b.nfo"),
        ],
        renames: vec![Rename {
            from: PathBuf::from("/data/complete/tv/Some.Show.S01E01/a1b2c3.mkv"),
            to: PathBuf::from("/data/complete/tv/Some.Show.S01E01/a.mkv"),
        }],
        earlier: None,
    }
}

pub(crate) fn job(n: u32, phase: Phase) -> JobRow {
    JobRow {
        nzo_id: nzo(n),
        name: "Some.Show.S01E01".into(),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        paused: false,
        position: i64::from(n),
        pp: Pp::UnpackDelete,
        script: None,
        passwords: vec!["hunter2".into(), "päss \"quoted\"".into()],
        source: Source::Upload {
            file_name: "Some.Show.S01E01.nzb".into(),
        },
        release: None,
        bytes_total: 1_234_567,
        bytes_done: 0,
        files_total: 3,
        strikes: 0,
        added: at(0),
        first_submit: None,
        archived: false,
        phase,
        label: None,
    }
}

pub(crate) fn queued(n: u32, state: QueueState) -> JobRow {
    job(
        n,
        Phase::Queued {
            nzb: fetched(),
            state,
        },
    )
}

pub(crate) fn waiting(n: u32) -> JobRow {
    queued(n, QueueState::Waiting)
}

pub(crate) fn active(n: u32) -> JobRow {
    JobRow {
        first_submit: Some(at(5)),
        bytes_done: 500_000,
        ..queued(n, QueueState::Active { post: None })
    }
}

pub(crate) fn moving(n: u32) -> JobRow {
    queued(
        n,
        QueueState::Active {
            post: Some(PostStep::Moving(post_input())),
        },
    )
}

/// A job in its `Running` step, with the script it runs.
pub(crate) fn running(n: u32) -> JobRow {
    JobRow {
        script: ScriptName::new("post.sh"),
        ..queued(
            n,
            QueueState::Active {
                post: Some(PostStep::Running {
                    input: post_input(),
                    started: at(1_700_000_100),
                }),
            },
        )
    }
}

/// What a script that ran left.
pub(crate) fn script_output() -> ScriptOutput {
    ScriptOutput {
        line: "Exit(1): no such show".into(),
        log: "looking up the show\nno such show".into(),
    }
}

pub(crate) fn held(n: u32, hold: Hold) -> JobRow {
    JobRow {
        strikes: 2,
        bytes_done: 700_000,
        ..queued(n, QueueState::Held(hold))
    }
}

pub(crate) fn servers_hold() -> Hold {
    Hold::Servers {
        since: at(30),
        next_probe: at(60),
    }
}

pub(crate) fn disk_hold() -> Hold {
    Hold::Disk {
        needed: 42_000_000_000,
        path: PathBuf::from("/data/incomplete"),
        since: at(30),
    }
}

pub(crate) fn busy_hold() -> Hold {
    Hold::Busy {
        since: at(30),
        next_try: at(60),
    }
}

pub(crate) fn grabbing(n: u32) -> JobRow {
    JobRow {
        source: Source::Url {
            url: "https://indexer.example/get?id=7&apikey=".into(),
        },
        bytes_total: 0,
        files_total: 0,
        ..job(
            n,
            Phase::Grabbing {
                url: FetchUrl::new(
                    "https://indexer.example/get?id=7&apikey=s3cret",
                    Credential::Nzb,
                ),
                attempts: 2,
                next_try: at(90),
            },
        )
    }
}

pub(crate) fn completed(n: u32) -> JobRow {
    job(
        n,
        Phase::Finished(Outcome::Completed {
            nzb: fetched(),
            storage: PathBuf::from("/data/complete/tv/Some.Show.S01E01"),
            finished: at(200),
            report: report(),
        }),
    )
}

pub(crate) fn failed(n: u32, kind: FailKind) -> JobRow {
    job(
        n,
        Phase::Finished(Outcome::Failed {
            nzb: Some(fetched()),
            fetch_url: None,
            kind,
            message: "15 articles are missing".into(),
            storage: Some(Storage::Work(PathBuf::from("/data/incomplete/abc"))),
            journal_untrusted: false,
            finished: at(300),
            report: Some(report()),
        }),
    )
}

pub(crate) fn failed_fetch(n: u32) -> JobRow {
    JobRow {
        source: Source::Url {
            url: "https://indexer.example/get?id=7&apikey=".into(),
        },
        bytes_total: 0,
        files_total: 0,
        ..job(
            n,
            Phase::Finished(Outcome::Failed {
                nzb: None,
                fetch_url: Some(FetchUrl::new(
                    "https://indexer.example/get?id=7&apikey=s3cret",
                    Credential::Full,
                )),
                kind: FailKind::FetchFailed,
                message: "gave up after 5 tries".into(),
                storage: None,
                journal_untrusted: false,
                finished: at(400),
                report: None,
            }),
        )
    }
}

/// A stage of a job's life, each as the plan lists it, with a name for a failure message.
pub(crate) fn legal() -> Vec<(&'static str, JobRow)> {
    let mut untrusted = failed(14, FailKind::Incomplete);
    if let Phase::Finished(Outcome::Failed {
        journal_untrusted, ..
    }) = &mut untrusted.phase
    {
        *journal_untrusted = true;
    }
    vec![
        ("a grabbing job", grabbing(1)),
        ("a waiting job", waiting(2)),
        (
            "a paused waiting job",
            JobRow {
                paused: true,
                ..waiting(3)
            },
        ),
        ("a job held for the servers", held(4, servers_hold())),
        ("a job held for a disk", held(5, disk_hold())),
        ("a busy job", held(6, busy_hold())),
        ("an active job", active(7)),
        ("a job moving its files", moving(8)),
        ("a job running its script", running(9)),
        ("a completed job", completed(10)),
        (
            "an archived completed job",
            JobRow {
                archived: true,
                ..completed(11)
            },
        ),
        ("a failed job", failed(12, FailKind::Incomplete)),
        ("a failed job with no report", {
            let mut row = failed(13, FailKind::NzbLost);
            if let Phase::Finished(Outcome::Failed { report, .. }) = &mut row.phase {
                *report = None;
            }
            row
        }),
        ("a failed job whose journal is untrusted", untrusted),
        ("a failed fetch", failed_fetch(15)),
        (
            "a job grabbed as a release",
            JobRow {
                source: Source::Grab {
                    origin: GrabOrigin::Ui,
                },
                release: Some(ReleaseLink {
                    id: None,
                    indexer: "NZBgeek".into(),
                    title: "Some.Show.S01E01.1080p".into(),
                }),
                ..waiting(16)
            },
        ),
        ("a completed job whose script ran", {
            let mut row = completed(18);
            row.script = ScriptName::new("post.sh");
            if let Phase::Finished(Outcome::Completed { report, .. }) = &mut row.phase {
                report.script = Some(script_output());
            }
            row
        }),
        ("a job whose script failed it", {
            let mut row = failed(19, FailKind::Script);
            row.script = ScriptName::new("post.sh");
            if let Phase::Finished(Outcome::Failed {
                report: Some(report),
                ..
            }) = &mut row.phase
            {
                report.script = Some(script_output());
            }
            row
        }),
        ("a job whose script failed it in its published folder", {
            let mut row = failed(22, FailKind::Script);
            row.script = ScriptName::new("post.sh");
            row.archived = true;
            if let Phase::Finished(Outcome::Failed { storage, .. }) = &mut row.phase {
                *storage = Some(Storage::Published(PathBuf::from(
                    "/data/complete/tv/Some.Show.S01E01",
                )));
            }
            row
        }),
        (
            "a job moving its files before its script",
            JobRow {
                script: ScriptName::new("post.sh"),
                ..moving(21)
            },
        ),
        (
            "a waiting job with a script",
            JobRow {
                script: ScriptName::new("nzbToSonarr.py"),
                ..waiting(20)
            },
        ),
        (
            "a job in every other priority and pp",
            JobRow {
                priority: Priority::Force,
                pp: Pp::Download,
                category: CategoryName::none(),
                ..waiting(17)
            },
        ),
    ]
}

/// Columns the table's `CHECK`s refuse, each with what is wrong.
pub(crate) struct Shape {
    pub what: &'static str,
    pub columns: JobColumns,
}

fn edit(row: JobRow, change: impl FnOnce(&mut JobColumns)) -> JobColumns {
    let mut columns = row.columns().unwrap();
    change(&mut columns);
    columns
}

fn shape(what: &'static str, row: JobRow, change: impl FnOnce(&mut JobColumns)) -> Shape {
    Shape {
        what,
        columns: edit(row, change),
    }
}

fn text(value: &str) -> Option<String> {
    Some(value.to_owned())
}

/// Combinations the table's `CHECK`s and column lists refuse. The store's tests insert each and
/// see it fail, and the parser refuses each too.
pub(crate) fn forbidden_by_the_table() -> Vec<Shape> {
    vec![
        shape("a finished job with no outcome", completed(1), |c| {
            c.outcome = None;
        }),
        shape(
            "an outcome on a job that is not finished",
            waiting(1),
            |c| c.outcome = text("failed"),
        ),
        shape("a grabbing job with a content hash", grabbing(1), |c| {
            c.content = Some(vec![7; 32]);
        }),
        shape("a waiting job with no content", waiting(1), |c| {
            c.content = None;
        }),
        shape("a waiting job with no folder", waiting(1), |c| {
            c.folder = None;
        }),
        shape("a held job with no cause", held(1, busy_hold()), |c| {
            c.hold = None;
        }),
        shape("a cause on a job that is not held", waiting(1), |c| {
            c.hold = text("disk");
        }),
        shape("a cause nobody wrote", held(1, busy_hold()), |c| {
            c.hold = text("tired");
        }),
        shape(
            "a server step on a job that is not active",
            waiting(1),
            |c| c.post_step = text("moving"),
        ),
        shape("a server step nobody wrote", moving(1), |c| {
            c.post_step = text("napping");
        }),
        shape("a completed job with no storage", completed(1), |c| {
            c.storage = None;
        }),
        shape(
            "a failed job's storage of a kind nobody wrote",
            failed(1, FailKind::Damaged),
            |c| c.storage_kind = text("mine"),
        ),
        shape("a completed job with no content", completed(1), |c| {
            c.content = None;
        }),
        shape(
            "a failed job with a folder and no content",
            failed(1, FailKind::Damaged),
            |c| c.content = None,
        ),
        shape(
            "an untrusted journal on a job that did not fail",
            completed(1),
            |c| c.journal_untrusted = true,
        ),
        shape("a link added with a key nobody wrote", grabbing(1), |c| {
            c.fetch_credential = text("root");
        }),
        shape("a phase nobody wrote", waiting(1), |c| {
            c.phase = "sleeping".into();
        }),
        shape("an outcome nobody wrote", completed(1), |c| {
            c.outcome = text("shrugged");
        }),
    ]
}

/// Combinations the table accepts and the parser refuses.
pub(crate) fn forbidden_by_the_parser_alone() -> Vec<Shape> {
    vec![
        shape(
            "a failed job's storage with no kind",
            failed(1, FailKind::Damaged),
            |c| c.storage_kind = None,
        ),
        shape(
            "a storage kind with no storage",
            failed(1, FailKind::Damaged),
            |c| c.storage = None,
        ),
        shape("a storage kind on a completed job", completed(1), |c| {
            c.storage_kind = text("published");
        }),
        shape("a grabbing job with a target", grabbing(1), |c| {
            c.output_dir = text("/data");
            c.folder = text("f");
        }),
        shape("a grabbing job with no URL", grabbing(1), |c| {
            c.fetch_url = None;
        }),
        shape(
            "a grabbing job with no key its link came with",
            grabbing(1),
            |c| {
                c.fetch_credential = None;
            },
        ),
        shape("a grabbing job with no next try", grabbing(1), |c| {
            c.next_try = None;
        }),
        shape("a grabbing job that is held", grabbing(1), |c| {
            c.hold_since = Some(1);
        }),
        shape("a waiting job with no output directory", waiting(1), |c| {
            c.output_dir = None;
        }),
        shape("a waiting job that keeps a URL", waiting(1), |c| {
            c.fetch_url = text("https://indexer.example/x");
        }),
        shape("a waiting job that keeps a link's key", waiting(1), |c| {
            c.fetch_credential = text("full");
        }),
        shape("a waiting job with fetch attempts", waiting(1), |c| {
            c.grab_attempts = 2;
        }),
        shape("a waiting job with a next try", waiting(1), |c| {
            c.next_try = Some(5);
        }),
        shape("a waiting job with a hold's start", waiting(1), |c| {
            c.hold_since = Some(5);
        }),
        shape("a waiting job with a report", waiting(1), |c| {
            c.download_secs = Some(1);
            c.postproc_secs = Some(1);
            c.bytes_fetched = Some(1);
        }),
        shape("a waiting job with a storage path", waiting(1), |c| {
            c.storage = text("/x");
        }),
        shape("a held job with no start", held(1, busy_hold()), |c| {
            c.hold_since = None;
        }),
        shape("a disk hold with no size", held(1, disk_hold()), |c| {
            c.hold_needed = None;
        }),
        shape("a disk hold with no path", held(1, disk_hold()), |c| {
            c.hold_path = None;
        }),
        shape("a disk hold with a next try", held(1, disk_hold()), |c| {
            c.next_try = Some(1);
        }),
        shape(
            "a servers hold with no next probe",
            held(1, servers_hold()),
            |c| c.next_try = None,
        ),
        shape(
            "a servers hold that also holds a size",
            held(1, servers_hold()),
            |c| c.hold_needed = Some(5),
        ),
        shape("a busy hold with a path", held(1, busy_hold()), |c| {
            c.hold_path = text("/x");
        }),
        shape("a server step with no input", moving(1), |c| {
            c.post_input = None;
        }),
        shape("an input with no server step", active(1), |c| {
            c.post_input = text("{\"files\":[],\"renames\":[]}");
        }),
        shape(
            "a server step whose input is not an input",
            moving(1),
            |c| {
                c.post_input = text("[1,2]");
            },
        ),
        shape(
            "a server step input with a stranger's key",
            moving(1),
            |c| {
                c.post_input = text("{\"files\":[],\"renames\":[],\"extra\":1}");
            },
        ),
        shape("a finished job with no finish time", completed(1), |c| {
            c.finished = None;
        }),
        shape("a completed job with no report", completed(1), |c| {
            c.download_secs = None;
            c.postproc_secs = None;
            c.bytes_fetched = None;
            c.stage_log = None;
        }),
        shape("a report only partly there", completed(1), |c| {
            c.postproc_secs = None;
        }),
        shape("a stage log with no report", failed_fetch(1), |c| {
            c.stage_log = text("[]");
        }),
        shape("a completed job that keeps a URL", completed(1), |c| {
            c.fetch_url = text("https://indexer.example/x");
        }),
        shape(
            "a failed job with an NZB that keeps its URL",
            failed(1, FailKind::Damaged),
            |c| c.fetch_url = text("https://indexer.example/x"),
        ),
        shape("a failed fetch with no URL", failed_fetch(1), |c| {
            c.fetch_url = None;
        }),
        shape(
            "a failed fetch with no key its link came with",
            failed_fetch(1),
            |c| {
                c.fetch_credential = None;
            },
        ),
        shape(
            "a failed job with an NZB that keeps a link's key",
            failed(1, FailKind::Damaged),
            |c| c.fetch_credential = text("nzb"),
        ),
        shape("a failed fetch with a folder", failed_fetch(1), |c| {
            c.folder = text("f");
        }),
        shape(
            "a failed fetch with an untrusted journal",
            failed_fetch(1),
            |c| {
                c.journal_untrusted = true;
            },
        ),
        shape(
            "a failed job with no kind",
            failed(1, FailKind::Damaged),
            |c| {
                c.fail_kind = None;
            },
        ),
        shape(
            "a failed job with a kind nobody writes",
            failed(1, FailKind::Damaged),
            |c| c.fail_kind = text("sulking"),
        ),
        shape(
            "a failed job with no message",
            failed(1, FailKind::Damaged),
            |c| c.fail_message = None,
        ),
        shape("a completed job with a failure's kind", completed(1), |c| {
            c.fail_kind = text("damaged");
        }),
        shape(
            "an untrusted journal on a job that is not finished",
            waiting(1),
            |c| c.journal_untrusted = true,
        ),
        shape("a job archived before it finished", waiting(1), |c| {
            c.archived = true;
        }),
        shape("a job whose id is not an id", waiting(1), |c| {
            c.nzo_id = "job-1".into();
        }),
        shape("an NZB id of 31 bytes", waiting(1), |c| {
            c.content = Some(vec![7; 31]);
        }),
        shape("a priority nobody writes", waiting(1), |c| c.priority = 5),
        shape("a pp nobody writes", waiting(1), |c| c.pp = 9),
        shape("a category that is no name", waiting(1), |c| {
            c.category = String::new();
        }),
        shape("a negative size", waiting(1), |c| c.bytes_total = -1),
        shape("a negative strike count", waiting(1), |c| c.strikes = -1),
        shape("more strikes than a byte holds", waiting(1), |c| {
            c.strikes = 300;
        }),
        shape("passwords that are not a list", waiting(1), |c| {
            c.passwords = "{\"a\":1}".into();
        }),
        shape("a source nobody writes", waiting(1), |c| {
            c.source = "ftp".into();
        }),
        shape("a release link with no title", waiting(1), |c| {
            c.release_indexer = text("NZBgeek");
        }),
        shape("a release id with no copy of its names", waiting(1), |c| {
            c.release_id = Some(3);
        }),
        shape("a script that is not a file name", waiting(1), |c| {
            c.script = text("../bin/sh");
        }),
        shape("a hidden file as a script", waiting(1), |c| {
            c.script = text(".post.sh");
        }),
        shape("a job running a script it does not have", running(1), |c| {
            c.script = None;
        }),
        shape("a running script with no start", running(1), |c| {
            c.script_started = None;
        }),
        shape("a script start on a job that runs none", moving(1), |c| {
            c.script_started = Some(5);
        }),
        shape("a script's line with no log", completed(1), |c| {
            c.script = text("post.sh");
            c.script_line = text("done");
        }),
        shape("a script's log with no line", completed(1), |c| {
            c.script = text("post.sh");
            c.script_log = text("done");
        }),
        shape(
            "a script's output on a job with no report",
            waiting(1),
            |c| {
                c.script_line = text("done");
                c.script_log = text("done");
            },
        ),
    ]
}
