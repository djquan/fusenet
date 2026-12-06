//! `addlocalfile` against real files (M9, plan HP12 and S-B15): the path rules, the open that
//! cannot be talked into reading what is not under `local_roots`, and the add that follows it.
//!
//! The trees are real directories with real links, FIFOs and sockets. The race tests swap a
//! directory and a file for a link to a file outside the roots, with real renames, while the
//! files are opened; they hold the one invariant that matters, that no byte of the outside file
//! is ever read, and they run until each side has done a fixed amount of work, not for a fixed
//! time.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TempDir;
use flate2::Compression;
use flate2::write::GzEncoder;
use fusenet::JobId;
use fusenet_config::{ConfigFile, Env};
use fusenet_server::add::local::{LocalNzb, Refused, check, is_under, open};
use fusenet_server::add::{
    AddError, Adder, IntakeError, LocalError, NZB_CAP, RetryPolicy, Wake, Wanted,
};
use fusenet_server::domain::{CategoryName, JobRow, NzoId, PhaseKind, Pp, Priority, Source};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{DataDirLock, Store};

/// An NZB of one file with `segments` articles. `tag` makes its bytes, and so its content, its own.
fn nzb(tag: &str, segments: usize) -> Vec<u8> {
    let parts: String = (1..=segments)
        .map(|n| format!("<segment bytes=\"1000\" number=\"{n}\">{tag}.{n}@x.test</segment>"))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"><head><meta type=\"title\">T {tag}</meta></head>\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} &quot;{tag}.bin&quot; yEnc (1/{segments})\">\
         <groups><group>alt.binaries.test</group></groups><segments>{parts}</segments></file></nzb>\n"
    )
    .into_bytes()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// A directory of real files: `nzb/` (with `sub/deep/`) is the root, `nzb2/` a sibling whose name
/// starts with the root's, and `outside/` is somewhere no root names.
struct Tree {
    _dir: TempDir,
    base: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        let base = dir.path().canonicalize().unwrap();
        for sub in ["nzb/sub/deep", "nzb2", "outside", "data"] {
            std::fs::create_dir_all(base.join(sub)).unwrap();
        }
        Self { _dir: dir, base }
    }

    fn root(&self) -> PathBuf {
        self.base.join("nzb")
    }

    fn roots(&self) -> Vec<PathBuf> {
        vec![self.root()]
    }

    /// Writes `bytes` to `relative` under the tree and says the path.
    fn put(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.base.join(relative);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn link(&self, relative: &str, target: impl AsRef<Path>) -> PathBuf {
        let path = self.base.join(relative);
        symlink(target, &path).unwrap();
        path
    }
}

fn read(opened: LocalNzb) -> (Vec<u8>, PathBuf) {
    let (mut file, shown) = opened.into_parts();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    (bytes, shown)
}

/// `open` on its own thread, so that a path that made it wait would fail the test and not hang it.
fn open_within_a_deadline(roots: &[PathBuf], path: &Path) -> Result<LocalNzb, Refused> {
    let (roots, owned) = (roots.to_vec(), path.to_owned());
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(open(&roots, &owned));
    });
    receive
        .recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("opening {path:?} did not return"))
}

mod path_rules {
    use super::*;

    fn under(path: &str, roots: &[&str]) -> bool {
        let roots: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
        is_under(Path::new(path), &roots)
    }

    #[test]
    fn a_path_is_under_a_root_when_the_root_leads_it_component_by_component() {
        let roots = ["/data/nzb", "/srv/in/"];
        for (path, expected) in [
            ("/data/nzb/a.nzb", true),
            ("/data/nzb/sub/deep/a.nzb", true),
            ("/data/nzb//a.nzb", true),
            ("/data/nzb/./a.nzb", true),
            ("/data/nzb/", true),
            ("/data/nzb", true),
            ("/srv/in/a.nzb", true),
            ("/srv/in", true),
            ("/data/nzb2/a.nzb", false),
            ("/data/nzbx", false),
            ("/data/nz", false),
            ("/data", false),
            ("/data/other/nzb/a.nzb", false),
            ("/srv/inbox/a.nzb", false),
            ("/", false),
            ("", false),
            ("data/nzb/a.nzb", false),
            ("nzb/a.nzb", false),
            ("a.nzb", false),
        ] {
            assert_eq!(under(path, &roots), expected, "{path:?}");
        }
    }

    #[test]
    fn a_dotdot_below_a_root_never_counts_as_being_under_it() {
        let roots = ["/data/nzb"];
        for path in [
            "/data/nzb/..",
            "/data/nzb/../secret",
            "/data/nzb/sub/../../secret",
            "/data/nzb/sub/../a.nzb",
            "/data/nzb/../nzb/a.nzb",
            "/data/nzb/a.nzb/..",
        ] {
            assert!(!under(path, &roots), "{path:?}");
        }
    }

    #[test]
    fn no_root_allows_nothing_and_a_root_of_slash_allows_what_it_leads() {
        assert!(!under("/data/nzb/a.nzb", &[]));
        assert!(under("/anything/a.nzb", &["/"]));
        assert!(!under("/anything/../a.nzb", &["/"]));
    }

    #[test]
    fn any_one_root_of_several_is_enough() {
        let roots = ["/a", "/b/c", "/d"];
        assert!(under("/b/c/x", &roots));
        assert!(under("/d/x", &roots));
        assert!(!under("/b/x", &roots));
    }
}

mod opening {
    use super::*;

    #[test]
    fn a_regular_file_under_a_root_opens_as_its_real_path_and_reads_its_bytes() {
        let tree = Tree::new("local-plain");
        for (relative, bytes) in [
            ("nzb/a.nzb", "top"),
            ("nzb/sub/b.nzb", "sub"),
            ("nzb/sub/deep/c.nzb", "deep"),
            ("nzb/no-extension", "bare"),
        ] {
            let path = tree.put(relative, bytes.as_bytes());
            let (read, shown) = read(open(&tree.roots(), &path).unwrap());
            assert_eq!(read, bytes.as_bytes(), "{relative}");
            assert_eq!(shown, path, "{relative}");
        }
    }

    #[test]
    fn a_root_may_be_written_with_a_slash_a_dotdot_or_as_a_link_to_the_directory() {
        let tree = Tree::new("local-roots");
        let file = tree.put("nzb/sub/a.nzb", b"x");
        let link = tree.link("link-to-root", tree.root());
        let spellings = [
            PathBuf::from(format!("{}/", tree.root().display())),
            tree.root().join("sub/.."),
            link.clone(),
        ];
        for root in spellings {
            let roots = [root.clone()];
            for requested in [file.clone(), link.join("sub/a.nzb")] {
                let (_, shown) = read(open(&roots, &requested).unwrap());
                assert_eq!(shown, file, "root {root:?}, path {requested:?}");
            }
        }
    }

    #[test]
    fn a_root_that_is_a_file_lets_only_that_file_through() {
        let tree = Tree::new("local-file-root");
        let only = tree.put("nzb/only.nzb", b"one");
        let other = tree.put("nzb/other.nzb", b"two");
        let roots = [only.clone()];
        assert_eq!(read(open(&roots, &only).unwrap()).0, b"one");
        assert!(open(&roots, &other).is_err());
    }

    #[test]
    fn several_roots_are_each_a_place_to_read() {
        let tree = Tree::new("local-two-roots");
        let one = tree.put("nzb/a.nzb", b"one");
        let two = tree.put("nzb2/b.nzb", b"two");
        let roots = [tree.root(), tree.base.join("nzb2")];
        assert_eq!(read(open(&roots, &one).unwrap()).0, b"one");
        assert_eq!(read(open(&roots, &two).unwrap()).0, b"two");
        assert!(open(&roots, &tree.put("outside/c.nzb", b"three")).is_err());
    }

    #[test]
    fn a_directory_whose_name_starts_with_the_roots_is_not_under_it() {
        let tree = Tree::new("local-sibling");
        let sibling = tree.put("nzb2/a.nzb", b"sibling");
        let through = tree.link("nzb/to-sibling", tree.base.join("nzb2"));
        assert_eq!(open(&tree.roots(), &sibling).unwrap_err(), Refused);
        assert_eq!(
            open(&tree.roots(), &through.join("a.nzb")).unwrap_err(),
            Refused
        );
    }

    #[test]
    fn a_dotdot_is_decided_by_where_the_path_comes_out() {
        let tree = Tree::new("local-dotdot");
        let inside = tree.put("nzb/sub/b.nzb", b"inside");
        tree.put("outside/secret.nzb", b"secret");
        let root = tree.root();
        for escape in [
            root.join("../outside/secret.nzb"),
            root.join("sub/../../outside/secret.nzb"),
            root.join("sub/deep/../../../outside/secret.nzb"),
        ] {
            assert_eq!(open(&tree.roots(), &escape).unwrap_err(), Refused);
        }
        for stays in [root.join("sub/../sub/b.nzb"), root.join("./sub/./b.nzb")] {
            let (bytes, shown) = read(open(&tree.roots(), &stays).unwrap());
            assert_eq!(bytes, b"inside");
            assert_eq!(shown, inside, "the real path is what is kept");
        }
    }

    /// The canonical path decides, so a link is as good as the file it ends at and no better.
    #[test]
    fn a_link_that_leaves_the_roots_is_refused_and_one_that_stays_opens_as_its_target() {
        let tree = Tree::new("local-links");
        let real = tree.put("nzb/sub/b.nzb", b"inside");
        let secret = tree.put("outside/secret.nzb", b"secret");
        let leave_file = tree.link("nzb/leave.nzb", &secret);
        let leave_dir = tree.link("nzb/leave-dir", tree.base.join("outside"));
        let first = tree.link("nzb/first.nzb", tree.root().join("second.nzb"));
        tree.link("nzb/second.nzb", &secret);
        let dangling = tree.link("nzb/dangling.nzb", tree.base.join("outside/nothing.nzb"));
        let relative_leave = tree.link("nzb/sub/up.nzb", "../../outside/secret.nzb");
        for path in [
            leave_file,
            leave_dir.join("secret.nzb"),
            first,
            dangling,
            relative_leave,
        ] {
            assert_eq!(open(&tree.roots(), &path).unwrap_err(), Refused, "{path:?}");
        }
        let stay_file = tree.link("nzb/stay.nzb", "sub/b.nzb");
        let stay_dir = tree.link("nzb/stay-dir", "sub");
        for path in [stay_file, stay_dir.join("b.nzb")] {
            let (bytes, shown) = read(open(&tree.roots(), &path).unwrap());
            assert_eq!(bytes, b"inside", "{path:?}");
            assert_eq!(shown, real, "{path:?}");
        }
    }

    #[test]
    fn a_fifo_a_socket_and_a_directory_are_refused_and_nothing_waits_on_them() {
        let tree = Tree::new("local-special");
        let fifo = tree.base.join("nzb/pipe.nzb");
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success(), "mkfifo");
        // A socket's path is limited to 107 bytes, so it is bound through the directory's descriptor.
        let directory = File::open(tree.root()).unwrap();
        let socket = UnixListener::bind(format!(
            "/proc/self/fd/{}/socket.nzb",
            directory.as_raw_fd()
        ))
        .unwrap();
        let socket_path = tree.root().join("socket.nzb");
        assert!(socket_path.exists());
        for path in [
            fifo,
            socket_path,
            tree.root().join("sub"),
            tree.root(),
            tree.root().join("sub/deep"),
        ] {
            assert_eq!(
                open_within_a_deadline(&tree.roots(), &path).unwrap_err(),
                Refused,
                "{path:?}"
            );
        }
        drop(socket);
    }

    /// Devices and the files of `/proc` are somewhere no root of a test tree names, directly or
    /// through a link in the tree.
    #[test]
    fn a_device_and_a_file_of_proc_are_refused_whether_they_are_named_or_linked() {
        let tree = Tree::new("local-devices");
        for (name, target) in [
            ("null", "/dev/null"),
            ("zero", "/dev/zero"),
            ("environ", "/proc/self/environ"),
            ("cmdline", "/proc/self/cmdline"),
        ] {
            let link = tree.link(&format!("nzb/{name}.nzb"), target);
            for path in [PathBuf::from(target), link] {
                assert_eq!(
                    open_within_a_deadline(&tree.roots(), &path).unwrap_err(),
                    Refused,
                    "{path:?}"
                );
            }
        }
    }

    /// A root that does name a device does not make it a file to read: the descriptor's own type
    /// is checked.
    #[test]
    fn a_device_under_a_root_is_refused_because_it_is_not_a_regular_file() {
        let roots = [PathBuf::from("/dev")];
        for device in ["/dev/null", "/dev/zero", "/dev/urandom"] {
            assert_eq!(
                open_within_a_deadline(&roots, Path::new(device)).unwrap_err(),
                Refused,
                "{device}"
            );
        }
    }

    #[test]
    fn a_path_nobody_can_use_is_refused() {
        let tree = Tree::new("local-unusable");
        let file = tree.put("nzb/a.nzb", b"x");
        let roots = tree.roots();
        let with_nul = PathBuf::from(format!("{}\0.nzb", file.display()));
        for path in [
            tree.root().join("missing.nzb"),
            tree.root().join("sub/missing/deeper.nzb"),
            PathBuf::new(),
            PathBuf::from("nzb/a.nzb"),
            PathBuf::from("a.nzb"),
            PathBuf::from("./a.nzb"),
            PathBuf::from(format!("{}/", file.display())),
            with_nul,
        ] {
            assert_eq!(open(&roots, &path).unwrap_err(), Refused, "{path:?}");
        }
        assert_eq!(open(&[], &file).unwrap_err(), Refused, "no roots");
        assert_eq!(
            open(&[tree.base.join("not-there")], &file).unwrap_err(),
            Refused,
            "a root that does not exist"
        );
        assert_eq!(
            open(&[PathBuf::from("relative/root")], &file).unwrap_err(),
            Refused,
            "a root that is not absolute"
        );
    }

    #[test]
    fn a_file_the_process_may_not_read_is_refused() {
        let tree = Tree::new("local-unreadable");
        let file = tree.put("nzb/locked.nzb", b"x");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&file).is_ok() {
            eprintln!("skipped: this user reads files whatever their mode");
            return;
        }
        assert_eq!(open(&tree.roots(), &file).unwrap_err(), Refused);
    }

    /// The names of `std::fs` errors differ; the refusal does not.
    #[test]
    fn a_refusal_is_one_value_that_names_no_path() {
        let tree = Tree::new("local-uniform");
        let path = tree.root().join("zz-private-name.nzb");
        let refused = open(&tree.roots(), &path).unwrap_err();
        assert_eq!(format!("{refused}"), "the file may not be read");
        assert_eq!(format!("{refused:?}"), "Refused");
    }
}

mod descriptor {
    use super::*;

    #[test]
    fn a_file_whose_real_path_is_under_a_root_passes() {
        let tree = Tree::new("local-check-in");
        let path = tree.put("nzb/sub/a.nzb", b"x");
        let file = check(File::open(path).unwrap(), &tree.roots()).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 1);
    }

    #[test]
    fn a_file_whose_real_path_is_not_under_a_root_is_refused_however_it_was_reached() {
        let tree = Tree::new("local-check-out");
        let secret = tree.put("outside/secret.nzb", b"secret");
        let sibling = tree.put("nzb2/a.nzb", b"sibling");
        let link = tree.link("nzb/leave.nzb", &secret);
        for path in [secret, sibling, link] {
            let file = File::open(&path).unwrap();
            assert_eq!(check(file, &tree.roots()).unwrap_err(), Refused, "{path:?}");
        }
    }

    /// The open file moves with its directory: it was under the root when it was opened, and it
    /// is not when it is checked, which is what losing the race to a swapped directory looks like.
    #[test]
    fn a_file_opened_under_a_root_whose_directory_then_moves_out_is_refused() {
        let tree = Tree::new("local-check-moved");
        let path = tree.put("nzb/sub/b.nzb", b"inside");
        let file = File::open(&path).unwrap();
        std::fs::rename(tree.base.join("nzb/sub"), tree.base.join("outside/moved")).unwrap();
        assert_eq!(check(file, &tree.roots()).unwrap_err(), Refused);
    }

    #[test]
    fn a_directory_and_a_device_are_not_regular_files_whatever_their_path() {
        let tree = Tree::new("local-check-kinds");
        let directory = File::open(tree.root()).unwrap();
        assert_eq!(check(directory, &tree.roots()).unwrap_err(), Refused);
        let device = File::open("/dev/null").unwrap();
        assert_eq!(
            check(device, &[PathBuf::from("/dev")]).unwrap_err(),
            Refused
        );
    }
}

/// Swaps a name between a real thing and a link that leaves the roots, with real renames, until
/// it is dropped.
struct Swapper {
    stop: Arc<AtomicBool>,
    swaps: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Swapper {
    fn start(mut step: impl FnMut() + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let swaps = Arc::new(AtomicU64::new(0));
        let thread = {
            let (stop, swaps) = (Arc::clone(&stop), Arc::clone(&swaps));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    step();
                    swaps.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        Self {
            stop,
            swaps,
            thread: Some(thread),
        }
    }

    fn swaps(&self) -> u64 {
        self.swaps.load(Ordering::Relaxed)
    }
}

impl Drop for Swapper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens `path` until `attempts` tries and `swaps` swaps have both happened, and says how many of
/// the tries opened a file. A file that opens must be the inside one.
fn hammer(roots: &[PathBuf], path: &Path, inside: &[u8], swapper: &Swapper) -> u64 {
    const ATTEMPTS: u64 = 20_000;
    const SWAPS: u64 = 2_000;
    let started = Instant::now();
    let (mut tried, mut opened) = (0u64, 0u64);
    while tried < ATTEMPTS || swapper.swaps() < SWAPS {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{tried} tries and {} swaps in two minutes",
            swapper.swaps()
        );
        tried += 1;
        if let Ok(found) = open(roots, path) {
            let (bytes, shown) = read(found);
            assert_eq!(
                bytes, inside,
                "the outside file was read through {path:?} (opened {shown:?}) on try {tried}"
            );
            assert!(is_under(&shown, roots), "{shown:?}");
            opened += 1;
        }
    }
    opened
}

mod races {
    use super::*;

    /// The directory the request names is a real one, then a link to the outside, then gone, then
    /// a real one again, while it is opened. Canonicalizing says it is inside; the open may then
    /// walk a different directory, and the real path of the open file is what catches that.
    #[test]
    fn a_directory_swapped_for_a_link_while_it_is_opened_never_gives_the_outside_file() {
        let tree = Tree::new("local-race-dir");
        let inside = nzb("inside", 2);
        tree.put("outside/x.nzb", &nzb("outside", 3));
        std::fs::create_dir_all(tree.base.join("nzb/swap")).unwrap();
        tree.put("nzb/swap/x.nzb", &inside);
        let (real, parked) = (tree.base.join("nzb/swap"), tree.base.join("nzb/parked"));
        let outside = tree.base.join("outside");
        let swapper = Swapper::start(move || {
            std::fs::rename(&real, &parked).unwrap();
            symlink(&outside, &real).unwrap();
            std::fs::remove_file(&real).unwrap();
            std::fs::rename(&parked, &real).unwrap();
        });
        let opened = hammer(
            &tree.roots(),
            &tree.base.join("nzb/swap/x.nzb"),
            &inside,
            &swapper,
        );
        assert!(
            opened > 0,
            "the inside file never opened: nothing was tested"
        );
    }

    /// The file the request names is a real one, then a link to the outside file, atomically, over
    /// and over.
    #[test]
    fn a_file_swapped_for_a_link_while_it_is_opened_never_gives_the_outside_file() {
        let tree = Tree::new("local-race-file");
        let inside = nzb("inside", 2);
        let secret = tree.put("outside/x.nzb", &nzb("outside", 3));
        let path = tree.put("nzb/x.nzb", &inside);
        let (staged_link, staged_file) = (tree.base.join("nzb/.link"), tree.base.join("nzb/.file"));
        let swapped = path.clone();
        let content = inside.clone();
        let swapper = Swapper::start(move || {
            symlink(&secret, &staged_link).unwrap();
            std::fs::rename(&staged_link, &swapped).unwrap();
            std::fs::write(&staged_file, &content).unwrap();
            std::fs::rename(&staged_file, &swapped).unwrap();
        });
        let opened = hammer(&tree.roots(), &path, &inside, &swapper);
        assert!(
            opened > 0,
            "the inside file never opened: nothing was tested"
        );
    }
}

struct Rig {
    tree: Tree,
    store: Store,
    live: Arc<Live>,
    adder: Adder,
}

fn rig(extra: &str) -> Rig {
    let tree = Tree::new("local-adder");
    let (base, root) = (tree.base.display(), tree.root());
    let text = format!(
        "work_dir = \"{base}/incomplete\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
         [downloads]\ncomplete_dir = \"{base}/complete\"\nlocal_roots = [{root:?}]\n{extra}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n"
    );
    let data = tree.base.join("data");
    let env = Env::fixed(Some(data.clone()), None, None);
    let mut file = ConfigFile::create(data.join("config.toml"), env, &text).unwrap();
    file.ensure_keys().unwrap();
    let store = Store::open(DataDirLock::acquire(&data).unwrap()).unwrap();
    let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
    let adder = Adder::with_policy(
        store.clone(),
        Arc::clone(&live),
        Wake::new(),
        RetryPolicy { waits: Vec::new() },
    );
    Rig {
        tree,
        store,
        live,
        adder,
    }
}

impl Rig {
    async fn local(&self, path: &Path, wanted: &Wanted) -> Result<NzoId, LocalError> {
        self.adder.local(&self.live.snapshot(), path, wanted).await
    }

    async fn row(&self, id: &NzoId) -> JobRow {
        self.store.job(id).await.unwrap().unwrap()
    }

    fn jobs(&self) -> i64 {
        let conn = rusqlite::Connection::open(self.tree.base.join("data/fusenet.db")).unwrap();
        conn.query_row("SELECT count(*) FROM job", [], |row| row.get(0))
            .unwrap()
    }
}

mod adding {
    use super::*;

    #[tokio::test]
    async fn a_local_file_is_a_waiting_job_that_names_its_real_path_and_the_file_stays_as_it_was() {
        let rig = rig("");
        let bytes = nzb("show", 2);
        let path = rig.tree.put("nzb/sub/Show.S01E01.720p.nzb", &bytes);
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let id = rig.local(&path, &Wanted::default()).await.unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.kind(), PhaseKind::Waiting);
        assert_eq!(row.name, "Show.S01E01.720p");
        assert_eq!(row.category, CategoryName::none());
        assert_eq!(row.source, Source::Local { path: path.clone() });
        assert_eq!((row.bytes_total, row.files_total), (2000, 1));
        let stored = rig.store.nzb_path(&JobId::from_nzb_bytes(&bytes));
        assert_eq!(std::fs::read(stored).unwrap(), bytes);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "the file is still there"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before,
            "and was not touched"
        );
    }

    #[tokio::test]
    async fn the_source_is_the_real_path_and_the_name_is_the_one_that_was_asked_for() {
        let rig = rig("");
        let target = rig.tree.put("nzb/sub/Real.Name.nzb", &nzb("link", 2));
        let link = rig.tree.link("nzb/Linked.Name.nzb", &target);
        let id = rig.local(&link, &Wanted::default()).await.unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.source, Source::Local { path: target });
        assert_eq!(row.name, "Linked.Name");
    }

    #[tokio::test]
    async fn the_parameters_of_an_upload_decide_the_name_category_priority_pp_and_passwords() {
        let rig = rig("");
        let path = rig.tree.put("nzb/a.nzb", &nzb("params", 2));
        let id = rig
            .local(
                &path,
                &Wanted {
                    script: None,
                    nzbname: Some("Given.Name".into()),
                    cat: Some("TV".into()),
                    priority: Some(1),
                    pp: Some(1),
                    password: Some("hunter2".into()),
                },
            )
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.name, "Given.Name");
        assert_eq!(row.category, CategoryName::new("tv").unwrap());
        assert_eq!(row.priority, Priority::High);
        assert_eq!(row.pp, Pp::Repair);
        assert_eq!(row.passwords, ["hunter2"]);
    }

    #[tokio::test]
    async fn a_gzip_file_is_taken_as_an_upload_is() {
        let rig = rig("");
        let bytes = nzb("zipped", 2);
        let path = rig.tree.put("nzb/zipped.nzb.gz", &gzip(&bytes));
        let id = rig.local(&path, &Wanted::default()).await.unwrap();
        assert_eq!(rig.row(&id).await.name, "zipped");
        let stored = rig.store.nzb_path(&JobId::from_nzb_bytes(&bytes));
        assert_eq!(std::fs::read(stored).unwrap(), bytes, "unzipped");
    }

    #[tokio::test]
    async fn a_file_over_the_cap_is_too_large_plain_or_zipped_and_adds_nothing() {
        let rig = rig("");
        let plain = rig.tree.base.join("nzb/big.nzb");
        let file = File::create(&plain).unwrap();
        file.set_len(NZB_CAP as u64 + 1).unwrap();
        drop(file);
        let zipped = rig
            .tree
            .put("nzb/big.nzb.gz", &gzip(&vec![b' '; NZB_CAP + 1]));
        for path in [plain, zipped] {
            let error = rig.local(&path, &Wanted::default()).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    LocalError::Add(AddError::Invalid(IntakeError::TooLarge))
                ),
                "{path:?}: {error:?}"
            );
        }
        assert_eq!(rig.jobs(), 0);
    }

    #[tokio::test]
    async fn a_file_that_is_no_nzb_is_the_adds_own_invalid_after_the_checks_pass() {
        let rig = rig("");
        let text = rig.tree.put("nzb/readme.txt", b"not an nzb");
        let empty = rig.tree.put("nzb/empty.nzb", b"");
        for path in [text, empty] {
            let error = rig.local(&path, &Wanted::default()).await.unwrap_err();
            assert!(
                matches!(error, LocalError::Add(AddError::Invalid(_))),
                "{path:?}: {error:?}"
            );
        }
        assert_eq!(rig.jobs(), 0);
    }

    #[tokio::test]
    async fn a_path_that_may_not_be_read_adds_nothing_and_every_reason_is_the_same_error() {
        let rig = rig("");
        let secret = rig.tree.put("outside/secret.nzb", &nzb("secret", 2));
        let leave = rig.tree.link("nzb/leave.nzb", &secret);
        for path in [
            secret,
            leave,
            rig.tree.root().join("missing.nzb"),
            rig.tree.root(),
            PathBuf::from("relative.nzb"),
            PathBuf::from("/dev/null"),
        ] {
            let error = rig.local(&path, &Wanted::default()).await.unwrap_err();
            assert!(matches!(error, LocalError::Refused), "{path:?}: {error:?}");
        }
        assert_eq!(rig.jobs(), 0);
    }

    #[tokio::test]
    async fn without_local_roots_every_path_is_refused() {
        let rig = rig("");
        let path = rig.tree.put("nzb/a.nzb", &nzb("none", 2));
        let bare = tempdir_without_roots();
        let adder = Adder::with_policy(
            bare.store.clone(),
            Arc::clone(&bare.live),
            Wake::new(),
            RetryPolicy { waits: Vec::new() },
        );
        let error = adder
            .local(&bare.live.snapshot(), &path, &Wanted::default())
            .await
            .unwrap_err();
        assert!(matches!(error, LocalError::Refused), "{error:?}");
        assert_eq!(rig.jobs(), 0);
    }

    struct Bare {
        _dir: TempDir,
        store: Store,
        live: Arc<Live>,
    }

    fn tempdir_without_roots() -> Bare {
        let dir = TempDir::new("local-bare");
        let root = dir.path().display();
        let text = format!(
            "work_dir = \"{root}/incomplete\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
             [downloads]\ncomplete_dir = \"{root}/complete\"\n"
        );
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        Bare {
            _dir: dir,
            store,
            live,
        }
    }
}
