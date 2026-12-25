//! One-time movie imports and the next addition from either a follow or a watchlist.

use fusenet_tv::{upgrade::Wish, watchlist::MovieId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, StoreError, movies};
use crate::domain::{Availability, Timestamp};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Origin {
    Follow(i64),
    Watchlist(i64),
}

impl Origin {
    pub(super) fn pending(self, conn: &Connection, tmdb: u32) -> rusqlite::Result<bool> {
        match self {
            Self::Follow(id) => conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM movie_member
                 WHERE follow = ?1 AND tmdb = ?2 AND due IS NOT NULL)",
                params![id, tmdb],
                |row| row.get(0),
            ),
            Self::Watchlist(id) => conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM movie_watchlist WHERE id = ?1 AND due IS NOT NULL)",
                [id],
                |row| row.get(0),
            ),
        }
    }
}

pub(crate) struct Pending {
    pub origin: Origin,
    pub movie: MovieId,
    pub wish: Wish,
    pub availability: Availability,
}

impl Store {
    pub(crate) async fn queue_watchlist(
        &self,
        entries: Vec<MovieId>,
        wish: Wish,
        availability: Availability,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let mut add = conn.prepare(
                "INSERT OR IGNORE INTO movie_watchlist
                 (tmdb, imdb, resolution, upgrade, availability, due)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6
                 WHERE NOT EXISTS (SELECT 1 FROM movie WHERE tmdb = ?1 OR imdb = ?2)",
            )?;
            let resolution = wish.resolution.to_string();
            for entry in entries {
                let (tmdb, imdb) = match entry {
                    MovieId::Tmdb(id) => (Some(id), None),
                    MovieId::Imdb(id) => (None, Some(id)),
                };
                add.execute(params![
                    tmdb,
                    imdb,
                    resolution,
                    wish.upgrade,
                    availability.name(),
                    now.secs()
                ])?;
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn clear_watchlist(&self) -> Result<(), StoreError> {
        self.sql(|conn| {
            conn.execute("DELETE FROM movie_watchlist", [])?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn watchlist_counts(&self) -> Result<(u32, u32), StoreError> {
        self.inner
            .readers
            .read(|conn| {
                conn.query_row(
                    "SELECT count(due), count(*) - count(due) FROM movie_watchlist",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(Into::into)
            })
            .await
    }

    pub(crate) async fn member_due(&self, now: Timestamp) -> Result<Option<Pending>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let next = conn
                    .query_row(
                        "SELECT m.follow, m.tmdb, f.resolution, f.upgrade, f.availability, NULL
                 FROM movie_member m JOIN movie_follow f ON f.id = m.follow
                 WHERE m.due <= ?1 ORDER BY m.due, m.follow, m.tmdb LIMIT 1",
                        [now.secs()],
                        |row| read(row, Origin::Follow),
                    )
                    .optional()?;
                if next.is_some() {
                    return Ok(next);
                }
                let entry = conn.query_row(
                "SELECT id, tmdb, resolution, upgrade, availability, imdb FROM movie_watchlist
                 WHERE due <= ?1 ORDER BY due, id LIMIT 1",
                [now.secs()],
                |row| read(row, Origin::Watchlist),
            ).optional()?;
                Ok(entry)
            })
            .await
    }

    /// No retry records a missing match. The user can clear those alongside pending imports.
    pub(crate) async fn defer_member(
        &self,
        pending: Pending,
        until: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let due = until.map(Timestamp::secs);
            match (pending.origin, pending.movie) {
                (Origin::Follow(id), MovieId::Tmdb(tmdb)) => {
                    conn.execute(
                        "UPDATE movie_member SET due = ?3
                         WHERE follow = ?1 AND tmdb = ?2 AND due IS NOT NULL",
                        params![id, tmdb, due],
                    )?;
                }
                (Origin::Watchlist(id), _) => {
                    conn.execute(
                        "UPDATE movie_watchlist SET due = ?2 WHERE id = ?1",
                        params![id, due],
                    )?;
                }
                (Origin::Follow(_), MovieId::Imdb(_)) => {
                    return Err(StoreError::Unrepresentable("follow member"));
                }
            }
            Ok(())
        })
        .await
    }
}

fn read(row: &Row<'_>, origin: fn(i64) -> Origin) -> rusqlite::Result<Pending> {
    Ok(Pending {
        origin: origin(row.get(0)?),
        movie: match row.get(1)? {
            Some(id) => MovieId::Tmdb(id),
            None => MovieId::Imdb(row.get(5)?),
        },
        wish: Wish {
            resolution: movies::parsed(row, 2)?,
            upgrade: row.get(3)?,
        },
        availability: movies::availability(row, 4)?,
    })
}
