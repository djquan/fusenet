//! The server's state on disk: the data-directory lock, and the SQLite store beside the NZB
//! files it owns.

mod files;
mod lock;

pub use lock::{DataDirLock, LOCK_FILE, LockError};
