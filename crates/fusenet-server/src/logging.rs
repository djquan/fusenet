//! Where `fusenet serve` writes its log: stderr and `<data_dir>/logs/fusenet.log`, every line
//! through the [`Redactor`] (HP21).
//!
//! The one line that must not be redacted, the setup token's, goes through [`Logs::announce`]:
//! straight to stdout and the file, never through the subscriber.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

use crate::redact::Redactor;

/// The log file's name in `<data_dir>/logs/`.
pub const LOG_FILE: &str = "fusenet.log";
/// A log file this big is moved to `fusenet.log.1` when the server starts.
const ROTATE_AT: u64 = 10 * 1024 * 1024;

/// The log's destinations. Cloning shares them.
#[derive(Debug, Clone)]
pub struct Logs {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    redactor: Redactor,
    file: Mutex<Option<File>>,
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

    fn file(&self) -> MutexGuard<'_, Option<File>> {
        self.inner
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens `<data_dir>/logs/fusenet.log` for appending, with the directory 0700 and the file
    /// 0600, and from then on writes to it too. A file over 10 MiB is moved aside first.
    pub fn attach_file(&self, data_dir: &Path) -> io::Result<PathBuf> {
        let dir = data_dir.join("logs");
        create_private_dir(&dir)?;
        let path = dir.join(LOG_FILE);
        if fs::metadata(&path).is_ok_and(|meta| meta.len() >= ROTATE_AT) {
            fs::rename(&path, dir.join(format!("{LOG_FILE}.1")))?;
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        *self.file() = Some(file);
        Ok(path)
    }

    /// Writes `line` to stdout and to the log file exactly as it is: no redaction, no
    /// timestamp. For the setup token, which a person must be able to read.
    pub fn announce(&self, line: &str) {
        let mut text = line.to_owned();
        text.push('\n');
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
        if let Some(file) = self.file().as_mut() {
            let _ = file.write_all(text.as_bytes());
        }
    }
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
        let text = self.logs.inner.redactor.redact(&text);
        let _ = io::stderr().lock().write_all(text.as_bytes());
        if let Some(file) = self.logs.file().as_mut() {
            let _ = file.write_all(text.as_bytes());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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
}
