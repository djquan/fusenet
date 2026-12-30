//! Re-read every association in the writer transaction before applying a scan.
//! A concurrent grab owns its files until settlement.
use super::{EpisodeFile, Store, StoreError};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recorded {
    pub id: i64,
    pub number: Option<(u16, u16)>,
    pub path: Option<String>,
    pub size: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Title {
    pub root_id: Option<i64>,
    pub id: i64,
    pub name: String,
    pub movies: bool,
    pub files: Vec<Recorded>,
}

fn read(
    conn: &Connection,
    movies: bool,
    folder: &str,
    root_id: Option<i64>,
) -> Result<Option<Title>, StoreError> {
    let query = if movies {
        "SELECT id,title FROM movie WHERE folder=?1 AND root_id IS ?2"
    } else {
        "SELECT id,title FROM series WHERE folder=?1 AND root_id IS ?2"
    };
    let Some((id, name)) = conn
        .query_row(query, params![folder, root_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let query = if movies {
        "SELECT id, NULL, NULL, file, file_size FROM movie WHERE id=?1"
    } else {
        "SELECT id, season, number, file, file_size FROM episode WHERE series=?1 AND number IS NOT NULL ORDER BY id"
    };
    let files = conn
        .prepare(query)?
        .query_map([id], |r| {
            Ok(Recorded {
                id: r.get(0)?,
                number: r.get::<_, Option<u16>>(1)?.zip(r.get(2)?),
                path: r.get(3)?,
                size: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Title {
        root_id,
        id,
        name,
        movies,
        files,
    }))
}

impl Store {
    pub(crate) async fn recorded(
        &self,
        movies: bool,
        folder: String,
        root_id: Option<i64>,
    ) -> Result<Option<Title>, StoreError> {
        self.inner
            .readers
            .read(move |conn| read(conn, movies, &folder, root_id))
            .await
    }
    pub(crate) async fn reconcile(
        &self,
        folder: String,
        was: Title,
        edits: Vec<(i64, Option<EpisodeFile>)>,
    ) -> Result<Option<usize>, StoreError> {
        self.sql(move |conn| {
            if read(conn, was.movies, &folder, was.root_id)?.as_ref() != Some(&was) {
                return Ok(None);
            }
            let busy = if was.movies {
                "SELECT EXISTS(SELECT 1 FROM movie_grab WHERE movie=?1 AND settled IS NULL)"
            } else {
                "SELECT EXISTS(SELECT 1 FROM series_grab WHERE series=?1 AND settled IS NULL)"
            };
            if conn.query_row(busy, [was.id], |r| r.get::<_,bool>(0))? {
                return Ok(None);
            }
            let table = if was.movies { "movie" } else { "episode" };
            let mut update = conn.prepare(&format!(
                "UPDATE {table} SET file=?2, file_size=?3, file_quality=?4, file_revision=1, \
                 file_first=NULL, file_release=NULL, file_at=NULL, replace_asked=NULL, subtitles=NULL, file_placed=0 \
                 WHERE id=?1"
            ))?;
            let mut count = 0;
            for (id, file) in edits {
                let v = file.as_ref();
                let size = v.map(|f| i64::try_from(f.size)).transpose()
                    .map_err(|_|StoreError::Unrepresentable("a file size past i64::MAX"))?;
                count += update.execute(params![
                    id, v.and_then(|f| f.path.to_str()), size, v.map(|f|f.quality.to_string()),
                ])?;
            }
            Ok(Some(count))
        }).await
    }
}
