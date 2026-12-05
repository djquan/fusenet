//! Reads an `strace -f -y` of the process under test and checks the order of the syncs behind
//! each acknowledged add.
//!
//! The client calls `openat("/fusenet-ack-marker/<nzo_id>/<content>")` (it fails with `ENOENT`)
//! right after the store answered, so the acknowledgement is a system call in the trace. For each
//! such marker the trace must hold, in the order the tracer saw the calls return:
//!
//! ```text
//! fsync(nzb/tmp/<staged>)                    any thread: the handler's own sync
//!   < rename(nzb/tmp/<staged>, nzb/<content>.nzb)       the writer thread
//!   < fsync(nzb/)                            the writer, once per batch
//!   < pwrite64(fusenet.db-wal) ... fsync(fusenet.db-wal)  the writer: the commit, and no write
//!                                            to the WAL after its last fsync
//!   < the marker
//! ```
//!
//! A WAL write after the last WAL sync before the marker means the answer left before the commit
//! was synced. SQLite may sync the WAL header once before the frames of a transaction, so one
//! sync somewhere after the first write is not enough: the last event must be a sync.

use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Event {
    pub tid: u32,
    pub call: String,
    pub args: String,
    pub ret: i64,
}

impl Event {
    fn is_sync(&self) -> bool {
        self.ret == 0 && matches!(self.call.as_str(), "fsync" | "fdatasync")
    }

    /// The path `-y` printed for the file descriptor in the first argument.
    fn fd_path(&self) -> Option<&str> {
        let start = self.args.find('<')? + 1;
        let end = start + self.args[start..].find('>')?;
        Some(&self.args[start..end])
    }

    fn syncs(&self, path_suffix: &str) -> bool {
        self.is_sync()
            && self
                .fd_path()
                .is_some_and(|path| path.ends_with(path_suffix))
    }

    fn writes_wal(&self) -> bool {
        self.call == "pwrite64"
            && self.ret >= 0
            && self.fd_path().is_some_and(|p| p.ends_with("-wal"))
    }

    /// The string literals in the arguments, unescaped as far as paths need.
    fn strings(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut current: Option<String> = None;
        let mut chars = self.args.chars();
        while let Some(c) = chars.next() {
            match (&mut current, c) {
                (None, '"') => current = Some(String::new()),
                (Some(_), '"') => found.extend(current.take()),
                (Some(text), '\\') => text.extend(chars.next()),
                (Some(text), c) => text.push(c),
                (None, _) => {}
            }
        }
        found
    }
}

/// `text` split at its last `" = "`: what comes before, and the return value after it.
fn split_ret(text: &str) -> Option<(&str, i64)> {
    let at = text.rfind(" = ")?;
    let ret = text[at + 3..].split_whitespace().next()?.parse().ok()?;
    Some((text[..at].trim_end(), ret))
}

/// The arguments of a call, from the text between its opening parenthesis and the `= ret`.
fn close(before_ret: &str) -> &str {
    before_ret.strip_suffix(')').unwrap_or(before_ret)
}

pub fn parse(text: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let mut pending: HashMap<(u32, String), String> = HashMap::new();
    for line in text.lines() {
        let Some((tid, rest)) = line.trim().split_once(' ') else {
            continue;
        };
        let (Ok(tid), rest) = (tid.parse::<u32>(), rest.trim_start()) else {
            continue;
        };
        if let Some(resumed) = rest.strip_prefix("<... ") {
            let Some((call, tail)) = resumed.split_once(" resumed>") else {
                continue;
            };
            let Some((before, ret)) = split_ret(tail) else {
                continue;
            };
            let args = pending.remove(&(tid, call.to_owned())).unwrap_or_default() + close(before);
            events.push(Event {
                tid,
                call: call.to_owned(),
                args,
                ret,
            });
        } else if let Some((call, args)) = rest.split_once('(') {
            if call.starts_with('+') || call.starts_with('-') || call.contains(' ') {
                continue;
            }
            if let Some(started) = args.strip_suffix("<unfinished ...>") {
                pending.insert((tid, call.to_owned()), started.trim_end().to_owned());
            } else if let Some((before, ret)) = split_ret(args) {
                events.push(Event {
                    tid,
                    call: call.to_owned(),
                    args: close(before).to_owned(),
                    ret,
                });
            }
        }
    }
    events
}

#[derive(Debug, Default)]
pub struct Report {
    /// Acknowledgement markers in the trace.
    pub acknowledged: usize,
    /// One line for each acknowledgement whose syncs are missing or out of order.
    pub broken: Vec<String>,
    /// Distinct transactions the acknowledged adds were in.
    pub batches: usize,
}

pub fn check(events: &[Event]) -> Report {
    let mut report = Report::default();
    let mut batches = std::collections::HashSet::new();
    for (marker_at, marker) in events.iter().enumerate() {
        let Some((nzo_id, content)) = marker.strings().iter().find_map(|s| {
            s.strip_prefix("/fusenet-ack-marker/")?
                .split_once('/')
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
        }) else {
            continue;
        };
        report.acknowledged += 1;
        match order_of(events, marker_at, &content) {
            Ok(dir_sync) => {
                batches.insert(dir_sync);
            }
            Err(why) => report.broken.push(format!("{nzo_id}: {why}")),
        }
    }
    report.batches = batches.len();
    report
}

/// Checks the syncs before the marker at `marker_at`; returns the index of the directory sync of
/// the add's transaction.
fn order_of(events: &[Event], marker_at: usize, content: &str) -> Result<usize, String> {
    let published = format!("/{content}.nzb");
    let (rename_at, rename) = events[..marker_at]
        .iter()
        .enumerate()
        .find(|(_, e)| {
            e.call.starts_with("rename") && e.ret == 0 && {
                let paths = e.strings();
                paths.len() >= 2 && paths[0].contains("/nzb/tmp/") && paths[1].ends_with(&published)
            }
        })
        .ok_or("no rename of its staged file")?;
    let staged = rename.strings()[0].clone();
    let staged_name = staged.rsplit('/').next().unwrap_or_default().to_owned();
    events[..rename_at]
        .iter()
        .find(|e| e.syncs(&format!("/nzb/tmp/{staged_name}")))
        .ok_or("the staged file was not synced before its rename")?;

    let writer = rename.tid;
    let writer_syncs_nzb = |i: usize| events[i].tid == writer && events[i].syncs("/nzb");
    let dir_sync_at = (rename_at + 1..marker_at)
        .find(|&i| writer_syncs_nzb(i))
        .ok_or("nzb/ was not synced between the rename and the answer")?;
    // The next transaction's directory sync ends this one's events, if it came before the marker.
    let batch_ends = (dir_sync_at + 1..marker_at)
        .find(|&i| writer_syncs_nzb(i))
        .unwrap_or(marker_at);

    let wal: Vec<&Event> = events[dir_sync_at + 1..batch_ends]
        .iter()
        .filter(|e| e.tid == writer && (e.writes_wal() || e.syncs("-wal")))
        .collect();
    if !wal.iter().any(|e| e.writes_wal()) {
        return Err("the transaction wrote nothing to the WAL before the answer".into());
    }
    if !wal.last().is_some_and(|e| e.is_sync()) {
        return Err("the WAL was written after its last sync before the answer".into());
    }
    Ok(dir_sync_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: &str = "ac3820fae01290ac01a9a23a598c3588c5bf7f01aa0c8fddcc4fe3797ad84a9b";
    const OTHER: &str = "c0b0afec971e3e19e5bafe5610c4823f9d9cb2ba32fcf2dfeed0ef9e6b93e042";

    /// Two adds in one transaction, as `strace -f -y` printed them, with one call split in two
    /// as strace does when another thread's call is traced in between.
    fn trace() -> String {
        let marker = |tid: u32, nzo: &str, content: &str| {
            format!(
                "{tid} openat(AT_FDCWD</work>, \"/fusenet-ack-marker/SABnzbd_nzo_{nzo}/{content}\", O_RDONLY|O_CLOEXEC) = -1 ENOENT (No such file or directory)\n"
            )
        };
        let mut text = String::new();
        text += "20 fsync(22</d/nzb/tmp/aaaa>) = 0\n";
        text += "21 fsync(23</d/nzb/tmp/bbbb> <unfinished ...>\n";
        text += "10 rename(\"/d/nzb/tmp/aaaa\", \"/d/nzb/ac3820fae01290ac01a9a23a598c3588c5bf7f01aa0c8fddcc4fe3797ad84a9b.nzb\") = 0\n";
        text += "21 <... fsync resumed>)           = 0\n";
        text += &format!("10 rename(\"/d/nzb/tmp/bbbb\", \"/d/nzb/{OTHER}.nzb\") = 0\n");
        text += "10 fsync(22</d/nzb>)       = 0\n";
        text += "10 pwrite64(5</d/fusenet.db-wal>, \"\\0\\0\\0\\4\\0\\0\\0\\0!sl\\16\"..., 24, 100) = 24\n";
        text +=
            "10 pwrite64(5</d/fusenet.db-wal>, \"\\r\\0\\0\\0\\4\\f\\221\"..., 4096, 124) = 4096\n";
        text += "10 fsync(5</d/fusenet.db-wal>) = 0\n";
        text += &marker(30, "aaaaaaaa", CONTENT);
        text += &marker(31, "bbbbbbbb", OTHER);
        text
    }

    fn report(text: &str) -> Report {
        check(&parse(text))
    }

    #[test]
    fn calls_split_by_the_tracer_are_joined_and_errors_keep_their_number() {
        let events = parse(&trace());
        let calls: Vec<_> = events
            .iter()
            .map(|e| (e.tid, e.call.as_str(), e.ret))
            .collect();
        assert_eq!(calls[0], (20, "fsync", 0));
        assert_eq!(
            calls[2],
            (21, "fsync", 0),
            "the resumed half completes the call"
        );
        assert_eq!(events[2].fd_path(), Some("/d/nzb/tmp/bbbb"));
        assert_eq!(events.last().unwrap().ret, -1);
        assert!(events.last().unwrap().strings()[0].starts_with("/fusenet-ack-marker/"));
        assert!(
            parse("1 +++ exited with 0 +++\n2 --- SIGCHLD {si_signo=SIGCHLD} ---\n").is_empty()
        );
    }

    #[test]
    fn the_order_the_store_keeps_passes() {
        let report = report(&trace());
        assert_eq!(report.acknowledged, 2);
        assert!(report.broken.is_empty(), "{:?}", report.broken);
        assert_eq!(report.batches, 1, "both adds shared a transaction");
    }

    fn without(text: &str, needle: &str) -> String {
        text.lines()
            .filter(|line| !line.contains(needle))
            .map(|line| format!("{line}\n"))
            .collect()
    }

    #[test]
    fn dropping_any_one_of_the_three_syncs_breaks_every_acknowledgement() {
        let text = trace();
        for (what, needle) in [
            ("the staged file's sync", "fsync(22</d/nzb/tmp/aaaa>)"),
            ("nzb/'s sync", "fsync(22</d/nzb>)"),
            ("the WAL's sync", "fsync(5</d/fusenet.db-wal>)"),
        ] {
            let broken = report(&without(&text, needle));
            assert!(!broken.broken.is_empty(), "without {what}: {broken:?}");
        }
        assert_eq!(
            report(&without(&text, "fsync(5</d/fusenet.db-wal>)"))
                .broken
                .len(),
            2
        );
        assert_eq!(report(&without(&text, "fsync(22</d/nzb>)")).broken.len(), 2);
        let no_stage_sync = report(&without(&text, "fsync(22</d/nzb/tmp/aaaa>)"));
        assert_eq!(
            no_stage_sync.broken.len(),
            1,
            "only the add whose file was not synced"
        );
    }

    #[test]
    fn an_answer_before_the_wal_sync_breaks() {
        let text = trace();
        let lines: Vec<&str> = text.lines().collect();
        let sync = lines
            .iter()
            .position(|l| l.contains("db-wal>) = 0"))
            .unwrap();
        let mut early = lines.clone();
        let marker = early.remove(sync + 1);
        early.insert(sync, marker);
        let early = early.join("\n");
        assert_eq!(report(&early).broken.len(), 1, "{:?}", report(&early));
    }

    #[test]
    fn a_wal_write_after_the_last_wal_sync_breaks_even_when_an_earlier_sync_exists() {
        let mut text = trace();
        text = text.replace(
            "10 pwrite64(5</d/fusenet.db-wal>, \"\\0\\0\\0\\4",
            "10 fsync(5</d/fusenet.db-wal>) = 0\n10 pwrite64(5</d/fusenet.db-wal>, \"\\0\\0\\0\\4",
        );
        text = text.replace("10 fsync(5</d/fusenet.db-wal>) = 0\n30", "30");
        let broken = report(&text);
        assert_eq!(
            broken.broken.len(),
            2,
            "a header sync is not the commit's: {broken:?}"
        );
    }

    #[test]
    fn a_sync_of_the_directory_by_another_thread_does_not_count() {
        let text = trace().replace("10 fsync(22</d/nzb>)", "99 fsync(22</d/nzb>)");
        assert_eq!(report(&text).broken.len(), 2);
    }

    #[test]
    fn an_acknowledgement_with_no_rename_in_the_trace_is_broken() {
        let text = without(&trace(), "rename(\"/d/nzb/tmp/bbbb\"");
        let broken = report(&text);
        assert_eq!(broken.broken.len(), 1, "{broken:?}");
        assert!(broken.broken[0].contains("no rename"), "{broken:?}");
    }
}
