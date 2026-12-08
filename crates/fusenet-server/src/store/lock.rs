use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use super::files;

/// The lock file's name inside the data directory.
pub const LOCK_FILE: &str = "fusenet.lock";

/// The file a server holds a shared lock on for as long as it runs, and that [`lock_holder`] tries
/// an exclusive lock on to see whether one does. Only a look ever locks it exclusively, and only
/// for a moment, so a server that starts during a look waits that moment out. A look at
/// [`LOCK_FILE`] itself would conflict with the exclusive lock a starting server tries, and refuse
/// it the data directory.
pub const RUNNING_FILE: &str = "fusenet.running";

/// How much of the lock file is read: a pid and an address are a few dozen bytes.
const LOCK_TEXT_LIMIT: u64 = 256;

/// An exclusive lock on a data directory, held until it is dropped or the process ends.
///
/// Two servers on one data directory would both dispatch, and the second would mark the first's
/// running job failed. The lock is an `flock` on `<data_dir>/fusenet.lock`, so the kernel drops it
/// when the holder dies, whatever way it dies.
#[derive(Debug)]
pub struct DataDirLock {
    _file: std::fs::File,
    _running: std::fs::File,
    data_dir: PathBuf,
}

/// Why a data directory could not be locked.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another process holds the lock.
    #[error(
        "another fusenet{} is using the data directory {}; stop it, or give this one another data_dir",
        holder(*.pid),
        .dir.display()
    )]
    Held {
        /// The data directory.
        dir: PathBuf,
        /// The holder's process id, when its lock file says one.
        pid: Option<u32>,
    },
    /// The directory or its lock file could not be created, opened or written.
    #[error("cannot lock the data directory {}: {source}", .dir.display())]
    Io {
        /// The data directory.
        dir: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
}

fn holder(pid: Option<u32>) -> String {
    pid.map_or_else(String::new, |pid| format!(" (pid {pid})"))
}

impl DataDirLock {
    /// Locks `data_dir`, creating it (mode 0700) if it is missing, and writes this process's id
    /// into the lock file so the next opener can name the holder.
    ///
    /// The id is best effort: a holder that locked a moment ago may not have written it yet, and
    /// then the error names no pid. Once it holds the directory it takes its shared lock on
    /// [`RUNNING_FILE`], waiting while a look holds that file.
    pub fn acquire(data_dir: &Path) -> Result<Self, LockError> {
        let io_error = |source| LockError::Io {
            dir: data_dir.to_owned(),
            source,
        };
        files::create_dir_private(data_dir).map_err(io_error)?;
        let mut file = files::private(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )
        .open(data_dir.join(LOCK_FILE))
        .map_err(io_error)?;

        match fs4::FileExt::try_lock(&file) {
            Ok(()) => {}
            Err(fs4::TryLockError::WouldBlock) => {
                return Err(LockError::Held {
                    dir: data_dir.to_owned(),
                    pid: read_pid(&mut file),
                });
            }
            Err(fs4::TryLockError::Error(source)) => return Err(io_error(source)),
        }

        write_pid(&mut file).map_err(io_error)?;
        let running = files::private(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )
        .open(data_dir.join(RUNNING_FILE))
        .map_err(io_error)?;
        fs4::FileExt::lock_shared(&running).map_err(io_error)?;
        Ok(Self {
            _file: file,
            _running: running,
            data_dir: data_dir.to_owned(),
        })
    }

    /// The directory this lock covers.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// Writes where the server that holds `data_dir` listens, on the line after its pid, so that
/// `fusenet auth` can ask the server it means when the file names another address, or none.
/// The server that took the lock calls it once it has bound its listener.
pub fn record_listen(data_dir: &Path, address: SocketAddr) -> io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .open(data_dir.join(LOCK_FILE))?;
    let text = format!("{}\n{address}\n", std::process::id());
    file.write_all_at(text.as_bytes(), 0)?;
    file.set_len(text.len() as u64)
}

/// Where the server that holds `data_dir` says it listens: the address on the second line of its
/// lock file, when the process on the first line is alive. A server that died leaves its file
/// behind, and its address may be another program's now.
pub fn recorded_listen(data_dir: &Path) -> Option<SocketAddr> {
    let mut text = String::new();
    std::fs::File::open(data_dir.join(LOCK_FILE))
        .ok()?
        .take(LOCK_TEXT_LIMIT)
        .read_to_string(&mut text)
        .ok()?;
    let mut lines = text.lines();
    let pid: u32 = lines.next()?.trim().parse().ok()?;
    if !Path::new("/proc").join(pid.to_string()).exists() {
        return None;
    }
    lines.next()?.trim().parse().ok()
}

/// Who holds a data directory's lock, as another process finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// No process holds it, so no server runs on this data directory.
    Nobody,
    /// The server that holds it listens here.
    Listening(SocketAddr),
    /// A process holds it and has not recorded where it listens: one that is starting, one
    /// whose record failed, or one built before servers recorded it.
    Starting,
}

/// Who holds `data_dir`'s lock. The kernel's lock is the only sure sign that a server runs: a
/// pid in the file may be another process's by now, and a port may be another program's.
///
/// It locks [`RUNNING_FILE`] exclusively for a moment: granted, no server runs. A server that
/// starts in that moment waits for it, and is not refused. The file is opened for writing because
/// an exclusive lock on NFS needs it.
pub fn lock_holder(data_dir: &Path) -> io::Result<Holder> {
    let running = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(data_dir.join(RUNNING_FILE))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Holder::Nobody),
        Err(error) => return Err(error),
    };
    match fs4::FileExt::try_lock(&running) {
        Ok(()) => return Ok(Holder::Nobody),
        Err(fs4::TryLockError::WouldBlock) => {}
        Err(fs4::TryLockError::Error(error)) => return Err(error),
    }
    let mut text = String::new();
    std::fs::File::open(data_dir.join(LOCK_FILE))?
        .take(LOCK_TEXT_LIMIT)
        .read_to_string(&mut text)?;
    Ok(text
        .lines()
        .nth(1)
        .and_then(|line| line.trim().parse().ok())
        .map_or(Holder::Starting, Holder::Listening))
}

fn write_pid(file: &mut std::fs::File) -> io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(format!("{}\n", std::process::id()).as_bytes())
}

fn read_pid(file: &mut std::fs::File) -> Option<u32> {
    let mut text = String::new();
    file.seek(SeekFrom::Start(0)).ok()?;
    file.take(LOCK_TEXT_LIMIT).read_to_string(&mut text).ok()?;
    text.lines().next()?.trim().parse().ok()
}
