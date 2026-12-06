//! The one writer of `config.toml` and `secrets.toml` (HP22 of `docs/web-server/plan.md`).
//!
//! Every change to the settings file goes through [`ConfigWriter::run`]: the UI's edits, key
//! generation, `fusenet auth`, a reload. The writer owns the [`ConfigFile`], so two edits cannot
//! each build on a stale read and lose each other's change, and it applies each result to
//! [`Live`] before the caller hears that it worked.
//!
//! ```text
//!   task ──run(f)──► channel ──► config-writer thread ──► f(&mut ConfigFile)   (fsync, rename)
//!                                       │                  Live::apply(&file)  (snapshot, engine)
//!   task ◄─────────── result ───────────┘
//!   task: a key or the password changed ──► end every session, remember the digest
//! ```
//!
//! The thread is not a runtime thread: writing a file, syncing it and its directory block.

use std::io;
use std::sync::Arc;

use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{ConfigError, ConfigFile, Secret, SecretHome, WebSecret, WriteError};
use tokio::sync::{mpsc, oneshot};

use crate::settings::{Applied, Live};
use crate::store::{MetaKey, Store, StoreError};

/// Why a change to the settings did not happen, or did not finish.
#[derive(Debug, thiserror::Error)]
pub enum ConfigWriterError {
    /// The file was not written: the edit was refused, or the file cannot be replaced.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The file was written and is valid, but the server could not take it up, so the old
    /// settings still run. An environment variable it names is not set, say.
    #[error("the settings were saved, but the server cannot use them: {0}")]
    Apply(#[source] ConfigError),
    /// Ending the sessions after a key or the password changed failed.
    #[error("the settings were saved, but the sessions could not be ended: {0}")]
    Sessions(#[source] StoreError),
    /// The writer thread is gone.
    #[error("the config writer has stopped")]
    Stopped,
}

type Job = Box<dyn FnOnce(&mut ConfigFile, &Live) + Send>;

/// A handle to the writer. Cloning shares it; the thread ends when the last handle is dropped.
#[derive(Clone)]
pub struct ConfigWriter {
    jobs: mpsc::Sender<Job>,
    live: Arc<Live>,
    store: Store,
}

impl std::fmt::Debug for ConfigWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigWriter").finish_non_exhaustive()
    }
}

impl ConfigWriter {
    /// Starts the writer thread on `file`, applying what it writes to `live`.
    pub fn spawn(file: ConfigFile, live: Arc<Live>, store: Store) -> io::Result<Self> {
        let (jobs, mut inbox) = mpsc::channel::<Job>(64);
        let thread_live = Arc::clone(&live);
        std::thread::Builder::new()
            .name("config-writer".into())
            .spawn(move || {
                let mut file = file;
                while let Some(job) = inbox.blocking_recv() {
                    job(&mut file, &thread_live);
                }
            })?;
        Ok(Self { jobs, live, store })
    }

    /// Runs `change` on the file, alone, then applies the file to the live settings. `change`
    /// may edit, store secrets, reload: whatever `ConfigFile` allows. If it fails, nothing was
    /// replaced (the file's own rules), and the live settings are read again anyway, in case a
    /// failure left one of its two files written.
    pub async fn run<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut ConfigFile) -> Result<T, WriteError> + Send + 'static,
    ) -> Result<T, ConfigWriterError> {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |file, live| {
            let written = change(file);
            let applied = live.apply(file);
            let _ = reply.send(match (written, applied) {
                (Err(error), _) => Err(ConfigWriterError::Write(error)),
                (Ok(_), Err(error)) => Err(ConfigWriterError::Apply(error)),
                (Ok(value), Ok(applied)) => Ok((value, applied)),
            });
        });
        self.jobs
            .send(job)
            .await
            .map_err(|_| ConfigWriterError::Stopped)?;
        let (value, applied) = answer.await.map_err(|_| ConfigWriterError::Stopped)??;
        self.follow_up(applied).await?;
        Ok(value)
    }

    /// Reads the file on the writer's thread, between edits, and applies nothing. What a page
    /// shows of the file as the writer has it, such as whether it changed on disk, comes from here.
    pub async fn inspect<T: Send + 'static>(
        &self,
        read: impl FnOnce(&ConfigFile) -> T + Send + 'static,
    ) -> Result<T, ConfigWriterError> {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |file, _| {
            let _ = reply.send(read(file));
        });
        self.jobs
            .send(job)
            .await
            .map_err(|_| ConfigWriterError::Stopped)?;
        answer.await.map_err(|_| ConfigWriterError::Stopped)
    }

    /// Whether `config.toml` was changed by someone else since the writer read it, so that every
    /// edit is refused until a reload. A file that cannot be looked at is not called changed.
    pub async fn changed_on_disk(&self) -> bool {
        self.inspect(|file| matches!(file.check_unchanged(), Err(WriteError::Changed { .. })))
            .await
            .unwrap_or(false)
    }

    /// Edits the settings document, keeping its comments and order. The result is checked by
    /// `Settings::parse` before it is written.
    pub async fn edit(
        &self,
        change: impl FnOnce(&mut DocumentMut) + Send + 'static,
    ) -> Result<(), ConfigWriterError> {
        self.run(move |file| file.edit(change)).await
    }

    /// Stores new `[web]` secrets where their sources let them go.
    pub async fn store_secrets(
        &self,
        items: Vec<(WebSecret, Secret)>,
    ) -> Result<Vec<(WebSecret, SecretHome)>, ConfigWriterError> {
        self.run(move |file| file.store_secrets(items)).await
    }

    /// Reads both files again. The way to take up a change someone made by hand, and to write
    /// again after one.
    pub async fn reload(&self) -> Result<(), ConfigWriterError> {
        self.run(|file| file.reload().map_err(WriteError::Read))
            .await
    }

    /// What a changed file asks of the rest of the server.
    async fn follow_up(&self, applied: Applied) -> Result<(), ConfigWriterError> {
        if applied.engine_started {
            tracing::info!("the first news server was saved: the engine is running");
        }
        if applied.credentials_changed {
            self.end_sessions().await?;
        }
        Ok(())
    }

    /// Ends every session and remembers the digest of the credentials that ended them. Called
    /// when a key or the password changed, and at start when the digest differs from the last
    /// run's.
    pub async fn end_sessions(&self) -> Result<(), ConfigWriterError> {
        let ended = self
            .store
            .delete_sessions()
            .await
            .map_err(ConfigWriterError::Sessions)?;
        self.store
            .set_meta(
                MetaKey::CredentialsDigest,
                self.live.snapshot().credentials_digest().to_vec(),
            )
            .await
            .map_err(ConfigWriterError::Sessions)?;
        tracing::info!(ended, "a key or the password changed: every session ended");
        Ok(())
    }
}
