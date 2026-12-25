use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use tokio::sync::{Semaphore, oneshot};

use super::{BUSY_TIMEOUT, CACHE_SIZE, StoreError};

/// A fixed set of read-only connections. A read waits for a permit in the async world, so a burst
/// of readers queues as tasks and never as blocked threads, then runs on a blocking thread with
/// the connection it took.
pub(super) struct Readers {
    permits: Arc<Semaphore>,
    idle: Arc<Mutex<Vec<Connection>>>,
    #[cfg(test)]
    pub(super) after_read: Arc<Mutex<Option<AfterRead>>>,
}

/// What a unit test runs on the reading thread after each read, before its caller goes on: the
/// moment between two reads of one answer, where another task's write can land.
#[cfg(test)]
pub(crate) type AfterRead = Box<dyn FnMut() + Send>;

/// A connection out of the pool. It goes back when this drops, a panic in the read included.
struct Checkout {
    conn: Option<Connection>,
    idle: Arc<Mutex<Vec<Connection>>>,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.idle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(conn);
        }
    }
}

impl Readers {
    pub(super) fn open(db: &Path, count: usize) -> Result<Self, StoreError> {
        let mut conns = Vec::with_capacity(count);
        for _ in 0..count {
            let conn = Connection::open_with_flags(
                db,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT))?;
            conn.pragma_update(None, "cache_size", CACHE_SIZE)?;
            super::library::register_score(&conn)?;
            conns.push(conn);
        }
        Ok(Self {
            permits: Arc::new(Semaphore::new(count)),
            idle: Arc::new(Mutex::new(conns)),
            #[cfg(test)]
            after_read: Arc::default(),
        })
    }

    /// Runs `read` on a blocking thread with a free connection.
    pub(super) async fn read<T, F>(&self, read: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let (answer, answered) = oneshot::channel();
        self.run(Box::new(move |conn| {
            let _ = answer.send(read(conn));
        }))
        .await?;
        answered.await.map_err(|_| StoreError::Closed)?
    }

    /// The part of [`read`](Self::read) that is the same for each of the store's hundred reads, and
    /// so is in the program once: a task of its own type for each would be 0.4 MB of code.
    async fn run(&self, read: Box<dyn FnOnce(&Connection) + Send>) -> Result<(), StoreError> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| StoreError::Closed)?;
        let idle = Arc::clone(&self.idle);
        #[cfg(test)]
        let after_read = Arc::clone(&self.after_read);
        tokio::task::spawn_blocking(move || {
            let conn = idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
            let checkout = Checkout { conn, idle };
            if let Some(conn) = &checkout.conn {
                read(conn);
            }
            drop(checkout);
            drop(permit);
            #[cfg(test)]
            if let Some(hook) = after_read
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
            {
                hook();
            }
        })
        .await
        .map_err(|_| StoreError::Closed)
    }
}
