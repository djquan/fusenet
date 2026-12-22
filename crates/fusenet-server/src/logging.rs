//! Where `fusenet serve` writes its log: stderr and `<data_dir>/logs/fusenet.log`, every line
//! through the [`Redactor`] (HP21).
//!
//! The one line that must not be redacted, the setup token's, goes through [`Logs::announce`]:
//! straight to stdout and the file, never through the subscriber. It starts with
//! [`SETUP_TOKEN_LINE`], which is how `showlog` finds it to leave it out.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

use crate::redact::Redactor;

/// The log file's name in `<data_dir>/logs/`.
pub const LOG_FILE: &str = "fusenet.log";
/// A log file this big is moved to `fusenet.log.1`, when the server starts and before the next
/// line while it runs.
const ROTATE_AT: u64 = 10 * 1024 * 1024;
/// What the line that shows the setup token starts with, and the token follows.
pub const SETUP_TOKEN_LINE: &str = "fusenet: setup token: ";

/// The log's destinations. Cloning shares them.
#[derive(Debug, Clone)]
pub struct Logs {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    redactor: Redactor,
    file: Mutex<Option<Attached>>,
}

/// The log file the server appends to, and where it is.
#[derive(Debug)]
struct Attached {
    file: File,
    path: PathBuf,
}

impl Logs {
    /// A log that writes to stderr only, until [`attach_file`](Self::attach_file).
    pub fn new(redactor: Redactor) -> Self {
        Self {
            inner: Arc::new(Inner {
                redactor,
                file: Mutex::new(None),
            }),
        }
    }

    /// Starts the global subscriber, writing through this log. Everything at `level` or above
    /// is kept. Does nothing if a subscriber is installed already, as in a test that starts the
    /// server twice in one process.
    pub fn install(&self, level: Level) {
        let _ = tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .with_writer(self.clone())
            .try_init();
    }

    fn file(&self) -> MutexGuard<'_, Option<Attached>> {
        self.inner
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens `<data_dir>/logs/fusenet.log` for appending, with the directory 0700 and the file
    /// 0600, and from then on writes to it too. A file of 10 MiB or more is moved aside first.
    pub fn attach_file(&self, data_dir: &Path) -> io::Result<PathBuf> {
        let dir = data_dir.join("logs");
        create_private_dir(&dir)?;
        let path = dir.join(LOG_FILE);
        let file = open(&path)?;
        *self.file() = Some(Attached {
            file,
            path: path.clone(),
        });
        Ok(path)
    }

    /// Where the log file is, once it is attached.
    pub fn path(&self) -> Option<PathBuf> {
        self.file().as_ref().map(|attached| attached.path.clone())
    }

    /// The end of the log file, at most `max` bytes of it, starting at the beginning of a line:
    /// the whole file when it is no longer than that. A file is never read from its start to
    /// find its end. `None` when no file is attached or it is gone.
    pub fn tail(&self, max: usize) -> io::Result<Option<String>> {
        let Some(path) = self.path() else {
            return Ok(None);
        };
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let max = u64::try_from(max).unwrap_or(u64::MAX);
        let start = file.metadata()?.len().saturating_sub(max);
        // The byte before the start says whether the start is the start of a line.
        let from = start.saturating_sub(1);
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
        let begin = match (start, bytes.first()) {
            (0, _) | (_, Some(b'\n')) => usize::from(start > 0),
            _ => bytes
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |newline| newline + 1),
        };
        Ok(Some(String::from_utf8_lossy(&bytes[begin..]).into_owned()))
    }

    /// Empties the log file and removes every `fusenet.log.<n>` beside it, which is what 4.5.4's
    /// `purge_log_files` comes to for a log that keeps one file aside. The file is emptied
    /// through the handle the server writes to, which appends: a line written meanwhile goes after
    /// the last byte, which is the first, and not after a hole. A link in the directory is removed
    /// and never followed, and nothing but those files is touched. With no file attached it does
    /// nothing.
    pub fn purge(&self) -> io::Result<()> {
        let dir = {
            let mut attached = self.file();
            let Some(attached) = attached.as_mut() else {
                return Ok(());
            };
            attached.file.set_len(0)?;
            attached.path.parent().map(Path::to_owned)
        };
        match dir {
            Some(dir) => remove_rolled_over(&dir),
            None => Ok(()),
        }
    }

    /// Writes `line` to stdout and to the log file exactly as it is: no redaction, no
    /// timestamp. For the setup token, which a person must be able to read.
    pub fn announce(&self, line: &str) {
        let mut text = line.to_owned();
        text.push('\n');
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
        if let Some(attached) = self.file().as_mut() {
            attached.write(text.as_bytes());
        }
    }
}

impl Attached {
    /// Appends `bytes`, after moving a file that has grown to [`ROTATE_AT`] aside. A file that
    /// cannot be moved or opened again is written to as it is.
    fn write(&mut self, bytes: &[u8]) {
        if self
            .file
            .metadata()
            .is_ok_and(|meta| meta.len() >= ROTATE_AT)
            && let Ok(file) = open(&self.path)
        {
            self.file = file;
        }
        let _ = self.file.write_all(bytes);
    }
}

/// Opens the log file at `path` for appending, private to its owner, after moving it to
/// `fusenet.log.1` when it is [`ROTATE_AT`] or bigger.
fn open(path: &Path) -> io::Result<File> {
    if fs::metadata(path).is_ok_and(|meta| meta.len() >= ROTATE_AT) {
        fs::rename(path, path.with_file_name(format!("{LOG_FILE}.1")))?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Removes `fusenet.log.<digits>` files and links in `dir`, whatever else is there, and says the
/// first thing that went wrong after trying them all.
fn remove_rolled_over(dir: &Path) -> io::Result<()> {
    let mut first = Ok(());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let rolled = name
            .to_str()
            .and_then(|name| name.strip_prefix(LOG_FILE))
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
        let kind = entry.file_type()?;
        if rolled && (kind.is_file() || kind.is_symlink()) {
            // `remove_file` unlinks a link and leaves what it points at.
            if let Err(error) = fs::remove_file(entry.path()) {
                first = first.and(Err(error));
            }
        }
    }
    first
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// One event, which the subscriber hands over whole.
pub struct LineWriter {
    logs: Logs,
}

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let text = one_line(&self.logs.inner.redactor.redact(&text));
        let _ = io::stderr().lock().write_all(text.as_bytes());
        if let Some(attached) = self.logs.file().as_mut() {
            attached.write(text.as_bytes());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An event as one line: a line break or another control character in it, which only a text from
/// outside has, is written as an escape, so that no name of a show or a release can put a line of
/// its own into the log or send a terminal a command.
fn one_line(event: &str) -> String {
    let mut line = String::with_capacity(event.len());
    for c in event.strip_suffix('\n').unwrap_or(event).chars() {
        if c.is_control() {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line.push('\n');
    line
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = LineWriter;

    fn make_writer(&'a self) -> LineWriter {
        LineWriter { logs: self.clone() }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::store::testing::TempDir;

    #[test]
    fn the_log_file_is_private_in_a_private_directory_and_is_appended_to() {
        let dir = TempDir::new("logs");
        let logs = Logs::new(Redactor::new());
        let path = logs.attach_file(dir.path()).unwrap();
        assert_eq!(path, dir.path().join("logs").join(LOG_FILE));
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
        logs.announce("first");
        let again = Logs::new(Redactor::new());
        again.attach_file(dir.path()).unwrap();
        again.announce("second");
        assert_eq!(fs::read_to_string(&path).unwrap(), "first\nsecond\n");
    }

    #[test]
    fn an_event_is_redacted_on_its_way_to_the_file_and_an_announcement_is_not() {
        let dir = TempDir::new("logs-redact");
        let redactor = Redactor::new();
        redactor.replace(["thesecretvalue"]);
        let logs = Logs::new(redactor);
        let path = logs.attach_file(dir.path()).unwrap();
        let mut writer = logs.make_writer();
        writer
            .write_all(b"INFO request GET /api?apikey=abc thesecretvalue\n")
            .unwrap();
        logs.announce("setup token: thesecretvalue");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "INFO request GET /api?apikey=*** ***\nsetup token: thesecretvalue\n"
        );
    }

    #[test]
    fn a_name_from_outside_cannot_begin_a_line_of_its_own() {
        let dir = TempDir::new("logs-forged");
        let logs = Logs::new(Redactor::new());
        let path = logs.attach_file(dir.path()).unwrap();
        let name = "Show\r\n2026-01-01T00:00:00Z  INFO forged\u{1b}[2J\u{85}é";
        let event = format!("WARN not read show={name}\n");
        logs.make_writer().write_all(event.as_bytes()).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "WARN not read show=Show\\r\\n2026-01-01T00:00:00Z  INFO forged\\u{1b}[2J\\u{85}é\n"
        );
    }

    #[test]
    fn a_large_log_is_moved_aside_when_the_server_starts() {
        let dir = TempDir::new("logs-rotate");
        let logs_dir = dir.path().join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        let big = File::create(logs_dir.join(LOG_FILE)).unwrap();
        big.set_len(ROTATE_AT).unwrap();
        let logs = Logs::new(Redactor::new());
        let path = logs.attach_file(dir.path()).unwrap();
        logs.announce("fresh");
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        assert_eq!(
            fs::metadata(logs_dir.join("fusenet.log.1")).unwrap().len(),
            ROTATE_AT
        );
    }

    #[test]
    fn a_log_that_grows_to_its_size_while_the_server_runs_is_moved_aside_before_the_next_line() {
        let dir = TempDir::new("logs-grow");
        let logs = Logs::new(Redactor::new());
        let path = logs.attach_file(dir.path()).unwrap();
        logs.make_writer().write_all(b"first\n").unwrap();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(ROTATE_AT)
            .unwrap();
        logs.make_writer().write_all(b"next\n").unwrap();
        logs.announce("then");
        let text = fs::read(&path).unwrap();
        assert!(
            text == b"next\nthen\n",
            "the file holds {} bytes, from {:?}",
            text.len(),
            String::from_utf8_lossy(&text[..text.len().min(16)])
        );
        let aside = dir.path().join("logs").join("fusenet.log.1");
        assert_eq!(fs::metadata(&aside).unwrap().len(), ROTATE_AT);
        assert!(fs::read(&aside).unwrap().starts_with(b"first\n"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
