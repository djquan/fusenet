//! History as the SABnzbd API reads it: the finished rows newest first, the Tier 1 filters, the
//! cap on one read, the change counter, and the deletes and archive that touch it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::jobs_kit;

use common::{TempDir, nzo};
use fusenet_server::domain::{CategoryName, FailKind, JobRow, NzoId, Outcome, Phase, PhaseKind};
use fusenet_server::store::{
    Counted, HISTORY_LIMIT, HistoryQuery, Removal, Store, StoreError, Taking,
};
use jobs_kit::{Stage, add_waiting, at, completion, failure, open, post_input, reach, read};
use rusqlite::Connection;

async fn finish(store: &Store, n: u32, finished_at: i64, ok: bool) -> NzoId {
    let id = add_waiting(store, n).await;
    store.submit(&id, at(1)).await.unwrap();
    if ok {
        store.begin_moving(&id, post_input()).await.unwrap();
        let mut done = completion();
        done.finished = at(finished_at);
        store.complete(&id, done).await.unwrap();
    } else {
        let mut failed = failure(FailKind::Damaged);
        failed.finished = at(finished_at);
        store.fail(&id, failed).await.unwrap();
    }
    id
}

fn ids(rows: Vec<JobRow>) -> Vec<NzoId> {
    rows.into_iter().map(|row| row.nzo_id).collect()
}

fn query() -> HistoryQuery {
    HistoryQuery::default()
}

#[tokio::test]
async fn history_is_the_finished_jobs_newest_first_and_leaves_out_the_queue() {
    let dir = TempDir::new("history-order");
    let store = open(&dir);
    finish(&store, 1, 100, true).await;
    finish(&store, 2, 300, false).await;
    finish(&store, 3, 200, true).await;
    reach(&store, 4, Stage::Waiting).await;
    reach(&store, 5, Stage::Active).await;
    reach(&store, 6, Stage::Grabbing).await;

    let page = store.history(query()).await.unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(ids(page.jobs), [nzo(2), nzo(3), nzo(1)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn jobs_that_finish_in_the_same_second_are_newest_first_by_when_they_were_added() {
    let dir = TempDir::new("history-ties");
    let store = open(&dir);
    for n in 1..=4 {
        finish(&store, n, 100, true).await;
    }
    let page = store.history(query()).await.unwrap();
    assert_eq!(ids(page.jobs), [nzo(4), nzo(3), nzo(2), nzo(1)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn start_and_limit_page_through_history_and_the_total_does_not_change() {
    let dir = TempDir::new("history-paging");
    let store = open(&dir);
    for n in 1..=7 {
        finish(&store, n, i64::from(n) * 10, true).await;
    }
    let page = |start, limit| {
        let store = store.clone();
        async move {
            let page = store
                .history(HistoryQuery {
                    start,
                    limit,
                    ..query()
                })
                .await
                .unwrap();
            (page.total, ids(page.jobs))
        }
    };
    assert_eq!(page(0, 3).await, (7, vec![nzo(7), nzo(6), nzo(5)]));
    assert_eq!(page(3, 3).await, (7, vec![nzo(4), nzo(3), nzo(2)]));
    assert_eq!(page(6, 3).await, (7, vec![nzo(1)]));
    assert_eq!(page(7, 3).await, (7, Vec::new()));
    assert_eq!(
        page(0, 0).await.1.len(),
        7,
        "limit 0 is every row, up to the cap"
    );
    assert_eq!(page(2, 0).await.1.len(), 5);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn limit_zero_and_a_larger_limit_return_at_most_a_thousand_rows() {
    let dir = TempDir::new("history-cap");
    let store = open(&dir);
    let total = HISTORY_LIMIT + 5;
    {
        let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO job (nzo_id, content, name, output_dir, folder, category, priority, \
             position, pp, source, source_name, added, phase, outcome, storage, finished, \
             download_secs, postproc_secs, bytes_fetched, stage_log) \
             SELECT 'SABnzbd_nzo_' || printf('%08d', i), randomblob(32), 'job ' || i, '/o', \
             'f' || i, 'tv', 0, i, 3, 'upload', 'x.nzb', 1, 'finished', 'completed', '/o/f' || i, \
             i, 1, 1, 1, '[]' FROM n",
            [total],
        )
        .unwrap();
    }
    for limit in [0, HISTORY_LIMIT + 1, u32::MAX] {
        let page = store
            .history(HistoryQuery { limit, ..query() })
            .await
            .unwrap();
        assert_eq!(page.jobs.len(), HISTORY_LIMIT as usize, "limit {limit}");
        assert_eq!(page.total, u64::from(total), "the total counts every row");
    }
    let rest = store
        .history(HistoryQuery {
            start: HISTORY_LIMIT,
            limit: 0,
            ..query()
        })
        .await
        .unwrap();
    assert_eq!(rest.jobs.len(), 5);
    let few = store
        .history(HistoryQuery {
            limit: 12,
            ..query()
        })
        .await
        .unwrap();
    assert_eq!(few.jobs.len(), 12);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn history_filters_by_category_search_ids_and_failure() {
    let dir = TempDir::new("history-filters");
    let store = open(&dir);
    for n in 1..=6 {
        let id = add_waiting(&store, n).await;
        store.submit(&id, at(1)).await.unwrap();
        store.begin_moving(&id, post_input()).await.unwrap();
        store.complete(&id, completion()).await.unwrap();
    }
    let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
    for (n, category, name) in [
        (1, "tv", "Alpha.Show.S01E01"),
        (2, "tv", "Beta.Show.S01E02"),
        (3, "movies", "Alpha.Movie.2020"),
        (4, "*", "gamma_release"),
        (5, "tv", "100% Pure_Alpha"),
        (6, "music", "Delta"),
    ] {
        db.execute(
            "UPDATE job SET category = ?2, name = ?3 WHERE nzo_id = ?1",
            (nzo(n).as_str(), category, name),
        )
        .unwrap();
    }
    store
        .fail(
            &reach(&store, 7, Stage::Waiting).await,
            failure(FailKind::Io),
        )
        .await
        .unwrap();
    db.execute(
        "UPDATE job SET category = 'tv' WHERE nzo_id = ?1",
        [nzo(7).as_str()],
    )
    .unwrap();
    let found = |query: HistoryQuery| {
        let store = store.clone();
        async move {
            let page = store.history(query).await.unwrap();
            let mut found = ids(page.jobs);
            found.sort_by_key(|id| id.to_string());
            (page.total, found)
        }
    };
    let cat = |names: &[&str]| -> Vec<CategoryName> {
        names
            .iter()
            .map(|n| CategoryName::new(n).unwrap())
            .collect()
    };

    assert_eq!(found(query()).await.0, 7);
    assert_eq!(
        found(HistoryQuery {
            categories: cat(&["tv"]),
            ..query()
        })
        .await,
        (4, vec![nzo(1), nzo(2), nzo(5), nzo(7)])
    );
    assert_eq!(
        found(HistoryQuery {
            categories: cat(&["movies", "music"]),
            ..query()
        })
        .await,
        (2, vec![nzo(3), nzo(6)])
    );
    assert_eq!(
        found(HistoryQuery {
            categories: cat(&["*"]),
            ..query()
        })
        .await,
        (1, vec![nzo(4)])
    );
    assert_eq!(
        found(HistoryQuery {
            search: Some("ALPHA".into()),
            ..query()
        })
        .await,
        (3, vec![nzo(1), nzo(3), nzo(5)]),
        "a name has the text in it, whatever its case"
    );
    assert_eq!(
        found(HistoryQuery {
            search: Some("100%".into()),
            ..query()
        })
        .await,
        (1, vec![nzo(5)]),
        "a % in the search is a % and no wildcard"
    );
    assert_eq!(
        found(HistoryQuery {
            search: Some("a_r".into()),
            ..query()
        })
        .await,
        (1, vec![nzo(4)]),
        "a _ is a _ and no wildcard"
    );
    assert_eq!(
        found(HistoryQuery {
            search: Some("nothing like it".into()),
            ..query()
        })
        .await,
        (0, vec![])
    );
    assert_eq!(
        found(HistoryQuery {
            nzo_ids: vec![nzo(2), nzo(6), nzo(99)],
            ..query()
        })
        .await,
        (2, vec![nzo(2), nzo(6)])
    );
    assert_eq!(
        found(HistoryQuery {
            failed_only: true,
            ..query()
        })
        .await,
        (1, vec![nzo(7)])
    );
    assert_eq!(
        found(HistoryQuery {
            categories: cat(&["tv"]),
            search: Some("alpha".into()),
            nzo_ids: vec![nzo(1), nzo(2), nzo(3), nzo(7)],
            ..query()
        })
        .await,
        (1, vec![nzo(1)]),
        "the filters all apply"
    );
    store.shutdown().await.unwrap();
}

async fn named(store: &Store, dir: &TempDir, names: &[&str]) {
    let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
    for (n, name) in (1..).zip(names) {
        finish(store, n, i64::from(n), true).await;
        db.execute(
            "UPDATE job SET name = ?1 WHERE nzo_id = ?2",
            [name, nzo(n).as_str()],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn words_are_found_in_any_order_and_case_and_search_keeps_the_meaning_the_api_gives_it() {
    let dir = TempDir::new("history-words");
    let store = open(&dir);
    named(
        &store,
        &dir,
        &[
            "Midnight.at.the.Paper.Mill.S01E04",
            "Paper.Lanterns.2022",
            "Mill Road [1080p] 100%",
            "Élan.Vital.2019",
        ],
    )
    .await;
    let found = async |query: HistoryQuery| ids(store.history(query).await.unwrap().jobs);
    let words = |text: &str| HistoryQuery {
        words: text.split_whitespace().map(str::to_owned).collect(),
        ..query()
    };
    for (text, expected) in [
        ("paper mill", vec![nzo(1)]),
        ("mill PAPER", vec![nzo(1)]),
        ("paper.mill", vec![nzo(1)]),
        ("paper", vec![nzo(2), nzo(1)]),
        ("mill", vec![nzo(3), nzo(1)]),
        ("paper lighthouse", vec![]),
        ("élan", vec![nzo(4)]),
        ("ÉLAN vital", vec![nzo(4)]),
        ("[1080p]", vec![nzo(3)]),
        ("0% road", vec![nzo(3)]),
        ("*", vec![]),
        ("?", vec![]),
        ("[a-z]", vec![]),
        ("", vec![nzo(4), nzo(3), nzo(2), nzo(1)]),
    ] {
        assert_eq!(found(words(text)).await, expected, "{text:?}");
    }
    for (text, expected) in [("paper mill", vec![]), ("PAPER.mill", vec![nzo(1)])] {
        let search = HistoryQuery {
            search: Some(text.to_owned()),
            ..query()
        };
        assert_eq!(found(search).await, expected, "search={text:?}");
    }
    store.shutdown().await.unwrap();
}

/// The writer may have a long commit before it, as when a download fills the disk, and a page that is
/// only read has nothing to write.
#[tokio::test]
async fn reading_failures_is_read_only_and_dismissal_survives_restart() {
    let dir = TempDir::new("history-dismiss");
    let store = open(&dir);
    let first = finish(&store, 1, 100, false).await;
    let before = store.stats();
    assert_eq!(store.pending_failures(1, 5).await.unwrap().total, 1);
    assert_eq!(store.stats(), before);
    assert!(!store.dismiss_failure(&first, at(99).secs()).await.unwrap());
    assert!(store.dismiss_failure(&first, at(100).secs()).await.unwrap());
    assert!(!store.dismiss_failure(&first, at(100).secs()).await.unwrap());
    store.shutdown().await.unwrap();
    let store = open(&dir);
    assert_eq!(store.pending_failures(1, 5).await.unwrap().total, 0);
    assert!(store.job(&first).await.unwrap().is_some());
    finish(&store, 2, 200, false).await;
    assert_eq!(store.pending_failures(1, 5).await.unwrap().total, 1);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_bulk_act_takes_the_jobs_that_were_counted_or_none() {
    let dir = TempDir::new("history-counted");
    let store = open(&dir);
    for n in 1..=3 {
        finish(&store, n, i64::from(n) * 100, false).await;
    }
    let locked = add_waiting(&store, 4).await;
    // `failure` ends at 400.
    store
        .fail(&locked, failure(FailKind::WrongPassword))
        .await
        .unwrap();
    finish(&store, 5, 500, true).await;
    let count = async |taking| store.count_history(query(), taking).await.unwrap();
    let take = async |taking, counted| {
        store
            .counted_history(query(), taking, counted)
            .await
            .unwrap()
    };

    let failed = count(Taking::Failed).await;
    let retryable = count(Taking::Retryable).await;
    let completed = count(Taking::Completed).await;
    assert_eq!((failed.jobs, retryable.jobs, completed.jobs), (4, 3, 1));
    assert_eq!(
        Counted::parse(&failed.to_string()),
        Some(failed),
        "the page writes it into a button and reads it back"
    );
    for odd in ["", "4", "4.400", "4.400.zz", "4.400.1.1", "-1.400.1"] {
        assert_eq!(Counted::parse(odd), None, "{odd:?}");
    }
    let all = Some(vec![nzo(4), nzo(3), nzo(2), nzo(1)]);
    assert_eq!(take(Taking::Failed, failed).await, all);
    assert_eq!(
        take(Taking::Retryable, retryable).await,
        Some(vec![nzo(3), nzo(2), nzo(1)])
    );
    assert_eq!(
        take(Taking::Completed, failed).await,
        None,
        "a count of others"
    );

    finish(&store, 6, 600, false).await;
    assert_eq!(
        take(Taking::Failed, failed).await,
        all,
        "a job that failed after the count is not taken, and does not stop the act"
    );

    // One that joins with a time from before the count: it was in the archive.
    let old = finish(&store, 7, 150, false).await;
    assert_eq!(take(Taking::Failed, failed).await, None);
    store
        .delete_history(std::slice::from_ref(&old), Removal::Archive)
        .await
        .unwrap();
    assert_eq!(take(Taking::Failed, failed).await, all);

    // As many as before, and another one: the number alone would not tell.
    store
        .delete_history(&[nzo(2)], Removal::Delete)
        .await
        .unwrap();
    assert_eq!(take(Taking::Failed, failed).await, None);
    store.unarchive(&old).await.unwrap();
    assert_eq!(count(Taking::Failed).await.jobs, 5);
    assert_eq!(take(Taking::Failed, failed).await, None);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_archived_job_is_in_the_archive_view_and_not_in_the_default_one() {
    let dir = TempDir::new("history-archive");
    let store = open(&dir);
    let shown = finish(&store, 1, 100, true).await;
    let hidden = finish(&store, 2, 200, true).await;
    let gone = finish(&store, 3, 300, false).await;
    let removed = store
        .delete_history(std::slice::from_ref(&hidden), Removal::Archive)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].row.nzo_id, hidden);
    assert_eq!(
        ids(store.history(query()).await.unwrap().jobs),
        [gone.clone(), shown]
    );
    let archive = store
        .history(HistoryQuery {
            archived: true,
            ..query()
        })
        .await
        .unwrap();
    assert_eq!(
        (archive.total, ids(archive.jobs)),
        (1, vec![hidden.clone()])
    );
    assert!(read(&store, &hidden).await.archived);
    assert!(
        store
            .delete_history(&[hidden], Removal::Archive)
            .await
            .unwrap()
            .is_empty(),
        "archiving an archived job is not a removal"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_counter_counts_each_change_of_history_and_no_other() {
    let dir = TempDir::new("history-counter");
    let store = open(&dir);
    let mut seen = store.history_counter().await.unwrap();
    assert_eq!(seen, 0);
    let queued = add_waiting(&store, 1).await;
    store.submit(&queued, at(1)).await.unwrap();
    store.set_paused(&queued, true).await.unwrap();
    store
        .hold(&queued, jobs_kit::busy_hold(), jobs_kit::progress(1, 1))
        .await
        .unwrap();
    store.release(&queued).await.unwrap();
    store.set_paused(&queued, false).await.unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(
        now, seen,
        "nothing in history changed while the job was in the queue"
    );

    store.submit(&queued, at(2)).await.unwrap();

    store.begin_moving(&queued, post_input()).await.unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1, "a job the server is moving shows in history");
    seen = now;
    store.complete(&queued, completion()).await.unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1);
    seen = now;

    let doomed = reach(&store, 2, Stage::Waiting).await;
    store
        .fail(&doomed, failure(FailKind::Damaged))
        .await
        .unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1);
    seen = now;

    store.retry(&doomed, nzo(3), at(9), None).await.unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1, "a retry takes a row out of history");
    seen = now;

    store
        .delete_history(std::slice::from_ref(&queued), Removal::Archive)
        .await
        .unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1);
    seen = now;
    store
        .delete_history(std::slice::from_ref(&queued), Removal::Delete)
        .await
        .unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(now, seen + 1);
    seen = now;

    store
        .delete_history(&[queued], Removal::Delete)
        .await
        .unwrap();
    store.delete_queued(&[nzo(3)]).await.unwrap();
    let now = store.history_counter().await.unwrap();
    assert_eq!(
        now, seen,
        "a delete that removed nothing from history is no change"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_counter_survives_a_restart_and_a_burst_of_changes_counts_each() {
    let dir = TempDir::new("history-counter-burst");
    let store = open(&dir);
    let mut ids = Vec::new();
    for n in 1..=10 {
        ids.push(reach(&store, n, Stage::Waiting).await);
    }
    let fails = ids
        .iter()
        .map(|id| store.fail(id, failure(FailKind::Io)))
        .collect::<Vec<_>>();
    for result in futures_util::future::join_all(fails).await {
        result.unwrap();
    }
    assert_eq!(store.history_counter().await.unwrap(), 10);
    store.shutdown().await.unwrap();
    let store = open(&dir);
    assert_eq!(store.history_counter().await.unwrap(), 10);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_queue_delete_gives_back_the_rows_it_deleted_and_skips_the_rest() {
    let dir = TempDir::new("history-delete-queued");
    let store = open(&dir);
    let waiting = reach(&store, 1, Stage::Waiting).await;
    let active = reach(&store, 2, Stage::Active).await;
    let grabbing = reach(&store, 3, Stage::Grabbing).await;
    let done = reach(&store, 4, Stage::Completed).await;
    let before = (read(&store, &waiting).await, read(&store, &active).await);

    let removed = store
        .delete_queued(&[
            waiting.clone(),
            nzo(99),
            done.clone(),
            active.clone(),
            grabbing.clone(),
            waiting.clone(),
        ])
        .await
        .unwrap();
    let rows: Vec<_> = removed.iter().map(|removed| removed.row.clone()).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], before.0);
    assert_eq!(rows[1], before.1);
    assert_eq!(rows[2].nzo_id, grabbing);
    for id in [&waiting, &active, &grabbing] {
        assert_eq!(store.job(id).await.unwrap(), None);
    }
    assert!(
        store.job(&done).await.unwrap().is_some(),
        "history is not the queue"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_history_delete_gives_back_the_rows_and_skips_what_is_not_in_history() {
    let dir = TempDir::new("history-delete");
    let store = open(&dir);
    let done = reach(&store, 1, Stage::Completed).await;
    let bad = reach(&store, 2, Stage::Failed).await;
    let waiting = reach(&store, 3, Stage::Waiting).await;
    let moving = reach(&store, 4, Stage::Moving).await;

    let removed = store
        .delete_history(
            &[
                done.clone(),
                waiting.clone(),
                bad.clone(),
                nzo(99),
                moving.clone(),
            ],
            Removal::Delete,
        )
        .await
        .unwrap();
    assert_eq!(
        removed
            .iter()
            .map(|r| r.row.nzo_id.clone())
            .collect::<Vec<_>>(),
        [done.clone(), bad.clone()]
    );
    assert!(matches!(
        removed[1].row.phase,
        Phase::Finished(Outcome::Failed {
            kind: FailKind::Incomplete,
            ..
        })
    ));
    assert_eq!(store.job(&done).await.unwrap(), None);
    assert_eq!(store.job(&bad).await.unwrap(), None);
    assert_eq!(read(&store, &waiting).await.kind(), PhaseKind::Waiting);
    assert_eq!(
        read(&store, &moving).await.kind(),
        PhaseKind::Active,
        "a job the server is still moving is a queue job to delete"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_delete_says_whether_the_target_and_the_nzb_are_shared_with_another_row() {
    let dir = TempDir::new("history-shared");
    let store = open(&dir);
    let alone = reach(&store, 1, Stage::Completed).await;
    let twin_a = reach(&store, 2, Stage::Completed).await;
    let twin_b = reach(&store, 3, Stage::Failed).await;
    let archived_twin = reach(&store, 4, Stage::Archived).await;
    let same_nzb_queued = reach(&store, 5, Stage::Waiting).await;
    let same_nzb_failed = reach(&store, 6, Stage::Failed).await;
    let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
    // 2, 3 and 4 name one folder (3 and 4 with another case); 5 and 6 share the NZB of 1.
    db.execute(
        "UPDATE job SET output_dir = '/data/complete/tv', folder = 'Twin' WHERE nzo_id = ?1",
        [twin_a.as_str()],
    )
    .unwrap();
    db.execute(
        "UPDATE job SET output_dir = '/data/complete/tv', folder = 'TWIN' WHERE nzo_id IN (?1, ?2)",
        [twin_b.as_str(), archived_twin.as_str()],
    )
    .unwrap();
    db.execute(
        "UPDATE job SET content = (SELECT content FROM job WHERE nzo_id = ?1) \
         WHERE nzo_id IN (?2, ?3)",
        [
            alone.as_str(),
            same_nzb_queued.as_str(),
            same_nzb_failed.as_str(),
        ],
    )
    .unwrap();

    let flags = |id: &NzoId, how: Removal| {
        let store = store.clone();
        let id = id.clone();
        async move {
            let removed = store.delete_history(&[id], how).await.unwrap();
            (removed[0].target_shared, removed[0].content_shared)
        }
    };
    assert_eq!(
        flags(&alone, Removal::Archive).await,
        (false, true),
        "a queued job has its NZB"
    );
    assert_eq!(flags(&twin_a, Removal::Archive).await, (true, false));
    assert_eq!(
        flags(&twin_b, Removal::Delete).await,
        (true, false),
        "a twin that is archived still names the folder"
    );
    assert_eq!(
        flags(&archived_twin, Removal::Delete).await,
        (true, false),
        "twin_a, still there archived, names it too"
    );
    assert_eq!(
        flags(&twin_a, Removal::Delete).await,
        (false, false),
        "the last one of its folder"
    );
    store
        .delete_queued(std::slice::from_ref(&same_nzb_queued))
        .await
        .unwrap();
    assert_eq!(
        flags(&alone, Removal::Delete).await,
        (false, false),
        "a failed job with the same NZB is finished, and finished jobs do not need it"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_retry_makes_the_new_row_last_and_a_taken_id_leaves_the_old_row_in_history() {
    let dir = TempDir::new("history-retry");
    let store = open(&dir);
    let bad = reach(&store, 1, Stage::Failed).await;
    for n in 2..=3 {
        reach(&store, n, Stage::Waiting).await;
    }
    let before = read(&store, &bad).await;

    let taken = store.retry(&bad, nzo(2), at(1), None).await.unwrap_err();
    assert!(matches!(taken, StoreError::DuplicateNzoId(id) if id == nzo(2)));
    assert_eq!(
        read(&store, &bad).await,
        before,
        "the old row is still there"
    );

    store.retry(&bad, nzo(4), at(100), None).await.unwrap();
    assert_eq!(store.job(&bad).await.unwrap(), None);
    let fresh = read(&store, &nzo(4)).await;
    assert_eq!(fresh.kind(), PhaseKind::Waiting);
    assert_eq!(fresh.nzb(), before.nzb());
    assert_eq!(fresh.added, at(100));
    let order = ids(store.queue(0, 10).await.unwrap());
    assert_eq!(order, [nzo(2), nzo(3), nzo(4)], "last in the queue");
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn many_retries_are_one_write_in_the_order_asked_and_their_links_are_due_a_second_apart() {
    let dir = TempDir::new("history-retry-each");
    let store = open(&dir);
    let nzb = reach(&store, 1, Stage::Failed).await;
    let link = reach(&store, 2, Stage::FailedFetch).await;
    let done = reach(&store, 3, Stage::Completed).await;
    let other_link = reach(&store, 4, Stage::FailedFetch).await;
    let waits = reach(&store, 5, Stage::Waiting).await;
    let before = [read(&store, &nzb).await, read(&store, &link).await];

    let taken = store
        .retry_each(
            vec![(nzb.clone(), nzo(11)), (link.clone(), waits.clone())],
            at(100),
        )
        .await
        .unwrap_err();
    assert!(matches!(taken, StoreError::DuplicateNzoId(id) if id == waits));
    assert_eq!(
        [read(&store, &nzb).await, read(&store, &link).await],
        before,
        "the first job is as it was too: they change places together or not at all"
    );
    assert_eq!(store.job(&nzo(11)).await.unwrap(), None);

    let commands = store.stats().commands;
    let made = store
        .retry_each(
            vec![
                (other_link.clone(), nzo(14)),
                (done.clone(), nzo(13)),
                (nzo(99), nzo(19)),
                (nzb.clone(), nzo(11)),
                (link.clone(), nzo(12)),
            ],
            at(100),
        )
        .await
        .unwrap();
    assert_eq!(
        made,
        [nzo(14), nzo(11), nzo(12)],
        "a completed job and one that is not there are passed over"
    );
    assert_eq!(store.stats().commands, commands + 1);
    assert!(store.job(&done).await.unwrap().is_some());
    for old in [&nzb, &link, &other_link] {
        assert_eq!(store.job(old).await.unwrap(), None, "{old}");
    }
    let due = async |id: NzoId| match read(&store, &id).await.phase {
        Phase::Grabbing { next_try, .. } => next_try,
        phase => panic!("{id} is not fetching: {phase:?}"),
    };
    assert_eq!([due(nzo(14)).await, due(nzo(12)).await], [at(100), at(101)]);
    let order = ids(store.queue(0, 10).await.unwrap());
    assert_eq!(order, [waits, nzo(14), nzo(11), nzo(12)]);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_retry_resumes_from_what_was_fetched_unless_the_journal_is_untrusted() {
    let dir = TempDir::new("history-retry-journal");
    let store = open(&dir);
    for n in 1..=2 {
        let id = add_waiting(&store, n).await;
        store.submit(&id, at(1)).await.unwrap();
        store
            .record_progress(&id, jobs_kit::progress(5_000, 1))
            .await
            .unwrap();
        store
            .fail(&id, failure(FailKind::Incomplete))
            .await
            .unwrap();
    }
    assert_eq!(store.distrust_journals().await.unwrap(), 2);
    let trusted = {
        let id = add_waiting(&store, 4).await;
        store
            .record_progress(&id, jobs_kit::progress(5_000, 0))
            .await
            .unwrap();
        store
            .fail(&id, failure(FailKind::Incomplete))
            .await
            .unwrap();
        id
    };
    store.retry(&nzo(1), nzo(11), at(5), None).await.unwrap();
    store.retry(&trusted, nzo(14), at(5), None).await.unwrap();
    assert_eq!(
        read(&store, &nzo(11)).await.bytes_done,
        0,
        "an untrusted journal starts over"
    );
    assert_eq!(read(&store, &nzo(14)).await.bytes_done, 5_000);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_power_loss_rule_marks_failed_jobs_that_have_an_nzb_once() {
    let dir = TempDir::new("history-distrust");
    let store = open(&dir);
    let with_nzb = reach(&store, 1, Stage::Failed).await;
    let fetch = reach(&store, 2, Stage::FailedFetch).await;
    let done = reach(&store, 3, Stage::Completed).await;
    let waiting = reach(&store, 4, Stage::Waiting).await;
    let before: Vec<_> = [&fetch, &done, &waiting].map(|id| id.clone()).to_vec();
    let mut snapshot = Vec::new();
    for id in &before {
        snapshot.push(read(&store, id).await);
    }

    assert_eq!(store.distrust_journals().await.unwrap(), 1);
    assert!(matches!(
        read(&store, &with_nzb).await.phase,
        Phase::Finished(Outcome::Failed {
            journal_untrusted: true,
            ..
        })
    ));
    for (id, row) in before.iter().zip(snapshot) {
        assert_eq!(
            read(&store, id).await,
            row,
            "{id} is not a failed job with an NZB"
        );
    }
    assert_eq!(
        store.distrust_journals().await.unwrap(),
        0,
        "marking again marks nothing"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_history_that_is_not_a_store_of_jobs_is_an_error_and_not_a_missing_row() {
    let dir = TempDir::new("history-corrupt");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::Completed).await;
    let db = Connection::open(dir.path().join("fusenet.db")).unwrap();
    db.execute("UPDATE job SET fail_kind = 'damaged'", [])
        .unwrap();
    let error = store.history(query()).await.unwrap_err();
    assert!(
        matches!(&error, StoreError::CorruptRow { nzo_id, .. } if nzo_id == id.as_str()),
        "{error:?}"
    );
    let error = store.job(&id).await.unwrap_err();
    assert!(matches!(error, StoreError::CorruptRow { .. }));
    store.shutdown().await.unwrap();
}
