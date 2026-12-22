//! The tables of watched movies: `movie`, `movie_grab`, `movie_block` and `movie_search`
//! (`docs/features/plan.md`).

use fusenet_tv::Quality;
use rusqlite::{Connection, params};

use super::StoreError;
use super::library::rename_grab;
use crate::domain::{MovieId, NzoId, Timestamp};

/// What a movie grabs a release for.
#[derive(Debug, Clone)]
pub struct MoviePick {
    /// The movie.
    pub movie: MovieId,
    /// What the release's name says of the picture.
    pub quality: Quality,
    /// Its revision: 2 for a `PROPER` or a `REPACK`.
    pub revision: u8,
    /// When it was grabbed.
    pub grabbed: Timestamp,
}

/// A download made for a movie, to record with its job.
#[derive(Debug, Clone)]
pub struct NewMovieGrab {
    /// The indexer the release came from.
    pub indexer: u16,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release's name.
    pub title: String,
    /// What the movie picked it for.
    pub pick: MoviePick,
}

/// Writes the grab of the job `nzo`.
pub(super) fn record(
    conn: &Connection,
    nzo: &NzoId,
    grab: &NewMovieGrab,
) -> Result<(), StoreError> {
    let pick = &grab.pick;
    conn.prepare(
        "INSERT INTO movie_grab (nzo_id, movie, indexer, guid, title, quality, revision, grabbed) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        nzo.as_str(),
        pick.movie.get(),
        grab.indexer,
        grab.guid,
        grab.title,
        pick.quality.to_string(),
        pick.revision,
        pick.grabbed.secs(),
    ])?;
    Ok(())
}

/// `library::follow_retry` for the grab of a movie.
pub(super) fn follow_retry(conn: &Connection, old: &NzoId, new: &NzoId) -> Result<(), StoreError> {
    if old != new {
        const COLUMNS: &str = "movie, indexer, guid, title, quality, revision, grabbed";
        rename_grab(conn, "movie_grab", COLUMNS, old, new)?;
        conn.prepare("DELETE FROM movie_grab WHERE nzo_id = ?1")?
            .execute([old.as_str()])?;
    }
    let new = [new.as_str()];
    conn.prepare(
        "UPDATE movie_grab SET settled = NULL, outcome = NULL, tries = 0, next_try = NULL \
         WHERE nzo_id = ?1",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM movie_block WHERE (movie, title) IN \
         (SELECT movie, title FROM movie_grab WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    conn.prepare(
        "DELETE FROM movie_search WHERE finished IS NULL AND movie IN \
         (SELECT movie FROM movie_grab WHERE nzo_id = ?1)",
    )?
    .execute(new)?;
    Ok(())
}
