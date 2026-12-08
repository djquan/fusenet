//! Which releases a job already has, for the Search page's marks. A job has a release when it
//! was grabbed from it (`release_id`), when it holds the NZB that was served for it (`content`),
//! or when it is called what the release is called, in any case, as an app that fetched the NZB
//! through a link and uploaded it names its job (HP14's notion of the same thing).

use std::collections::HashMap;

use rusqlite::Connection;

use super::{Store, StoreError};
use crate::domain::NzoId;

/// How far a job that has a release has come, in the order a release is marked by: the job that
/// is not finished first, then the one that completed, then the one that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// In the queue, or being post-processed: not finished.
    Open,
    /// Finished and completed.
    Completed,
    /// Finished and failed.
    Failed,
}

/// The job that stands for a release on the Search page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMark {
    /// The job.
    pub job: NzoId,
    /// How far it has come.
    pub standing: Standing,
    /// Whether the job was grabbed from this release (`release_id`), and not found by its NZB
    /// or its name.
    pub linked: bool,
    /// The indexer that listed the release.
    pub indexer: u16,
    /// The job's category, `*` for the default.
    pub category: String,
}

impl Store {
    /// The job for each release of `ids` that has one. When several do, the one that is not
    /// finished, else the one that completed, else the one that failed; of those that stand
    /// alike, the one grabbed from the release, then the newest.
    pub async fn release_marks(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, ReleaseMark>, StoreError> {
        let ids = serde_json::to_string(ids).unwrap_or_default();
        self.inner.readers.read(move |conn| marks(conn, &ids)).await
    }
}

/// The mark of each release of `ids`, a JSON list, that a job has, as
/// [`Store::release_marks`] says.
fn marks(conn: &Connection, ids: &str) -> Result<HashMap<i64, ReleaseMark>, StoreError> {
    let mut statement = conn.prepare(
        "WITH page AS (SELECT id, content, title FROM release \
            WHERE id IN (SELECT value FROM json_each(?1))), \
         found AS (SELECT p.id AS release, j.id AS job FROM page p \
            JOIN job j ON j.release_id = p.id \
          UNION SELECT p.id, j.id FROM page p JOIN job j ON j.content = p.content \
          UNION SELECT p.id, j.id FROM page p JOIN job j ON j.name = p.title COLLATE NOCASE) \
         SELECT r.id, j.nzo_id, j.phase, j.outcome, \
            COALESCE(j.release_id = r.id, 0), r.indexer_id, j.category \
         FROM found JOIN release r ON r.id = found.release JOIN job j ON j.id = found.job \
         ORDER BY r.id, \
            CASE WHEN j.phase != 'finished' THEN 0 \
                 WHEN j.outcome = 'completed' THEN 1 ELSE 2 END, \
            COALESCE(j.release_id = r.id, 0) DESC, \
            j.id DESC",
    )?;
    let rows = statement.query_map([ids], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, u16>(5)?,
            row.get::<_, String>(6)?,
        ))
    })?;
    let mut marks = HashMap::new();
    for row in rows {
        let (release, nzo, phase, outcome, linked, indexer, category) = row?;
        let Some(job) = NzoId::parse(&nzo) else {
            continue;
        };
        let standing = match (phase.as_str(), outcome.as_deref()) {
            ("finished", Some("completed")) => Standing::Completed,
            ("finished", _) => Standing::Failed,
            _ => Standing::Open,
        };
        marks.entry(release).or_insert(ReleaseMark {
            job,
            standing,
            linked,
            indexer,
            category,
        });
    }
    Ok(marks)
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;
    use crate::domain::Timestamp;
    use crate::store::testing::{TempDir, job_scans, with_history};
    use crate::store::{DataDirLock, EventKind, NewEvent, NewRelease};

    struct Rig {
        store: Store,
        _dir: TempDir,
    }

    async fn rig() -> Rig {
        let dir = TempDir::new("marks");
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        Rig { store, _dir: dir }
    }

    impl Rig {
        async fn release(&self, guid: &str, title: &str, content: Option<[u8; 32]>) -> i64 {
            self.listed(1, guid, title, content).await
        }

        /// A release that indexer `indexer` listed.
        async fn listed(
            &self,
            indexer: u16,
            guid: &str,
            title: &str,
            content: Option<[u8; 32]>,
        ) -> i64 {
            let event = NewEvent {
                indexer_id: indexer,
                at: Timestamp::from_secs(1_800_000_000),
                kind: EventKind::Query,
                ok: true,
                millis: None,
                user_agent: None,
                host: None,
                error: None,
            };
            let release = NewRelease {
                guid: guid.to_owned(),
                title: title.to_owned(),
                size: None,
                posted: None,
                category: None,
                upstream_url: "http://x.example/get".to_owned(),
                info_url: None,
                indexer_url: "http://x.example".to_owned(),
            };
            let id = self
                .store
                .record_search(event, vec![release])
                .await
                .unwrap()[0];
            if let Some(content) = content {
                self.store
                    .sql(move |conn| {
                        conn.execute(
                            "UPDATE release SET content = ?1 WHERE id = ?2",
                            params![content.to_vec(), id],
                        )?;
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
            id
        }

        /// A job row with the columns the marks read, by raw SQL: the store's own commands need
        /// a staged NZB for each, which says nothing about what is under test.
        async fn job(
            &self,
            n: u32,
            name: &str,
            state: &str,
            release: Option<i64>,
            content: [u8; 32],
        ) {
            let (phase, outcome) = match state {
                "open" => ("waiting", None),
                "completed" => ("finished", Some("completed")),
                _ => ("finished", Some("failed")),
            };
            let (nzo, name, content) = (
                format!("SABnzbd_nzo_{n:08}"),
                name.to_owned(),
                content.to_vec(),
            );
            self.store
                .sql(move |conn| {
                    conn.execute(
                        "INSERT INTO job (nzo_id, content, name, folder, output_dir, category, \
                         priority, position, pp, source, added, phase, outcome, storage, \
                         release_id) VALUES (?1, ?2, ?3, ?3, '/c', 'tv', 0, ?4, 3, 'upload', 1, \
                         ?5, ?6, '/c/x', ?7)",
                        params![nzo, content, name, n, phase, outcome, release],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    #[test]
    fn the_marks_of_a_page_of_releases_find_each_job_by_an_index_and_not_by_walking_history() {
        let (mut conn, _dir) = with_history(10_000);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000) \
             INSERT INTO release (id, indexer_id, guid, title, upstream_url, last_seen) \
             SELECT i, 1, 'g' || i, 'Nobody.' || i, 'http://x.example/get', 1 FROM n; \
             UPDATE job SET release_id = 1, release_indexer = 'one', release_title = 't' \
               WHERE nzo_id = 'SABnzbd_nzo_00000011'; \
             UPDATE release SET content = \
               (SELECT content FROM job WHERE nzo_id = 'SABnzbd_nzo_00000022') WHERE id = 2; \
             UPDATE release SET title = 'SHOW.33' WHERE id = 3;",
        )
        .unwrap();
        let ids = serde_json::to_string(&(1..=16).collect::<Vec<i64>>()).unwrap();
        let scans = job_scans(&mut conn, |conn| {
            let found = marks(conn, &ids).unwrap();
            let jobs: Vec<(i64, String)> = {
                let mut jobs: Vec<_> = found
                    .iter()
                    .map(|(release, mark)| (*release, mark.job.as_str().to_owned()))
                    .collect();
                jobs.sort();
                jobs
            };
            assert_eq!(
                jobs,
                [
                    (1, "SABnzbd_nzo_00000011".to_owned()),
                    (2, "SABnzbd_nzo_00000022".to_owned()),
                    (3, "SABnzbd_nzo_00000033".to_owned())
                ]
            );
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }

    fn nzo(n: u32) -> NzoId {
        NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
    }

    #[tokio::test]
    async fn a_release_is_had_by_the_job_that_grabbed_it_by_the_job_with_its_nzb_and_by_a_job_of_its_name()
     {
        let rig = rig().await;
        let linked = rig.release("g1", "Linked.S01E01", None).await;
        let served = rig.release("g2", "Served.S01E01", Some([7; 32])).await;
        let named = rig.release("g3", "Named.S01E01", None).await;
        let nobody = rig.release("g4", "Nobody.S01E01", None).await;
        rig.job(1, "whatever", "open", Some(linked), [1; 32]).await;
        rig.job(2, "another name", "open", None, [7; 32]).await;
        rig.job(3, "NAMED.s01e01", "completed", None, [3; 32]).await;
        let marks = rig
            .store
            .release_marks(&[linked, served, named, nobody, 9_999])
            .await
            .unwrap();
        assert_eq!(marks[&linked].job, nzo(1));
        assert_eq!(marks[&served].job, nzo(2));
        assert_eq!(marks[&named].job, nzo(3), "a name matches in any case");
        assert_eq!(marks[&named].standing, Standing::Completed);
        assert!(!marks.contains_key(&nobody));
        assert!(!marks.contains_key(&9_999));
        assert_eq!(rig.store.release_marks(&[]).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn of_several_jobs_the_one_not_finished_comes_first_then_the_completed_then_the_newest_failed()
     {
        let rig = rig().await;
        let release = rig.release("g1", "Same.S01E01", None).await;
        rig.job(1, "x", "failed", Some(release), [1; 32]).await;
        rig.job(2, "y", "failed", Some(release), [2; 32]).await;
        let first = rig.store.release_marks(&[release]).await.unwrap();
        assert_eq!(
            (first[&release].job.clone(), first[&release].standing),
            (nzo(2), Standing::Failed),
            "the newest of the failed"
        );
        rig.job(3, "z", "completed", Some(release), [3; 32]).await;
        let second = rig.store.release_marks(&[release]).await.unwrap();
        assert_eq!(
            (second[&release].job.clone(), second[&release].standing),
            (nzo(3), Standing::Completed)
        );
        rig.job(4, "w", "open", Some(release), [4; 32]).await;
        let third = rig.store.release_marks(&[release]).await.unwrap();
        assert_eq!(
            (third[&release].job.clone(), third[&release].standing),
            (nzo(4), Standing::Open),
            "a job that is running is the one the row follows"
        );
    }

    #[tokio::test]
    async fn a_mark_says_whether_the_job_was_grabbed_from_the_release_and_who_listed_it() {
        let rig = rig().await;
        let grabbed = rig.listed(3, "g1", "Same.S01E01", None).await;
        let copy = rig.listed(7, "g1", "Same.S01E01", None).await;
        rig.job(1, "whatever", "open", Some(grabbed), [1; 32]).await;
        let marks = rig.store.release_marks(&[grabbed, copy]).await.unwrap();
        assert_eq!(
            (marks[&grabbed].linked, marks[&grabbed].indexer),
            (true, 3),
            "the release the job was grabbed from"
        );
        assert_eq!(
            marks.len(),
            1,
            "a copy with another title has no mark of this job"
        );
        let named = rig.listed(7, "g2", "Whatever", None).await;
        let marks = rig.store.release_marks(&[named]).await.unwrap();
        assert_eq!(
            (
                marks[&named].job.clone(),
                marks[&named].linked,
                marks[&named].indexer
            ),
            (nzo(1), false, 7),
            "found by its name only: the job is called what the release is"
        );
    }

    #[tokio::test]
    async fn of_jobs_that_stand_alike_the_one_grabbed_from_the_release_comes_before_a_newer_one() {
        let rig = rig().await;
        let release = rig.release("g1", "Same.S01E01", None).await;
        rig.job(1, "x", "completed", Some(release), [1; 32]).await;
        rig.job(2, "same.s01e01", "completed", None, [2; 32]).await;
        let marks = rig.store.release_marks(&[release]).await.unwrap();
        assert_eq!(
            (marks[&release].job.clone(), marks[&release].linked),
            (nzo(1), true),
            "an upload of the same name is newer, and the release was grabbed for the older"
        );
        rig.job(3, "same.s01e01", "open", None, [3; 32]).await;
        let marks = rig.store.release_marks(&[release]).await.unwrap();
        assert_eq!(
            (marks[&release].job.clone(), marks[&release].linked),
            (nzo(3), false),
            "but a job that is running is the one the row follows, whoever added it"
        );
    }
}
