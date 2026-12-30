//! Read-only projection of the change in scheduled upgrade searches. One
//! snapshot covers the current settings, the candidate profile and all files.

use fusenet_tv::Quality;
use fusenet_tv::upgrade::{Held, Picture, Wish};
use rusqlite::{Connection, OptionalExtension, Row};

use super::{LibraryKind, Store, StoreError};

pub(crate) enum Proposal {
    Draft(Wish),
    Saved(i64),
}

pub(crate) struct Impact {
    pub current: Wish,
    pub proposed: Wish,
    pub files: usize,
    pub sought: usize,
    pub would_seek: usize,
    pub examples: Vec<Example>,
    pub releases: Vec<String>,
}

pub(crate) struct Example {
    pub episode: Option<(u16, u16)>,
    pub quality: Quality,
    pub monitored: bool,
    pub before: bool,
    pub after: bool,
    pub release: Option<String>,
}

impl Store {
    pub(crate) async fn profile_impact(
        &self,
        library: LibraryKind,
        id: i64,
        proposal: Proposal,
        now: i64,
    ) -> Result<Option<Impact>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let table = library.table();
                let Some(current) = read_wish(&tx, table, id)? else {
                    return Ok(None);
                };
                let proposed = match proposal {
                    Proposal::Draft(wish) => wish,
                    Proposal::Saved(profile) => {
                        let Some(saved) = read_wish(&tx, "release_profile", profile)? else {
                            return Ok(None);
                        };
                        saved
                    }
                };
                let mut impact = Impact {
                    current,
                    proposed,
                    files: 0,
                    sought: 0,
                    would_seek: 0,
                    examples: Vec::new(),
                    releases: recent(&tx, table, id)?,
                };
                let sql = match library {
                    LibraryKind::Series => {
                        "SELECT e.season, e.number, s.monitored AND e.monitored,
                            coalesce(e.file_quality, 'unknown'), e.file_revision, e.file_first,
                            e.replace_asked IS NOT NULL, e.file_release
                     FROM series s JOIN episode e ON e.series=s.id
                     WHERE s.id=?1 AND e.file IS NOT NULL AND e.number IS NOT NULL
                     ORDER BY e.season DESC, e.number DESC"
                    }
                    LibraryKind::Movies => {
                        "SELECT NULL, NULL, monitored, coalesce(file_quality, 'unknown'),
                            file_revision, file_first, replace_asked IS NOT NULL, file_release
                     FROM movie WHERE id=?1 AND file IS NOT NULL"
                    }
                };
                let mut statement = tx.prepare(sql)?;
                let mut rows = statement.query([id])?;
                while let Some(row) = rows.next()? {
                    impact.record(row, now)?;
                }
                Ok(Some(impact))
            })
            .await
    }
}

fn read_wish(conn: &Connection, table: &str, id: i64) -> rusqlite::Result<Option<Wish>> {
    conn.query_row(
        &format!("SELECT resolution, upgrade FROM {table} WHERE id=?1"),
        [id],
        |row| {
            Ok(Wish {
                resolution: super::series::parsed(row, 0)?,
                upgrade: row.get(1)?,
            })
        },
    )
    .optional()
}

impl Impact {
    fn record(&mut self, row: &Row<'_>, now: i64) -> rusqlite::Result<()> {
        let picture = Picture {
            quality: super::series::parsed(row, 3)?,
            revision: row.get(4)?,
        };
        let first = row.get(5)?;
        let replace = row.get(6)?;
        let monitored: bool = row.get(2)?;
        let release: Option<String> = row.get(7)?;
        let seeks = |wish: &Wish| {
            let score = release
                .as_deref()
                .and_then(|s| wish.resolution.rules().held_score(s));
            monitored
                && wish.seeks(
                    &Held {
                        picture,
                        first,
                        replace,
                        score,
                    },
                    now,
                )
        };
        let before = seeks(&self.current);
        let after = seeks(&self.proposed);
        self.files += 1;
        self.sought += usize::from(before);
        self.would_seek += usize::from(after);

        // Count the entire show but keep a bounded sample, changes first.
        const LIMIT: usize = 12;
        let at = if before != after {
            self.examples
                .partition_point(|item| item.before != item.after)
        } else {
            self.examples.len()
        };
        if at < LIMIT {
            self.examples.insert(
                at,
                Example {
                    episode: row.get::<_, Option<u16>>(0)?.zip(row.get(1)?),
                    quality: picture.quality,
                    monitored,
                    before,
                    after,
                    release,
                },
            );
            self.examples.truncate(LIMIT);
        }
        Ok(())
    }
}

fn recent(conn: &Connection, table: &str, id: i64) -> rusqlite::Result<Vec<String>> {
    let mut query = conn.prepare(&format!(
        "SELECT rejected FROM {table}_search WHERE {table}=?1 AND rejected IS NOT NULL
         ORDER BY id DESC LIMIT 3"
    ))?;
    let mut names = Vec::new();
    for value in query.query_map([id], |row| row.get::<_, String>(0))? {
        if let Ok(examples) = serde_json::from_str::<Vec<(String, String)>>(&value?) {
            for (title, _) in examples.into_iter().take(3) {
                if !names.contains(&title) {
                    names.push(title);
                }
            }
        }
    }
    Ok(names)
}
