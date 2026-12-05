//! What the store does for the edits of a job that the SABnzbd API makes: the change lands on
//! every stage the queue lists, changes nothing else of the row, and is on disk after a restart.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod jobs_kit;

use common::{TempDir, nzo};
use fusenet_server::domain::{CategoryName, JobRow, NzoId, PhaseKind, Pp, Priority, Target};
use fusenet_server::store::{CategoryChange, Store, StoreError};
use jobs_kit::{Stage, add_waiting, open, reach, read};

const LISTED: [Stage; 7] = [
    Stage::Grabbing,
    Stage::Waiting,
    Stage::PausedWaiting,
    Stage::HeldServers,
    Stage::HeldDisk,
    Stage::HeldBusy,
    Stage::Active,
];

#[tokio::test]
async fn a_pp_change_lands_on_every_stage_the_queue_lists_changes_nothing_else_and_survives_a_restart()
 {
    let dir = TempDir::new("edit-pp");
    let store = open(&dir);
    let mut changed = Vec::new();
    for (n, stage) in (1..).zip(LISTED) {
        let id = reach(&store, n, stage).await;
        let before = read(&store, &id).await;
        assert_ne!(before.pp, Pp::Download, "{stage:?}");
        store.set_pp(&id, Pp::Download).await.unwrap();
        let mut expected = before;
        expected.pp = Pp::Download;
        assert_eq!(read(&store, &id).await, expected, "{stage:?}");
        changed.push((id, expected));
    }
    store.shutdown().await.unwrap();

    let store = open(&dir);
    for (id, expected) in changed {
        assert_eq!(read(&store, &id).await, expected);
    }
    store.shutdown().await.unwrap();
}

fn movies() -> CategoryName {
    CategoryName::new("movies").unwrap()
}

fn folder_of(row: &JobRow) -> (String, String) {
    let target = &row.nzb().unwrap().target;
    (
        target.output_dir.display().to_string(),
        target.folder.clone(),
    )
}

fn asked(output_dir: &str, folder: &str) -> Option<Target> {
    Some(Target {
        output_dir: output_dir.into(),
        folder: folder.into(),
    })
}

async fn order(store: &Store) -> Vec<NzoId> {
    store
        .queue(0, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.nzo_id)
        .collect()
}

#[tokio::test]
async fn a_rename_sets_the_name_and_the_passwords_it_is_given_and_nothing_else() {
    let dir = TempDir::new("edit-rename");
    let store = open(&dir);
    for (n, stage) in (1..).zip(LISTED) {
        let id = reach(&store, n, stage).await;
        let before = read(&store, &id).await;

        store
            .rename(&id, "New.Name".into(), None, None)
            .await
            .unwrap();
        let mut expected = before.clone();
        expected.name = "New.Name".into();
        assert_eq!(read(&store, &id).await, expected, "{stage:?}: no passwords");

        store
            .rename(
                &id,
                "Newer".into(),
                Some(vec!["a".into(), "b".into()]),
                None,
            )
            .await
            .unwrap();
        expected.name = "Newer".into();
        expected.passwords = vec!["a".into(), "b".into()];
        assert_eq!(
            read(&store, &id).await,
            expected,
            "{stage:?}: two passwords"
        );

        store
            .rename(&id, "Newer".into(), Some(Vec::new()), None)
            .await
            .unwrap();
        expected.passwords = Vec::new();
        assert_eq!(read(&store, &id).await, expected, "{stage:?}: cleared");
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_rename_that_asks_for_a_folder_gets_the_first_free_one_as_a_retarget_does() {
    let dir = TempDir::new("edit-rename-folder");
    let store = open(&dir);
    let out = "/data/complete/tv";
    let ids = [
        add_waiting(&store, 1).await,
        add_waiting(&store, 2).await,
        add_waiting(&store, 3).await,
    ];
    for (id, (name, folder, got)) in ids.iter().zip([
        ("Same", "Same", "Same"),
        ("Same", "Same", "Same.1"),
        ("SAME", "SAME", "SAME.2"),
    ]) {
        store
            .rename(id, name.into(), None, asked(out, folder))
            .await
            .unwrap();
        let row = read(&store, id).await;
        assert_eq!(row.name, name);
        assert_eq!(folder_of(&row), (out.to_owned(), got.to_owned()), "{name}");
    }

    store
        .rename(&ids[0], "Same, said again".into(), None, asked(out, "Same"))
        .await
        .unwrap();
    assert_eq!(
        folder_of(&read(&store, &ids[0]).await).1,
        "Same",
        "a job that asks for the folder it has keeps it"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_rename_does_not_take_a_folder_that_exists_on_disk() {
    let dir = TempDir::new("edit-rename-disk");
    let out = dir.path().join("out");
    std::fs::create_dir_all(out.join("Taken")).unwrap();
    let store = open(&dir);
    let id = add_waiting(&store, 1).await;
    store
        .rename(
            &id,
            "Taken".into(),
            None,
            asked(out.to_str().unwrap(), "Taken"),
        )
        .await
        .unwrap();
    assert_eq!(
        folder_of(&read(&store, &id).await),
        (out.display().to_string(), "Taken.1".to_owned())
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_rename_that_asks_for_a_folder_for_a_job_with_no_nzb_is_refused_and_writes_nothing() {
    let dir = TempDir::new("edit-rename-grabbing");
    let store = open(&dir);
    let id = reach(&store, 1, Stage::Grabbing).await;
    let before = read(&store, &id).await;
    let refused = store
        .rename(&id, "New".into(), None, asked("/data/complete/tv", "New"))
        .await;
    assert!(
        matches!(
            &refused,
            Err(StoreError::JobMoved {
                found: PhaseKind::Grabbing,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(read(&store, &id).await, before);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_category_change_gives_the_job_the_category_the_level_the_priority_and_the_folder_asked_for()
 {
    let dir = TempDir::new("edit-category");
    let store = open(&dir);
    let id = add_waiting(&store, 1).await;
    let before = read(&store, &id).await;
    store
        .change_category(
            &id,
            CategoryChange {
                category: movies(),
                pp: Pp::Repair,
                priority: Priority::High,
                target: asked("/data/complete/films", "Show.1"),
            },
        )
        .await
        .unwrap();
    let row = read(&store, &id).await;
    assert_eq!(
        (row.category.as_str(), row.pp, row.priority),
        ("movies", Pp::Repair, Priority::High)
    );
    assert_eq!(
        folder_of(&row),
        ("/data/complete/films".to_owned(), "Show.1".to_owned())
    );
    assert_eq!(
        JobRow {
            category: before.category.clone(),
            pp: before.pp,
            priority: before.priority,
            position: before.position,
            phase: before.phase.clone(),
            ..row
        },
        before,
        "nothing else changes"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_category_change_with_no_folder_keeps_the_job_where_the_engine_has_it() {
    let dir = TempDir::new("edit-category-begun");
    let store = open(&dir);
    for (n, stage) in (1..).zip(LISTED) {
        let id = reach(&store, n, stage).await;
        let before = read(&store, &id).await;
        store
            .change_category(
                &id,
                CategoryChange {
                    category: movies(),
                    pp: Pp::Download,
                    priority: Priority::Normal,
                    target: None,
                },
            )
            .await
            .unwrap();
        let row = read(&store, &id).await;
        assert_eq!(row.phase, before.phase, "{stage:?}");
        assert_eq!(
            (row.category.as_str(), row.pp),
            ("movies", Pp::Download),
            "{stage:?}"
        );
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_category_change_takes_the_first_free_folder_in_the_new_directory() {
    let dir = TempDir::new("edit-category-folder");
    let store = open(&dir);
    let first = add_waiting(&store, 1).await;
    let second = add_waiting(&store, 2).await;
    store
        .retarget(
            &second,
            Target {
                output_dir: "/data/complete/films".into(),
                folder: "Show.1".into(),
            },
        )
        .await
        .unwrap();
    store
        .change_category(
            &first,
            CategoryChange {
                category: movies(),
                pp: Pp::Unpack,
                priority: Priority::Normal,
                target: asked("/data/complete/films", "Show.1"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        folder_of(&read(&store, &first).await),
        ("/data/complete/films".to_owned(), "Show.1.1".to_owned())
    );
    assert_eq!(
        folder_of(&read(&store, &second).await).1,
        "Show.1",
        "the other job keeps its folder"
    );
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_job_that_changes_priority_with_its_category_goes_where_set_priority_puts_it() {
    let dir = TempDir::new("edit-category-priority");
    let store = open(&dir);
    for n in 1..=5 {
        add_waiting(&store, n).await;
    }
    let change = |priority| CategoryChange {
        category: movies(),
        pp: Pp::Unpack,
        priority,
        target: None,
    };
    store
        .change_category(&nzo(3), change(Priority::Force))
        .await
        .unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(3), nzo(1), nzo(2), nzo(4), nzo(5)]
    );
    store
        .change_category(&nzo(2), change(Priority::Low))
        .await
        .unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(3), nzo(1), nzo(4), nzo(5), nzo(2)]
    );
    store
        .change_category(&nzo(4), change(Priority::Normal))
        .await
        .unwrap();
    assert_eq!(
        order(&store).await,
        [nzo(3), nzo(1), nzo(4), nzo(5), nzo(2)],
        "the priority a job has is not a change, and it keeps its place"
    );
    store.shutdown().await.unwrap();
}
