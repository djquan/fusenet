//! A follow remembers every movie it has seen. Removing a movie leaves that memory intact.

use super::{Store, StoreError, movies};
use crate::domain::Timestamp;
use fusenet_tv::tmdb::{Group, Selection};
use fusenet_tv::upgrade::Wish;
use rusqlite::{Connection, OptionalExtension, Row, params};

#[derive(Debug, Clone)]
pub struct Follow {
    pub id: i64,
    pub group: Group,
    pub name: String,
    pub wish: Wish,
    pub availability: crate::domain::Availability,
    pub page: u32,
    pub pending: u32,
}

const SELECT: &str =
    "SELECT f.id, f.kind, f.tmdb, f.name, f.resolution, f.upgrade, f.availability, f.page,
    (SELECT count(*) FROM movie_member m WHERE m.follow = f.id AND m.due IS NOT NULL)
    FROM movie_follow f";

fn read(row: &Row<'_>) -> rusqlite::Result<Follow> {
    let kind: String = row.get(1)?;
    Ok(Follow {
        id: row.get(0)?,
        group: Group::of(&kind, row.get(2)?).ok_or(rusqlite::Error::InvalidQuery)?,
        name: row.get(3)?,
        wish: Wish {
            resolution: movies::parsed(row, 4)?,
            upgrade: row.get(5)?,
        },
        availability: movies::availability(row, 6)?,
        page: row.get(7)?,
        pending: row.get(8)?,
    })
}

fn populate(
    conn: &Connection,
    follow: i64,
    selection: Selection,
    page: u32,
    now: Timestamp,
) -> Result<(), StoreError> {
    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO movie_member (follow, tmdb, due)
         SELECT id, ?2, CASE WHEN baseline = 0 AND NOT EXISTS (SELECT 1 FROM movie WHERE tmdb = ?2) THEN ?3 END
         FROM movie_follow WHERE id = ?1")?;
    for hit in selection.movies {
        insert.execute(params![follow, hit.id, now.secs()])?;
    }
    let more = selection.more && page < 500;
    let next = if more {
        now.secs()
    } else {
        now.secs() + 86_400
    };
    conn.execute(
        "UPDATE movie_follow SET name = ?2, page = ?3, next_read = ?4,
        baseline = baseline AND ?5 WHERE id = ?1",
        params![
            follow,
            selection.name,
            if more { page + 1 } else { 1 },
            next,
            more
        ],
    )?;
    Ok(())
}

impl Store {
    pub(crate) async fn follow_movies(
        &self,
        group: Group,
        selection: Selection,
        all: bool,
        wish: Wish,
        availability: crate::domain::Availability,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let id = conn.query_row(
                "INSERT OR IGNORE INTO movie_follow (kind,tmdb,name,resolution,upgrade,availability,baseline,page,next_read)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8) RETURNING id",
                params![group.kind(), group.id(), selection.name, wish.resolution.to_string(), wish.upgrade, availability.name(), !all, now.secs()],
                |row| row.get(0)).optional()?;
            if let Some(id) = id {
                populate(conn, id, selection, 1, now)?;
            }
            Ok(())
        }).await
    }

    pub(crate) async fn unfollow_movies(&self, group: Group) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "DELETE FROM movie_follow WHERE kind = ?1 AND tmdb = ?2",
                params![group.kind(), group.id()],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn movie_follows(&self) -> Result<Vec<Follow>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement =
                    conn.prepare(&format!("{SELECT} ORDER BY f.name COLLATE NOCASE"))?;
                Ok(statement.query_map([], read)?.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn follow_due(&self, now: Timestamp) -> Result<Option<Follow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        &format!(
                            "{SELECT} WHERE f.next_read <= ?1 ORDER BY f.next_read, f.id LIMIT 1"
                        ),
                        [now.secs()],
                        read,
                    )
                    .optional()?)
            })
            .await
    }

    pub(crate) async fn record_follow(
        &self,
        follow: Follow,
        selection: Option<Selection>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            if let Some(selection) = selection {
                populate(conn, follow.id, selection, follow.page, now)?;
            } else {
                conn.execute(
                    "UPDATE movie_follow SET next_read = ?2 WHERE id = ?1",
                    params![follow.id, now.secs() + 900],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn member_due(
        &self,
        now: Timestamp,
    ) -> Result<Option<(Follow, u32)>, StoreError> {
        self.inner.readers.read(move |conn| {
            let member = conn.query_row(
                "SELECT follow, tmdb FROM movie_member WHERE due <= ?1 ORDER BY due, follow, tmdb LIMIT 1",
                [now.secs()], |row| Ok((row.get::<_,i64>(0)?, row.get::<_,u32>(1)?))).optional()?;
            let Some((id, tmdb)) = member else { return Ok(None) };
            let found = conn.query_row(&format!("{SELECT} WHERE f.id = ?1"), [id], read).optional()?;
            Ok(found.map(|follow| (follow, tmdb)))
        }).await
    }

    pub(crate) async fn defer_member(
        &self,
        id: i64,
        tmdb: u32,
        until: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute("UPDATE movie_member SET due = ?3 WHERE follow = ?1 AND tmdb = ?2 AND due IS NOT NULL", params![id, tmdb, until.map(Timestamp::secs)])?;
            Ok(())
        }).await
    }
}
