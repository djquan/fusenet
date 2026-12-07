//! `app_remote`: what fusenet made in each `[[app]]`, so that a sync updates and deletes only its
//! own entries (M10 of `docs/web-server/plan.md`).

use rusqlite::params;

use super::{Store, StoreError};
use crate::domain::appsync::KeyDigest;

/// What an entry in an app is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RemoteKind {
    /// fusenet's SABnzbd download client. One for each app, `local_id` 0.
    Client,
    /// The Newznab indexer made for one of fusenet's indexers, `local_id` its number.
    Indexer,
}

impl RemoteKind {
    const fn column(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Indexer => "indexer",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "client" => Some(Self::Client),
            "indexer" => Some(Self::Indexer),
            _ => None,
        }
    }
}

/// One entry fusenet made in an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppRemote {
    /// What it is.
    pub kind: RemoteKind,
    /// The fusenet indexer it was made for; 0 for the download client.
    pub local_id: u16,
    /// Its number in the app.
    pub remote_id: i64,
    /// The key it was given, which the app does not show. None for an entry that was taken over
    /// and has not been given one.
    pub key: Option<KeyDigest>,
}

impl Store {
    /// The entries fusenet made in the app named `app`, indexers by number.
    pub async fn app_remotes(&self, app: &str) -> Result<Vec<AppRemote>, StoreError> {
        let app = app.to_owned();
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT kind, local_id, remote_id, key_digest FROM app_remote \
                     WHERE app = ?1 ORDER BY kind, local_id",
                )?;
                let rows = statement.query_map([app], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u16>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<Vec<u8>>>(3)?,
                    ))
                })?;
                let mut remotes = Vec::new();
                for row in rows {
                    let (kind, local_id, remote_id, key) = row?;
                    if let Some(kind) = RemoteKind::parse(&kind) {
                        remotes.push(AppRemote {
                            kind,
                            local_id,
                            remote_id,
                            key: key.as_deref().and_then(KeyDigest::from_bytes),
                        });
                    }
                }
                Ok(remotes)
            })
            .await
    }

    /// Records that `remote` is in the app named `app`, replacing what the table held for that
    /// entry.
    pub async fn set_app_remote(&self, app: &str, remote: AppRemote) -> Result<(), StoreError> {
        let app = app.to_owned();
        self.sql(move |conn| {
            conn.prepare(
                "INSERT INTO app_remote (app, kind, local_id, remote_id, key_digest) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (app, kind, local_id) DO UPDATE SET \
                 remote_id = excluded.remote_id, key_digest = excluded.key_digest",
            )?
            .execute(params![
                app,
                remote.kind.column(),
                remote.local_id,
                remote.remote_id,
                remote.key.as_ref().map(KeyDigest::as_bytes),
            ])?;
            Ok(())
        })
        .await
    }

    /// Drops the row of one entry: it is gone from the app, or fusenet removed it.
    pub async fn forget_app_remote(
        &self,
        app: &str,
        kind: RemoteKind,
        local_id: u16,
    ) -> Result<(), StoreError> {
        let app = app.to_owned();
        self.sql(move |conn| {
            conn.prepare("DELETE FROM app_remote WHERE app = ?1 AND kind = ?2 AND local_id = ?3")?
                .execute(params![app, kind.column(), local_id])?;
            Ok(())
        })
        .await
    }

    /// Drops every row of the apps that are not in `keep`: an `[[app]]` that was taken out of the
    /// settings leaves nothing behind.
    pub async fn keep_app_remotes_of(&self, keep: Vec<String>) -> Result<usize, StoreError> {
        self.sql(move |conn| {
            let names = serde_json::to_string(&keep).unwrap_or_default();
            Ok(conn
                .prepare(
                    "DELETE FROM app_remote WHERE app NOT IN (SELECT value FROM json_each(?1))",
                )?
                .execute([names])?)
        })
        .await
    }
}
