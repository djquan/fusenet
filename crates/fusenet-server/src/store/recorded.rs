//! The release and the local file must come from the same catalogue snapshot.
use super::{LibraryKind, Store, StoreError};
use fusenet_tv::Quality;
use rusqlite::{OptionalExtension, Row};
use std::path::PathBuf;

pub(crate) struct Recorded {
    pub owner: i64,
    pub label: String,
    pub path: PathBuf,
    pub quality: Quality,
    pub release: String,
}

fn recorded(r: &Row<'_>) -> rusqlite::Result<Recorded> {
    Ok(Recorded {
        owner: r.get(0)?,
        label: r.get(1)?,
        path: PathBuf::from(r.get::<_, String>(2)?),
        quality: r
            .get::<_, Option<String>>(3)?
            .and_then(|s| s.parse().ok())
            .unwrap_or_default(),
        release: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
    })
}

const EPISODES: &str = "SELECT s.id, s.title || printf(' · S%02dE%02d', f.season, f.number),
    f.file, f.file_quality, f.file_release FROM episode f JOIN series s ON s.id=f.series
    WHERE f.file IS NOT NULL";
const MOVIES: &str = "SELECT f.id, f.title, f.file, f.file_quality, f.file_release
    FROM movie f WHERE f.file IS NOT NULL";

impl Store {
    pub(crate) async fn media_file(
        &self,
        owner: i64,
        episode: Option<i64>,
    ) -> Result<Option<Recorded>, StoreError> {
        self.inner
            .readers
            .read(move |db| {
                let file = if let Some(id) = episode {
                    db.query_row(
                        &format!("{EPISODES} AND s.id=?1 AND f.id=?2"),
                        [owner, id],
                        recorded,
                    )
                } else {
                    db.query_row(&format!("{MOVIES} AND f.id=?1"), [owner], recorded)
                };
                Ok(file.optional()?)
            })
            .await
    }

    /// Read a bounded sample of recent imports. Shared multi-episode files
    /// only need a single probe and a single warning.
    pub(crate) async fn recent_media(
        &self,
        kind: LibraryKind,
        root: Option<i64>,
    ) -> Result<Vec<Recorded>, StoreError> {
        self.inner.readers.read(move |db| {
            let query = match kind {
                LibraryKind::Series => format!("{EPISODES} AND s.root_id IS ?1"),
                LibraryKind::Movies => format!("{MOVIES} AND f.root_id IS ?1"),
            };
            let mut stmt = db.prepare(&format!("{query} AND f.file_placed=1 AND f.file_at IS NOT NULL
                AND f.file_release IS NOT NULL GROUP BY f.file ORDER BY MAX(f.file_at) DESC, f.file LIMIT 20"))?;
            let rows = stmt.query_map([root], recorded)?;
            Ok(rows.collect::<Result<_,_>>()?)
        }).await
    }
}
