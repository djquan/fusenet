//! Tells what a filesystem does with the file work fusenet asks of it, as Unraid's user shares, a
//! network share or any other that is not a plain disk. It is for a person to run where the
//! library and the downloads are, and is in no release.
//!
//! ```sh
//! share-probe <empty folder> [<empty folder of another share>]
//! ```
//!
//! It works only in the folders it is given, takes none that has anything in it, and leaves them
//! as empty as they were. Each line is one check:
//!
//! ```text
//!   ok    it does what fusenet needs
//!   note  a fact, or something fusenet has another way for
//!   BAD   what fusenet does goes wrong there
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use fusenet::fuzzing::files as engine;
use fusenet_server::collect::files::{
    Seen, list_videos, look, make_sure_of, one_file, place, remove_finished,
};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags};

type Check = Result<Found, Box<dyn std::error::Error>>;

enum Found {
    Ok(String),
    Note(String),
    Bad(String),
}

/// `ok` when `holds`, else `BAD`.
fn must(holds: bool, text: impl Display) -> Check {
    let text = text.to_string();
    Ok(if holds {
        Found::Ok(text)
    } else {
        Found::Bad(text)
    })
}

fn note(text: impl Display) -> Check {
    Ok(Found::Note(text.to_string()))
}

#[derive(Default)]
struct Probe {
    bad: u32,
}

impl Probe {
    /// Runs one check in a folder of its own in `dir`, which goes after.
    fn check(&mut self, dir: &Path, name: &str, check: impl FnOnce(&Path) -> Check) {
        let own = dir.join("check");
        let (word, text) = match fs::create_dir(&own)
            .map_err(Into::into)
            .and_then(|()| check(&own))
        {
            Ok(Found::Ok(text)) => ("ok  ", text),
            Ok(Found::Note(text)) => ("note", text),
            Ok(Found::Bad(text)) => ("BAD ", text),
            Err(error) => ("BAD ", format!("it failed: {error}")),
        };
        if word == "BAD " {
            self.bad += 1;
        }
        println!("{word}  {name}: {text}");
        if let Err(error) = clear(&own) {
            self.bad += 1;
            println!("BAD   {name}: what it made could not be removed: {error}");
        }
    }
}

/// Removes the folder `made`, which this program made. A file that was open may leave it a moment
/// later.
fn clear(made: &Path) -> io::Result<()> {
    for _ in 0..20 {
        match fs::remove_dir_all(made) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            _ => std::thread::sleep(Duration::from_millis(if is_gone(made) { 0 } else { 250 })),
        }
    }
    Err(io::Error::other(format!("left: {:?}", names(made)?)))
}

fn names(dir: &Path) -> io::Result<BTreeSet<OsString>> {
    fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name()))
        .collect()
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)
}

fn holds(path: &Path, bytes: &[u8]) -> bool {
    fs::read(path).is_ok_and(|held| held == bytes)
}

fn is_gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn said<T>(result: Result<T, impl Display>) -> String {
    match result {
        Ok(_) => "done".into(),
        Err(error) => error.to_string(),
    }
}

/// The disk or pool a file of a user share is on, which Unraid tells by an attribute: more than one
/// for a folder that is on several, or a file that is there twice.
fn disks(path: &Path) -> Option<String> {
    let mut value = [0u8; 256];
    ["system.LOCATIONS", "system.LOCATION"]
        .into_iter()
        .find_map(|name| {
            let len = rustix::fs::getxattr(path, name, &mut value[..]).ok()?;
            let text = String::from_utf8_lossy(&value[..len]);
            Some(text.trim_end_matches('\0').to_owned())
        })
}

fn on(path: &Path) -> String {
    disks(path).map_or_else(|| "an untold disk".into(), |disks| format!("disk {disks}"))
}

/// The line of the mount table for the filesystem `path` is on, without its source.
fn mount(path: &Path) -> String {
    let Ok(path) = fs::canonicalize(path) else {
        return "unknown".into();
    };
    let table = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let of = |line: &str| {
        let fields: Vec<&str> = line.split(' ').collect();
        let at = Path::new(fields.get(4)?).to_owned();
        let dash = fields.iter().position(|field| *field == "-")?;
        let text = format!(
            "{} mounted at {} with {},{}",
            fields.get(dash + 1)?,
            at.display(),
            fields.get(5)?,
            fields.get(dash + 3)?
        );
        path.starts_with(&at)
            .then_some((at.components().count(), text))
    };
    table
        .lines()
        .filter_map(of)
        .max_by_key(|(depth, _)| *depth)
        .map_or_else(|| "unknown".into(), |(_, text)| text)
}

fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    Ok(rustix::fs::renameat_with(
        CWD,
        from,
        CWD,
        to,
        RenameFlags::NOREPLACE,
    )?)
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// What the filesystem itself does.
fn filesystem(probe: &mut Probe, dir: &Path) {
    probe.check(dir, "filesystem", |at| {
        let found = fs::metadata(at)?;
        let space = fs4::statvfs(at)?;
        note(format!(
            "{}; device {}; {} GB free of {} GB; {}",
            mount(at),
            found.dev(),
            space.available_space() / 1_000_000_000,
            space.total_space() / 1_000_000_000,
            on(at)
        ))
    });
    probe.check(dir, "owner and mode of a new file", |at| {
        write(&at.join("a"), b"a")?;
        fs::create_dir(at.join("d"))?;
        let (file, folder) = (fs::metadata(at.join("a"))?, fs::metadata(at.join("d"))?);
        note(format!(
            "file {}:{} {:o}, folder {}:{} {:o}",
            file.uid(),
            file.gid(),
            file.permissions().mode() & 0o7777,
            folder.uid(),
            folder.gid(),
            folder.permissions().mode() & 0o7777
        ))
    });
    probe.check(dir, "a mode that is set is kept", |at| {
        write(&at.join("a"), b"a")?;
        fs::set_permissions(at.join("a"), fs::Permissions::from_mode(0o664))?;
        let mode = fs::metadata(at.join("a"))?.permissions().mode() & 0o7777;
        Ok(if mode == 0o664 {
            Found::Ok("664".into())
        } else {
            Found::Note(format!("664 became {mode:o}"))
        })
    });
    probe.check(dir, "rename that refuses a taken name (renameat2)", |at| {
        let (a, b) = (at.join("a"), at.join("b"));
        write(&a, b"one")?;
        let free = rename_no_replace(&a, &b);
        if free.is_err() {
            let kept = holds(&a, b"one") && is_gone(&b);
            return Ok(match (free, kept) {
                (Err(error), true) => Found::Note(format!("not there ({error}); a link is made")),
                _ => Found::Bad("it failed and changed the files".into()),
            });
        }
        write(&a, b"two")?;
        let taken = rename_no_replace(&a, &b);
        must(
            taken
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
                && holds(&a, b"two")
                && holds(&b, b"one"),
            format!("onto a taken name: {}", said(taken)),
        )
    });
    probe.check(dir, "hard link", |at| {
        let (a, b, c) = (at.join("a"), at.join("b"), at.join("c"));
        write(&a, b"one")?;
        if let Err(error) = fs::hard_link(&a, &b) {
            return note(format!("not there: {error}"));
        }
        write(&c, b"two")?;
        let taken = fs::hard_link(&a, &c);
        let ids = [&a, &b].map(|path| fs::metadata(path).map(|f| (f.ino(), f.nlink())).ok());
        fs::remove_file(&a)?;
        let after = fs::metadata(&b)?.nlink();
        must(
            taken
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
                && holds(&b, b"one")
                && holds(&c, b"two"),
            format!(
                "onto a taken name: {}; inode and links of both {ids:?}; links right after one \
                 name went: {after}",
                said(taken)
            ),
        )
    });
    probe.check(dir, "rename over another file", |at| {
        let (a, b) = (at.join("a"), at.join("b"));
        write(&a, b"one")?;
        write(&b, b"")?;
        fs::rename(&a, &b)?;
        let right = holds(&b, b"one") && is_gone(&a);
        fs::remove_file(&b)?;
        must(
            right && is_gone(&b),
            "the new one is there, and nothing is under it",
        )
    });
    probe.check(dir, "inode numbers", |at| {
        let a = at.join("a");
        write(&a, b"one")?;
        write(&at.join("b"), b"one")?;
        let open = File::open(&a)?;
        let first = fs::metadata(&a)?.ino();
        std::thread::sleep(Duration::from_millis(2_500));
        let later = fs::metadata(&a)?.ino();
        let held = open.metadata()?.ino();
        fs::rename(&a, at.join("c"))?;
        let moved = fs::metadata(at.join("c"))?.ino();
        let other = fs::metadata(at.join("b"))?.ino();
        let text = format!(
            "{first:#x}, {later:#x} later, {held:#x} by its descriptor, {moved:#x} renamed; \
             another file {other:#x}"
        );
        if other == first {
            return must(false, text);
        }
        Ok(if [later, held, moved] == [first; 3] {
            Found::Ok(text)
        } else {
            Found::Note(format!("one file has several: {text}"))
        })
    });
    probe.check(
        dir,
        "file without a name (O_TMPFILE), which fusenet never asks for",
        |at| {
            note(said(rustix::fs::open(
                at,
                OFlags::TMPFILE | OFlags::WRONLY,
                Mode::from_raw_mode(0o600),
            )))
        },
    );
    probe.check(dir, "sync of a file", |at| {
        write(&at.join("a"), b"a")?;
        let read_only = File::open(at.join("a"))?.sync_all();
        must(read_only.is_ok(), said(read_only))
    });
    probe.check(dir, "sync of a folder", |at| {
        write(&at.join("a"), b"a")?;
        let synced = sync_dir(at);
        must(synced.is_ok(), said(synced))
    });
    probe.check(dir, "new file at a taken name", |at| {
        write(&at.join("a"), b"one")?;
        let again = write(&at.join("a"), b"two");
        let folder = fs::create_dir(at);
        must(
            again.is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
                && folder.is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
                && holds(&at.join("a"), b"one"),
            "refused, as a file and as a folder",
        )
    });
    probe.check(dir, "names that differ in case", |at| {
        write(&at.join("Film"), b"one")?;
        let second = write(&at.join("film"), b"two");
        let listed = names(at)?.len();
        match (second, listed) {
            (Ok(()), 2) => must(holds(&at.join("Film"), b"one"), "two files"),
            (Err(error), 1) if error.kind() == io::ErrorKind::AlreadyExists => note("one file"),
            (second, listed) => must(false, format!("{}, and {listed} listed", said(second))),
        }
    });
    probe.check(dir, "names with accents, composed or not", |at| {
        write(&at.join("Ame\u{301}lie"), b"one")?;
        let second = write(&at.join("Am\u{e9}lie"), b"two");
        let kept = names(at)?.contains(OsStr::new("Ame\u{301}lie"));
        note(format!(
            "the second: {}; the first is listed as written: {kept}",
            said(second)
        ))
    });
    probe.check(dir, "names of 255 bytes, and odd ones", |at| {
        let long = "\u{e9}".repeat(127) + "x";
        let too_long = write(&at.join("y".repeat(256)), b"");
        for name in [
            &*long,
            "ends with a dot.",
            "a: b? \"c\" | <d> *",
            "back\\slash",
        ] {
            write(&at.join(name), name.as_bytes()).map_err(|error| format!("{name:?}: {error}"))?;
            if !holds(&at.join(name), name.as_bytes()) || !names(at)?.contains(OsStr::new(name)) {
                return must(false, format!("{name:?} is not kept as it is"));
            }
        }
        must(too_long.is_err(), "kept; one of 256 bytes is refused")
    });
    probe.check(
        dir,
        "writes at an offset, a length set first, and copies",
        |at| {
            let a = at.join("a");
            let file = File::create_new(&a)?;
            file.set_len(3 << 20)?;
            file.write_all_at(b"end", (3 << 20) - 3)?;
            file.write_all_at(b"start", 0)?;
            let mut other = File::open(&a)?;
            let mut start = [0u8; 5];
            other.read_exact(&mut start)?;
            other.seek(SeekFrom::End(-3))?;
            let mut end = Vec::new();
            other.read_to_end(&mut end)?;
            let copied = fs::copy(&a, at.join("b"))?;
            must(
                &start == b"start"
                    && end == b"end"
                    && copied == 3 << 20
                    && fs::read(&a)? == fs::read(at.join("b"))?,
                "read back as written",
            )
        },
    );
    probe.check(dir, "a lock on a file", |at| {
        let one = File::create_new(at.join("a"))?;
        let two = File::open(at.join("a"))?;
        one.try_lock()?;
        let second = two.try_lock();
        must(
            matches!(second, Err(TryLockError::WouldBlock)),
            "a second is refused",
        )
    });
    probe.check(dir, "a file removed while it is open", |at| {
        write(&at.join("a"), b"one")?;
        let mut open = File::open(at.join("a"))?;
        fs::remove_file(at.join("a"))?;
        let left = names(at)?;
        let mut held = Vec::new();
        let read = open.read_to_end(&mut held);
        let text = format!(
            "reading it on: {}; left in the folder: {left:?}",
            said(read)
        );
        let folder = at.join("d");
        fs::create_dir(&folder)?;
        write(&folder.join("a"), b"one")?;
        let _open = File::open(folder.join("a"))?;
        let removed = fs::remove_dir_all(&folder);
        note(format!(
            "{text}; a folder with such a file: {}",
            said(removed)
        ))
    });
    probe.check(dir, "a folder renamed with an open file in it", |at| {
        fs::create_dir(at.join("d"))?;
        let mut open = File::create_new(at.join("d/a"))?;
        open.write_all(b"one")?;
        fs::rename(at.join("d"), at.join("e"))?;
        open.write_all(b"two")?;
        must(
            holds(&at.join("e/a"), b"onetwo"),
            "written on in its new place",
        )
    });
    probe.check(dir, "a folder of 3000 files listed and removed", |at| {
        for number in 0..3_000 {
            File::create_new(at.join(format!("file-{number:04}")))?;
        }
        let listed = names(at)?.len();
        let removed = fs::remove_dir_all(at);
        must(
            listed == 3_000 && removed.is_ok() && is_gone(at),
            format!("{listed} listed; {}", said(removed)),
        )
    });
    probe.check(dir, "clock of the filesystem", |at| {
        write(&at.join("a"), b"a")?;
        let changed = fs::metadata(at.join("a"))?.modified()?;
        let now = SystemTime::now();
        let apart = now
            .duration_since(changed)
            .or_else(|_| changed.duration_since(now))?;
        must(
            apart < Duration::from_secs(60),
            format!("{} s from this machine's", apart.as_secs()),
        )
    });
}

/// What fusenet's own functions do in one folder.
fn moves(probe: &mut Probe, dir: &Path) {
    probe.check(dir, "engine: a finished file gets its name", |at| {
        let (a, b, c) = (at.join("a"), at.join("b"), at.join("c"));
        write(&a, b"one")?;
        write(&c, b"two")?;
        let moved = engine::move_file(&a, &b);
        let taken = engine::move_file(&b, &c);
        let right = moved.is_ok() && is_gone(&a) && holds(&b, b"one") && holds(&c, b"two");
        let text = format!("{}; onto a taken name: {}", said(moved), said(taken));
        fs::remove_file(&b)?;
        must(right && is_gone(&b), text)
    });
    probe.check(dir, "engine: a result is published", |at| {
        fs::create_dir(at.join("out"))?;
        let (a, b) = (at.join("a"), at.join("out/b"));
        write(&a, b"one")?;
        let first = engine::link_or_copy(&a, &b);
        write(&at.join("c"), b"two")?;
        let second = engine::link_or_copy(&at.join("c"), &b);
        let linked = engine::hard_links_work(at);
        fs::remove_file(&a)?;
        must(
            first.is_ok()
                && second.is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
                && holds(&b, b"one"),
            format!(
                "{}, by a {}",
                said(first),
                if linked { "link" } else { "copy" }
            ),
        )
    });
    probe.check(dir, "library: a video is filed", |at| {
        filed(&at.join(".fusenet/Job"), &at.join("Film (2020)"))
    });
    probe.check(dir, "library: a finished folder goes", |at| {
        let job = at.join(".fusenet/Job");
        fs::create_dir_all(job.join("sub"))?;
        write(&job.join("sub/a.mkv"), b"one")?;
        write(&job.join("a.nfo"), b"one")?;
        let videos = list_videos(&job)?;
        let removed = remove_finished(&job);
        must(
            videos.complete && videos.videos.len() == 1 && removed.is_ok() && is_gone(&job),
            said(removed),
        )
    });
    probe.check(dir, "library: is one file told from two", |at| {
        fs::create_dir(at.join("d"))?;
        std::os::unix::fs::symlink("d", at.join("e"))?;
        write(&at.join("d/a"), b"one")?;
        write(&at.join("d/b"), b"one")?;
        let same = one_file(&at.join("d/a"), &at.join("e/a"))?;
        let two = one_file(&at.join("d/a"), &at.join("d/b"))?;
        let cased = match write(&at.join("d/A"), b"one") {
            Ok(()) => !one_file(&at.join("d/a"), &at.join("d/A"))?,
            Err(_) => one_file(&at.join("d/a"), &at.join("d/A"))?,
        };
        must(same && !two && cased, format!("{same}, {}, {cased}", !two))
    });
}

/// Files a video from the job's folder `from` in the folder `to`, as an import does, and says how.
fn filed(from: &Path, to: &Path) -> Check {
    fs::create_dir_all(from)?;
    fs::create_dir_all(to)?;
    let bytes = vec![7u8; 5 << 20];
    let (job, file) = (from.join("video.mkv"), to.join("Film (2020) [1080p].mkv"));
    write(&job, &bytes)?;
    let started_on = on(&job);
    let size = bytes.len() as u64;
    place(&job, &file, size).map_err(|error| format!("it is not filed: {error}"))?;
    let sure = make_sure_of(&file, size);
    let right = holds(&file, &bytes) && is_gone(&job) && names(to)?.len() == 1;
    let ended_on = on(&file);

    let other = from.join("other.mkv");
    write(&other, &vec![8u8; bytes.len()])?;
    let taken = place(&other, &file, size);
    let kept = taken
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
        && look(&other)? == Seen::File(size)
        && holds(&file, &bytes);

    let again = from.join("again.mkv");
    write(&again, &bytes)?;
    let converged = place(&again, &file, size).is_ok() && is_gone(&again) && holds(&file, &bytes);

    fs::remove_file(&file)?;
    let alone = is_gone(&file);
    must(
        right && kept && converged && alone && sure.is_ok(),
        format!(
            "whole {right}, from {started_on} to {ended_on}; sync {}; another at its name is kept \
             {kept}; the same again {converged}; nothing under it {alone}",
            said(sure)
        ),
    )
}

/// What a move from one share to another does.
fn across(probe: &mut Probe, one: &Path, two: &Path) {
    for (from, to, way) in [(one, two, "first to second"), (two, one, "second to first")] {
        let there = to.join("there");
        let mut check = |name: &str, run: &dyn Fn(&Path, &Path) -> Check| {
            let made = fs::create_dir(&there);
            probe.check(from, &format!("{way}: {name}"), |at| {
                made?;
                run(at, &there)
            });
            if let Err(error) = clear(&there) {
                probe.bad += 1;
                println!("BAD   {way}: what it made could not be removed: {error}");
            }
        };
        check("devices", &|at, to| {
            let devices = [at, to].map(|path| fs::metadata(path).map(|found| found.dev()).ok());
            note(format!("{devices:?}; {} and {}", on(at), on(to)))
        });
        check("rename", &|at, to| {
            write(&at.join("a"), b"one")?;
            let before = on(&at.join("a"));
            let renamed = fs::rename(at.join("a"), to.join("a"));
            match renamed {
                Ok(()) => must(
                    holds(&to.join("a"), b"one") && is_gone(&at.join("a")),
                    format!("done, from {before} to {}", on(&to.join("a"))),
                ),
                Err(error) => note(format!("{error}; it is copied")),
            }
        });
        check("hard link", &|at, to| {
            write(&at.join("a"), b"one")?;
            let linked = fs::hard_link(at.join("a"), to.join("a"));
            note(format!("{}, {}", said(linked), on(&at.join("a"))))
        });
        check("rename over an empty file that is there", &|at, to| {
            let (a, b) = (at.join("a"), to.join("b"));
            write(&a, b"one")?;
            write(&b, b"")?;
            let before = format!("{} over {}", on(&a), on(&b));
            if let Err(error) = fs::rename(&a, &b) {
                return note(format!("{error}; it is copied"));
            }
            let after = on(&b);
            let right = holds(&b, b"one") && is_gone(&a);
            fs::remove_file(&b)?;
            let alone = is_gone(&b);
            must(
                right && alone,
                format!(
                    "{before}, then {after}; the right one {right}, and nothing under it {alone}"
                ),
            )
        });
        check("engine: a finished file gets its name", &|at, to| {
            let (a, b) = (at.join("a"), to.join("b"));
            write(&a, b"one")?;
            let moved = engine::move_file(&a, &b);
            let right = moved.is_ok() && holds(&b, b"one") && is_gone(&a);
            fs::remove_file(&b)?;
            must(right && is_gone(&b), said(moved))
        });
        check("engine: a result is published", &|at, to| {
            let (a, b) = (at.join("a"), to.join("b"));
            write(&a, b"one")?;
            let placed = engine::link_or_copy(&a, &b);
            fs::remove_file(&a)?;
            must(placed.is_ok() && holds(&b, b"one"), said(placed))
        });
        check("library: a video is filed", &|at, to| filed(at, to));
    }
}

/// `path`, if it is a folder with nothing in it.
fn scratch(path: &OsStr) -> Result<PathBuf, String> {
    let given = Path::new(path);
    let dir = fs::canonicalize(given).map_err(|e| format!("{}: {e}", given.display()))?;
    match fs::read_dir(&dir).map(|mut entries| entries.next().is_none()) {
        Ok(true) => Ok(dir),
        Ok(false) => Err(format!("{} is not empty", given.display())),
        Err(error) => Err(format!("{}: {error}", given.display())),
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let dirs: Result<Vec<PathBuf>, String> = args.iter().map(|arg| scratch(arg)).collect();
    let dirs = match dirs {
        Ok(dirs) if (1..=2).contains(&dirs.len()) => dirs,
        Ok(_) => {
            eprintln!("usage: share-probe <empty folder> [<empty folder of another share>]");
            return ExitCode::from(2);
        }
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if let [one, two] = &dirs[..]
        && (one.starts_with(two) || two.starts_with(one))
    {
        eprintln!("the two folders are one, or one is in the other");
        return ExitCode::from(2);
    }
    let mut probe = Probe::default();
    for (dir, which) in dirs.iter().zip(["first", "second"]) {
        println!("== the {which} folder");
        filesystem(&mut probe, dir);
        moves(&mut probe, dir);
    }
    if let [one, two] = &dirs[..] {
        println!("== from one to the other");
        across(&mut probe, one, two);
    }
    for dir in &dirs {
        if names(dir).is_ok_and(|left| left.is_empty()) {
            println!("ok    left as it was: {}", dir.display());
        } else {
            probe.bad += 1;
            println!("BAD   not empty: {}", dir.display());
        }
    }
    println!("{} bad", probe.bad);
    ExitCode::from(u8::from(probe.bad > 0))
}
