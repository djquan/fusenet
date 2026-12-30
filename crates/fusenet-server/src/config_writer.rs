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
use fusenet_config::{
    ConfigError, ConfigFile, Secret, SecretHome, WebSecret, WriteError, generate_key,
};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::admin::Key;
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
    /// The new notification audience could not be recorded. The old settings stay live.
    #[error("the settings were saved, but notifications could not be updated: {0}")]
    Notifications(#[source] StoreError),
    /// Ending the sessions after a key or the password changed failed.
    #[error("the settings were saved, but the sessions could not be ended: {0}")]
    Sessions(#[source] StoreError),
    /// A new key was stored, and another source of that key takes precedence over where it went,
    /// so the key stored is not the key in use.
    #[error(
        "`{key}` was saved, but another source of it takes precedence, so it is not the key in use"
    )]
    Shadowed {
        /// The key.
        key: &'static str,
    },
    /// The writer thread is gone.
    #[error("the config writer has stopped")]
    Stopped,
}

impl ConfigWriterError {
    /// Whether a reload refused a file that names a secret whose source gives nothing. Its
    /// sentence says what to do, so a page shows it as it is.
    pub fn is_not_reloaded(&self) -> bool {
        matches!(self, Self::Write(WriteError::NotReloaded(_)))
    }
}

type Job = Box<dyn FnOnce(&mut ConfigFile, &Live) + Send>;

/// A handle to the writer. Cloning shares it; the thread ends when the last handle is dropped.
#[derive(Clone)]
pub struct ConfigWriter {
    jobs: mpsc::Sender<Job>,
    live: Arc<Live>,
    store: Store,
    /// Notified when something an `[[app]]` is synced from changed.
    apps: Arc<Notify>,
    changed: Arc<Notify>,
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
        let thread_store = store.clone();
        let (started, ready) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("config-writer".into())
            .spawn(move || {
                // Record any changes made while stopped before a dispatcher or
                // watcher can commit the first events of this run.
                let result = thread_store
                    .set_notice_subscriptions(thread_live.snapshot().subscriptions.clone());
                if started.send(result).is_err() {
                    return;
                }
                let mut file = file;
                while let Some(job) = inbox.blocking_recv() {
                    job(&mut file, &thread_live);
                }
            })?;
        ready
            .recv()
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        Ok(Self {
            jobs,
            live,
            store,
            apps: Arc::new(Notify::new()),
            changed: Arc::new(Notify::new()),
        })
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
        let store = self.store.clone();
        let job: Job = Box::new(move |file, live| {
            let written = change(file);
            // Perform this on the writer thread. A dropped request or a second
            // queued edit must not skip an intervening opt-out.
            let applied = crate::settings::Snapshot::read(file)
                .map_err(ConfigWriterError::Apply)
                .and_then(|next| {
                    if next.subscriptions != live.snapshot().subscriptions {
                        store
                            .set_notice_subscriptions(next.subscriptions.clone())
                            .map_err(ConfigWriterError::Notifications)?;
                    }
                    Ok(live.install(file, next))
                });
            let _ = reply.send(match (written, applied) {
                (Err(error), _) => Err(ConfigWriterError::Write(error)),
                (Ok(_), Err(error)) => Err(error),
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

    /// Replaces `which` with a new random key, and returns it. The key goes where the old one was
    /// written (`ConfigFile::store_secrets` says where), is the live one when this returns, and ends
    /// every session. A key whose source is an environment variable or a file that holds it is
    /// refused with the source named, and nothing changes.
    ///
    /// The key is read back from the file the writer applied, on the writer's thread, so that what
    /// this returns is a key that opens the API: if some other source of it takes precedence, the
    /// answer is [`ConfigWriterError::Shadowed`] and not a key that opens nothing. Rotations that
    /// run at once run one after the other, and each returns the key it made, which was the live one
    /// from its apply until the next rotation's.
    pub async fn rotate_key(&self, which: Key) -> Result<Secret, ConfigWriterError> {
        let secret = which.secret();
        let key = generate_key()?;
        let shown = key.clone();
        let stored = self
            .run(move |file| {
                file.store_secrets(vec![(secret, key)])?;
                file.web_secret(secret).map_err(WriteError::Read)
            })
            .await?;
        match stored {
            Some(found) if found.expose() == shown.expose() => Ok(shown),
            _ => Err(ConfigWriterError::Shadowed { key: secret.key() }),
        }
    }

    /// Reads both files again. The way to take up a change someone made by hand, and to write
    /// again after one. A file in which a secret's variable is not set, or its file is missing or
    /// empty, for a `[web]` key or an entry that is turned on, is refused
    /// (`WriteError::NotReloaded`) unless that source gave nothing in the running settings too,
    /// and the running settings stay.
    pub async fn reload(&self) -> Result<(), ConfigWriterError> {
        self.run(ConfigFile::reload).await
    }

    /// What a changed file asks of the rest of the server.
    async fn follow_up(&self, applied: Applied) -> Result<(), ConfigWriterError> {
        self.changed.notify_one();
        if applied.engine_started {
            tracing::info!("the first news server was saved: the engine is running");
        }
        if applied.credentials_changed {
            self.end_sessions().await?;
        }
        if applied.apps {
            self.resync_apps();
        }
        Ok(())
    }

    /// The signal that says the settings were applied, whatever changed: whoever keeps something
    /// that depends on them looks at them again.
    pub fn changed_signal(&self) -> Arc<Notify> {
        Arc::clone(&self.changed)
    }

    /// The signal the app syncer waits on: notified each time what an `[[app]]` is synced from
    /// changed, whichever way it changed (the config API's `set_apikey`, `fusenet auth rotate-key`
    /// through a reload, the UI, an edit by hand and a reload, an indexer added or turned off).
    /// [`Applied`] says it once, after the settings are live and the sessions are ended.
    pub fn apps_signal(&self) -> Arc<Notify> {
        Arc::clone(&self.apps)
    }

    /// Asks the syncer to look at the apps (HP15 and S-A12: a change of the full or the feed key,
    /// or of an app or an indexer, re-syncs every app). It decides from what the app was last
    /// synced with which apps need it, and does a sweep once the settings are quiet. The NZB key
    /// is the key of a SABnzbd client such as nzb360, which no app holds, so it is not a reason.
    fn resync_apps(&self) {
        self.apps.notify_one();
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
