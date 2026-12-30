//! Additional roots have immutable paths. A title with no selection follows its category.

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{OptionalExtension, params};

use super::{LibraryKind, Store, StoreError};

#[derive(Debug, Clone)]
pub(crate) struct Root {
    pub id: i64,
    pub kind: LibraryKind,
    pub path: String,
}

impl LibraryKind {
    pub(crate) fn source(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Series => "series",
        }
    }

    pub(crate) fn from_source(source: &str) -> Option<Self> {
        match source {
            "movies" => Some(Self::Movies),
            "series" => Some(Self::Series),
            _ => None,
        }
    }

    pub(super) fn table(self) -> &'static str {
        match self {
            Self::Movies => "movie",
            Self::Series => "series",
        }
    }
}

fn roots(conn: &rusqlite::Connection) -> Result<Vec<Root>, StoreError> {
    let mut select = conn.prepare("SELECT id,kind,path FROM library_root ORDER BY kind,path")?;
    let rows = select.query_map([], |row| {
        let kind: String = row.get(1)?;
        Ok(Root {
            id: row.get(0)?,
            kind: LibraryKind::from_source(&kind).ok_or(rusqlite::Error::InvalidQuery)?,
            path: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl Store {
    /// The badge needs only identities. Paths may be thousands of bytes each.
    pub(crate) async fn library_root_ids(&self) -> Result<Vec<i64>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut query = conn.prepare("SELECT id FROM library_root")?;
                let rows = query.query_map([], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn library_roots(&self) -> Result<Vec<Root>, StoreError> {
        self.inner.readers.read(roots).await
    }

    pub(crate) async fn roots_of(&self, kind: LibraryKind) -> Result<Vec<Root>, StoreError> {
        Ok(self
            .library_roots()
            .await?
            .into_iter()
            .filter(|r| r.kind == kind)
            .collect())
    }

    pub(crate) async fn add_root(
        &self,
        kind: LibraryKind,
        path: String,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let existing = roots(conn)?;
            let new = std::path::Path::new(&path);
            if existing.len() >= 64
                || existing.iter().any(|r| {
                    new.starts_with(&r.path) || std::path::Path::new(&r.path).starts_with(new)
                })
            {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO library_root(kind,path) VALUES (?1,?2)",
                params![kind.source(), path],
            )?;
            Ok(true)
        })
        .await
    }

    pub(crate) async fn remove_root(&self, id: i64) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn.execute(
                "DELETE FROM library_root WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM movie WHERE root_id=?1)
                 AND NOT EXISTS (SELECT 1 FROM series WHERE root_id=?1)",
                [id],
            )? == 1)
        }).await
    }

    pub(crate) async fn title_root(
        &self,
        kind: LibraryKind,
        id: i64,
    ) -> Result<Option<String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!(
                    "SELECT r.path FROM {} t JOIN library_root r ON r.id=t.root_id WHERE t.id=?1",
                    kind.table()
                );
                Ok(conn.query_row(&sql, [id], |row| row.get(0)).optional()?)
            })
            .await
    }

    /// Read each extra path once and use the folder index for the titles beneath it.
    pub(crate) async fn title_roots(
        &self,
        kind: LibraryKind,
    ) -> Result<HashMap<i64, Arc<str>>, StoreError> {
        let mut paths = HashMap::new();
        for (root, titles) in self.titles_by_root(kind).await? {
            let path = Arc::<str>::from(root.path);
            paths.extend(titles.into_iter().map(|id| (id, Arc::clone(&path))));
        }
        Ok(paths)
    }

    pub(crate) async fn titles_by_root(
        &self,
        kind: LibraryKind,
    ) -> Result<Vec<(Root, Vec<i64>)>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!(
                    "SELECT id FROM {} WHERE COALESCE(root_id,0)=?1",
                    kind.table()
                );
                let mut query = conn.prepare(&sql)?;
                let mut groups = Vec::new();
                for root in roots(conn)?.into_iter().filter(|root| root.kind == kind) {
                    let titles = query
                        .query_map([root.id], |row| row.get(0))?
                        .collect::<Result<_, _>>()?;
                    groups.push((root, titles));
                }
                Ok(groups)
            })
            .await
    }
}
