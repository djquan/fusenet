//! The other titles of the watched shows. A title is a row of `series_title` under its key, so a
//! show has it once however it is written, and one a person took away stays as a row that is
//! `removed`, which no read of TVmaze changes.

use std::collections::HashMap;

use fusenet_tv::title::key;
use fusenet_tv::tvmaze;
use rusqlite::{Connection, Row, params};

use super::{Store, StoreError};
use crate::domain::{SeriesId, TitleId, TitleSource};

/// Another title of a show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleRow {
    /// The row's number.
    pub id: TitleId,
    /// The title.
    pub title: String,
    /// The country TVmaze gives it for, as ISO 3166 writes it. `None` for the show's own, and for a
    /// person's title.
    pub country: Option<String>,
    /// Who says it.
    pub source: TitleSource,
}

/// What a watched show is called, and what tells it from another of the same title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedShow {
    /// The show.
    pub id: SeriesId,
    /// Its own title.
    pub title: String,
    /// The year of its first episode.
    pub year: Option<u16>,
    /// The country of its network.
    pub country: Option<String>,
    /// Its other titles.
    pub others: Vec<TitleRow>,
}

impl Store {
    /// Gives the show another title, a person's from now on if TVmaze lists it too. One that is the
    /// show's own is not kept beside it. `false` when no such show is stored.
    pub async fn add_series_title(&self, id: SeriesId, title: String) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let Some(series) = super::series_by_id(conn, id)? else {
                return Ok(false);
            };
            let of = key(&title);
            if of != key(&series.title) {
                conn.prepare(
                    "INSERT INTO series_title (series, key, title, source) \
                     VALUES (?1, ?2, ?3, 'person') \
                     ON CONFLICT (series, key) DO UPDATE SET title = excluded.title, \
                       source = 'person', removed = 0",
                )?
                .execute(params![id.get(), of, title])?;
            }
            Ok(true)
        })
        .await
    }

    /// Takes a title from the show for good: TVmaze's next answer does not bring it back. `false`
    /// when the show has no such title.
    pub async fn remove_series_title(
        &self,
        id: SeriesId,
        title: TitleId,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn
                .prepare("UPDATE series_title SET removed = 1 WHERE id = ?2 AND series = ?1")?
                .execute([id.get(), title.get()])?
                > 0)
        })
        .await
    }

    /// Every watched show with all it is called, from one snapshot.
    pub async fn named_shows(&self) -> Result<Vec<NamedShow>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let tx = conn.unchecked_transaction()?;
                let mut others: HashMap<i64, Vec<TitleRow>> = HashMap::new();
                let mut statement = tx.prepare(
                    "SELECT id, title, country, source, series FROM series_title \
                     WHERE removed = 0 ORDER BY id",
                )?;
                let rows = statement.query_map([], |row| Ok((row.get(4)?, title_row(row)?)))?;
                for row in rows {
                    let (series, title) = row?;
                    others.entry(series).or_default().push(title);
                }
                let mut statement =
                    tx.prepare("SELECT id, title, year, country FROM series ORDER BY id")?;
                let shows = statement.query_map([], |row| {
                    let id: i64 = row.get(0)?;
                    Ok(NamedShow {
                        id: SeriesId::new(id),
                        title: row.get(1)?,
                        year: row.get(2)?,
                        country: row.get(3)?,
                        others: others.remove(&id).unwrap_or_default(),
                    })
                })?;
                Ok(shows.collect::<Result<_, _>>()?)
            })
            .await
    }
}

/// The other titles of the show, in the order they came.
pub(super) fn of_show(conn: &Connection, id: SeriesId) -> Result<Vec<TitleRow>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, title, country, source FROM series_title \
         WHERE series = ?1 AND removed = 0 ORDER BY id",
    )?;
    let rows = statement.query_map([id.get()], title_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Brings the titles of the show that are TVmaze's in step with `listed`. What a person added or
/// took away stays so.
pub(super) fn take(
    conn: &Connection,
    id: SeriesId,
    own: &str,
    listed: &[tvmaze::OtherTitle],
) -> Result<(), StoreError> {
    let own = key(own);
    let mut keys = Vec::new();
    let mut write = conn.prepare(
        "INSERT INTO series_title (series, key, title, country, source) \
         VALUES (?1, ?2, ?3, ?4, 'tvmaze') \
         ON CONFLICT (series, key) DO UPDATE SET title = excluded.title, country = excluded.country \
         WHERE source = 'tvmaze'",
    )?;
    for other in listed {
        let of = key(&other.name);
        if of.is_empty() || of == own || keys.contains(&of) {
            continue;
        }
        write.execute(params![id.get(), of, other.name, other.country])?;
        keys.push(of);
    }
    let keys = serde_json::Value::from(keys).to_string();
    conn.prepare(
        "DELETE FROM series_title WHERE series = ?1 AND source = 'tvmaze' AND removed = 0 \
         AND key NOT IN (SELECT value FROM json_each(?2))",
    )?
    .execute(params![id.get(), keys])?;
    Ok(())
}

fn title_row(row: &Row<'_>) -> rusqlite::Result<TitleRow> {
    Ok(TitleRow {
        id: TitleId::new(row.get(0)?),
        title: row.get(1)?,
        country: row.get(2)?,
        source: match row.get_ref(3)?.as_str()? {
            "person" => TitleSource::Person,
            _ => TitleSource::Tvmaze,
        },
    })
}
