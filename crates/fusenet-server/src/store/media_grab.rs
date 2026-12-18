//! An attempt is pending until the job and its release link commit together.
//! The job owns download state, so a crash cannot leave a second copy out of date.

use super::{Store, StoreError, media};
use crate::domain::{
    Timestamp,
    media::{Episode, NewEpisodeFile, Quality},
};
use rusqlite::{OptionalExtension, params};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabState {
    Pending,
    Downloading,
    Failed,
    Ready,
    Blocked,
    Imported,
}

#[derive(Debug, Clone)]
pub struct MediaGrab {
    pub episode_id: i64,
    pub release_id: i64,
    pub quality: Quality,
    pub title: String,
    pub added_secs: i64,
    pub finished: Option<i64>,
    pub import_secs: Option<i64>,
    pub job: Option<String>,
    pub state: GrabState,
    pub error: Option<String>,
}

pub(crate) struct Placement {
    pub grab: i64,
    pub source: PathBuf,
    pub root: PathBuf,
    pub series: String,
    pub episode: Episode,
    pub quality: Quality,
    pub imported: bool,
}

impl Store {
    pub async fn episode(&self, id: i64) -> Result<Option<Episode>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        &format!("SELECT {} FROM episode WHERE id=?1", media::EPISODE_COLUMNS),
                        [id],
                        media::read_episode,
                    )
                    .optional()?)
            })
            .await
    }

    pub async fn set_automation(&self, minutes: u32, fallback: bool) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "UPDATE media_automation SET minutes=?1,fallback=?2",
                params![minutes, fallback],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn automation(&self) -> Result<(u32, bool), StoreError> {
        self.inner
            .readers
            .read(|conn| {
                Ok(
                    conn.query_row("SELECT minutes,fallback FROM media_automation", [], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?,
                )
            })
            .await
    }

    pub async fn record_episode_search(&self, id: i64, count: usize) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "INSERT INTO media_search(episode_id,searched,results) VALUES(?1,?2,?3)",
                params![
                    id,
                    Timestamp::now().secs(),
                    u32::try_from(count).unwrap_or(u32::MAX)
                ],
            )?;
            conn.execute(
                "DELETE FROM media_search WHERE episode_id=?1 AND id NOT IN
                (SELECT id FROM media_search WHERE episode_id=?1 ORDER BY id DESC LIMIT 20)",
                [id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn episode_searches(&self, id: i64) -> Result<Vec<(i64, usize)>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut q = conn.prepare(
                    "SELECT searched, results FROM media_search
                WHERE episode_id=?1 ORDER BY id DESC",
                )?;
                Ok(
                    q.query_map([id], |r| Ok((r.get(0)?, r.get::<_, u32>(1)? as usize)))?
                        .collect::<Result<_, _>>()?,
                )
            })
            .await
    }

    pub async fn reserve_grab(
        &self,
        episode_id: i64,
        release_id: i64,
        quality: Quality,
        title: String,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let changes = conn.execute(
                "INSERT INTO media_grab(episode_id,release_id,quality,title,added_secs)
              SELECT ?1,?2,?3,?4,?5
              WHERE NOT EXISTS(SELECT 1 FROM episode_file WHERE episode_id=?1)
                AND NOT EXISTS(SELECT 1 FROM media_grab g LEFT JOIN job j ON j.nzo_id=g.job
                  WHERE g.episode_id=?1 AND ((g.job IS NULL AND g.error IS NULL) OR (j.id IS NOT NULL AND j.outcome IS NOT 'failed')))
                AND NOT EXISTS(SELECT 1 FROM media_grab WHERE release_id=?2 AND job IS NULL AND error IS NULL)",
                params![episode_id,release_id,quality.as_str(),title,Timestamp::now().secs()])?;
            Ok(changes==1)
        }).await
    }

    pub async fn failed_grab(&self, episode_id: i64, release_id: i64) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "UPDATE media_grab SET error='The indexer no longer has this release.'
                WHERE episode_id=?1 AND release_id=?2 AND job IS NULL AND error IS NULL",
                [episode_id, release_id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn cancel_grab(&self, episode_id: i64, release_id: i64) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.execute(
                "DELETE FROM media_grab WHERE episode_id=?1 AND release_id=?2 AND job IS NULL AND error IS NULL",
                [episode_id, release_id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn ready_imports(&self) -> Result<Vec<i64>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut q = conn.prepare(
                    "SELECT g.episode_id FROM media_grab g JOIN job j ON j.nzo_id=g.job
              WHERE g.imported=0 AND g.error IS NULL AND j.outcome='completed' ORDER BY g.id",
                )?;
                Ok(q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn episode_links(
        &self,
        jobs: Vec<String>,
    ) -> Result<std::collections::HashMap<String, (i64, String)>, StoreError> {
        if jobs.is_empty() {
            return Ok(Default::default());
        }
        let jobs =
            serde_json::to_string(&jobs).map_err(|_| StoreError::Unrepresentable("job ids"))?;
        self.inner
            .readers
            .read(move |conn| {
                let mut q = conn.prepare(
                    "SELECT g.job,e.id,printf('S%02dE%02d',e.season_number,e.episode_number)
              FROM media_grab g JOIN episode e ON e.id=g.episode_id
              WHERE g.job IN (SELECT value FROM json_each(?1))",
                )?;
                Ok(
                    q.query_map([jobs], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
                        .collect::<Result<_, _>>()?,
                )
            })
            .await
    }

    pub async fn media_grabs(&self) -> Result<Vec<MediaGrab>, StoreError> {
        self.read_grabs(None).await
    }

    pub(crate) async fn read_grabs(
        &self,
        episode: Option<i64>,
    ) -> Result<Vec<MediaGrab>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let where_clause=if episode.is_some(){"WHERE g.episode_id=?1"}else{""};
                let mut q = conn.prepare(&format!(
                    "SELECT g.id,g.episode_id,g.release_id,g.quality,g.title,g.added_secs,g.job,
                        g.error,g.imported,j.id,j.outcome,j.finished,g.import_secs
                FROM media_grab g LEFT JOIN job j ON j.nzo_id=g.job {where_clause} ORDER BY g.id DESC"),
                )?;
                let mut rows = q.query(rusqlite::params_from_iter(episode))?;
                let mut grabs = Vec::new();
                while let Some(r) = rows.next()? {
                    let job: Option<String> = r.get(6)?;
                    let error: Option<String> = r.get(7)?;
                    let state = if r.get::<_, bool>(8)? {
                        GrabState::Imported
                    } else if job.is_none() && error.is_none() {
                        GrabState::Pending
                    } else if r.get::<_, Option<i64>>(9)?.is_none() {
                        GrabState::Failed
                    } else {
                        match r.get::<_, Option<String>>(10)?.as_deref() {
                            Some("failed") => GrabState::Failed,
                            Some("completed") if error.is_some() => GrabState::Blocked,
                            Some("completed") => GrabState::Ready,
                            _ => GrabState::Downloading,
                        }
                    };
                    grabs.push(MediaGrab {
                        episode_id: r.get(1)?,
                        release_id: r.get(2)?,
                        quality: media::parse_quality(
                            r.get(3)?,
                            "media_grab",
                            r.get(0)?,
                            "quality",
                        )?,
                        title: r.get(4)?,
                        added_secs: r.get(5)?,
                        finished:r.get(11)?,import_secs:r.get(12)?,
                        job,
                        error,
                        state,
                    });
                }
                Ok(grabs)
            })
            .await
    }

    pub(crate) async fn placement(&self, id: i64) -> Result<Placement, StoreError> {
        let episode = self.episode(id).await?.ok_or(StoreError::NoSuchMedia {
            kind: "episode",
            id,
        })?;
        self.inner
            .readers
            .read(move |conn| {
                let mut q = conn.prepare(
                    "SELECT g.id,g.quality,g.imported,j.storage,r.path,s.path_relative
              FROM media_grab g JOIN job j ON j.nzo_id=g.job JOIN series s ON s.id=?2
              JOIN root_folder r ON r.id=s.root_folder_id
              WHERE g.episode_id=?1 AND j.outcome='completed' ORDER BY g.id DESC LIMIT 1",
                )?;
                let mut rows = q.query([id, episode.series_id])?;
                let row = rows.next()?.ok_or(StoreError::NoSuchMedia {
                    kind: "completed grab",
                    id,
                })?;
                let grab = row.get(0)?;
                Ok(Placement {
                    episode,
                    grab,
                    quality: media::parse_quality(row.get(1)?, "media_grab", grab, "quality")?,
                    imported: row.get(2)?,
                    source: PathBuf::from(row.get::<_, String>(3)?),
                    root: PathBuf::from(row.get::<_, String>(4)?),
                    series: row.get(5)?,
                })
            })
            .await
    }

    pub(crate) async fn record_import(
        &self,
        grab: i64,
        outcome: Result<NewEpisodeFile, String>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let changed = conn.execute(
                "UPDATE media_grab SET imported=?1,error=?2,import_secs=?4 WHERE id=?3 AND imported=0",
                params![outcome.is_ok(), outcome.as_ref().err(), grab,Timestamp::now().secs()],
            )?;
            if changed == 1
                && let Ok(file) = outcome
            {
                let size = i64::try_from(file.size)
                    .map_err(|_| StoreError::Unrepresentable("video size"))?;
                media::insert_episode_file(conn, &file, size)?;
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn library_paths(
        &self,
    ) -> Result<Vec<(i64, PathBuf, PathBuf, u64)>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut q = conn.prepare(
                    "SELECT f.episode_id,r.path,s.path_relative,f.relative_path,f.size
              FROM episode_file f JOIN series s ON s.id=f.series_id
              JOIN root_folder r ON r.id=s.root_folder_id ORDER BY f.id",
                )?;
                Ok(q.query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        PathBuf::from(r.get::<_, String>(1)?),
                        PathBuf::from(r.get::<_, String>(2)?).join(r.get::<_, String>(3)?),
                        r.get::<_, i64>(4)? as u64,
                    ))
                })?
                .collect::<Result<_, _>>()?)
            })
            .await
    }
}
