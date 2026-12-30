//! The files that gave way to another, of episodes and movies (`replaced_file`): written in the
//! commit that puts the new file on its episode, and kept until the old one was a week in
//! `.fusenet/replaced/` and is removed. `collect::replaced` does the file work.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::MutexGuard;

use super::{Store, StoreError};
use crate::collect::subtitles::Set;
use crate::domain::{Said, Timestamp};

mod upgrade;
pub(crate) use upgrade::{Owner, Previous, Upgrade};

/// A file an import saw whole in the library, and put another in the place of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GaveWay {
    /// The library's folder.
    pub library: PathBuf,
    /// Where the file is, below it.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    pub(crate) stamps: Option<Stamps>,
}

impl GaveWay {
    /// The file at `path` below `library`, before the import identifies its replacement.
    pub fn new(library: PathBuf, path: PathBuf, size: u64) -> Self {
        Self {
            library,
            path,
            size,
            stamps: None,
        }
    }
}

/// The two files seen together by the import. The first attempt to move
/// the old one into retention may be much later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamps {
    pub old: String,
    pub current: String,
}

/// A file that gave way, until it is removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedFile {
    /// The row's number, which names the folder the file is kept in. Never reused.
    pub id: i64,
    /// The file as it was in the library.
    pub file: GaveWay,
    /// When it gave way.
    pub at: Timestamp,
    /// When it left the library's folders. `None` while it is to go.
    pub moved: Option<Timestamp>,
    /// Whether an episode or a movie has the file at this path now, so that it is not to go.
    pub named: bool,
    pub(crate) identity: Option<String>,
    pub(crate) after_undo: bool,
    pub(crate) restoring: bool,
    pub(crate) subtitles: Option<Set>,
}

/// Whether an episode or a movie has the file at the SQL `path`.
fn named_sql(path: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM episode n WHERE n.file = {path}) \
         OR EXISTS (SELECT 1 FROM movie n WHERE n.file = {path}))"
    )
}

impl Store {
    /// The turn to move and remove the files that gave way. The watcher of the shows and that of the
    /// movies both do, of one table, and two at once would copy one file twice. It holds what could
    /// not be done and was said.
    pub(crate) async fn retiring(&self) -> MutexGuard<'_, Said> {
        self.inner.retiring.lock().await
    }

    /// Every file that gave way and is not removed yet, the oldest first.
    pub async fn replaced_files(&self) -> Result<Vec<ReplacedFile>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT r.id, r.library, r.path, r.size, r.at, r.moved, \
                       r.moved IS NULL AND {named}, r.identity, r.after_undo, \
                       coalesce(u.restoring, 0), r.subtitles FROM replaced_file r \
                       LEFT JOIN upgrade u ON u.replaced = r.id ORDER BY r.id",
                    named = named_sql("r.path"),
                ))?;
                let files = statement
                    .query_map([], |row| {
                        Ok(ReplacedFile {
                            id: row.get(0)?,
                            file: GaveWay::new(
                                PathBuf::from(row.get::<_, String>(1)?),
                                PathBuf::from(row.get::<_, String>(2)?),
                                u64::try_from(row.get::<_, i64>(3)?).unwrap_or_default(),
                            ),
                            at: Timestamp::from_secs(row.get(4)?),
                            moved: row.get::<_, Option<i64>>(5)?.map(Timestamp::from_secs),
                            named: row.get(6)?,
                            identity: row.get(7)?,
                            after_undo: row.get(8)?,
                            restoring: row.get(9)?,
                            subtitles: super::subtitles::read(row, 10)?,
                        })
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(files)
            })
            .await
    }

    /// The files of `size` bytes that an episode or a movie has, each below its library.
    pub(crate) async fn files_had(&self, size: u64) -> Result<Vec<PathBuf>, StoreError> {
        let size = stored_size(size)?;
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT file FROM episode WHERE file IS NOT NULL AND coalesce(file_size, ?1) = ?1 \
                     UNION SELECT file FROM movie WHERE file IS NOT NULL AND file_size = ?1",
                )?;
                let files = statement
                    .query_map([size], |row| row.get::<_, String>(0))?
                    .map(|file| file.map(PathBuf::from))
                    .collect::<Result<_, _>>()?;
                Ok(files)
            })
            .await
    }

    /// Notes that the file of the row `id` left the library's folders at `now`.
    pub(crate) async fn replaced_file_moved(
        &self,
        id: i64,
        now: Timestamp,
        identity: String,
        subtitles: Option<Set>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "UPDATE replaced_file SET moved = ?2, identity = ?3, subtitles = ?4 WHERE id = ?1",
                params![
                    id,
                    now.secs(),
                    identity,
                    super::subtitles::encode(subtitles.as_ref())?
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Forgets the file of the row `id`: it is removed, or it is not fusenet's to touch.
    pub async fn forget_replaced_file(&self, id: i64) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare("DELETE FROM replaced_file WHERE id = ?1")?
                .execute([id])?;
            Ok(())
        })
        .await
    }
}

/// Writes that `old` gave way at `now`, unless an episode or a movie still has it: a file of two
/// episodes goes when both have another.
pub(super) fn gave_way(
    conn: &Connection,
    old: &GaveWay,
    now: Timestamp,
    before: Option<Previous>,
) -> Result<(), StoreError> {
    let size = stored_size(old.size)?;
    let id = conn
        .prepare(&format!(
            "INSERT INTO replaced_file (library, path, size, at, identity, subtitles) \
         SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE NOT {named} RETURNING id",
            named = named_sql("?2"),
        ))?
        .query_row(
            params![
                text(&old.library)?,
                text(&old.path)?,
                size,
                now.secs(),
                old.stamps.as_ref().map(|s| &s.old),
                before.as_ref().and_then(|old| old.subtitles.as_deref()),
            ],
            |row| row.get(0),
        )
        .optional()?;
    if let (Some(id), Some(previous), Some(stamps)) = (id, before, &old.stamps) {
        previous.remember(conn, id, now, &stamps.current)?;
    }
    Ok(())
}

fn stored_size(size: u64) -> Result<i64, StoreError> {
    i64::try_from(size).map_err(|_| StoreError::Unrepresentable("a file size past i64::MAX"))
}

fn text(path: &Path) -> Result<&str, StoreError> {
    path.to_str()
        .ok_or(StoreError::Unrepresentable("a file path that is not UTF-8"))
}
