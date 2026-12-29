//! What the watcher does when a job ends: it files the videos of a completed job in the library,
//! blocks the release of one that failed or was taken away, and looks again. Everything is real:
//! a job is downloaded from an NNTP server by the engine, the watcher steps on the real store, and
//! a test waits for the job's row and never for a time. The library is the series category's
//! folder: a series grab's job is published in its incoming folder, and the import renames each
//! video from there to the show's folder.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit::PATIENCE;
use crate::dispatch_kit::declaring;
use crate::series_kit::{DAY, OFFICE};
use crate::series_watch_kit::{Spec, World, files_below, pack, release};

use fusenet_server::collect::INCOMING;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use fusenet_config::HistoryRetention;
use fusenet_server::add::Wanted;
use fusenet_server::add::choice::choose;
use fusenet_server::dispatch::JobChange;
use fusenet_server::domain::{
    BlockReason, EpisodeState, FailKind, GrabOutcome, SeriesId, SeriesTarget, Timestamp,
};
use fusenet_server::retry::{Retried, Retrier};
use fusenet_server::series::Watch;
use fusenet_server::store::{Removal, SeriesGrab};
use fusenet_testserver::{ErrorReply, FakeShow, Faults, IndexerFaults};
use fusenet_tv::{Quality, Resolution, Source};

const TVDB: u32 = 73_244;
const E1: &str = "The.Office.S01E01.1080p.WEB.h264-FUSE";

/// Where an episode of the show goes in the library.
const PILOT: &str =
    "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [1080p WEB-DL].mkv";

fn web_1080() -> Quality {
    Quality {
        resolution: Resolution::R1080,
        source: Source::WebDl,
    }
}

/// A show that has three episodes of its first season out.
fn show(now: i64) -> FakeShow {
    FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(now - 30 * DAY))
        .episode(1, 2, "Diversity Day", Some(now - 20 * DAY))
        .episode(1, 3, "Health Care", Some(now - 10 * DAY))
}

/// A world with one video, the pilot, on a release of the show, and the show added.
async fn pilot(spec: Spec) -> (World, SeriesId) {
    let w = World::start(spec).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add_all(OFFICE).await;
    (w, id)
}

/// The grab of the one release, the job's end waited for, and the row of its history.
async fn grabbed_and_completed(w: &mut World) -> (SeriesGrab, std::path::PathBuf) {
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    let row = w.completed(&grab.nzo_id).await;
    let folder = w.folder_of(&row);
    (grab, folder)
}

/// What the store holds of the file of an episode: its path below the library, and its size.
async fn file_of(w: &World, id: SeriesId, season: u16, number: u16) -> Option<(String, u64)> {
    let rows = w.store.series_episodes(id).await.unwrap().unwrap();
    let episode = rows
        .episodes
        .iter()
        .find(|e| (e.season, e.number) == (season, number))
        .unwrap();
    episode
        .file
        .as_ref()
        .map(|file| (file.path.display().to_string(), file.size))
}

async fn imported_one(in_complete: bool) {
    let mut spec = Spec::new(&[("The.Office.S01E01.mkv", 30_000)]);
    spec.library_in_complete = in_complete;
    let (mut w, id) = pilot(spec).await;
    assert!(
        w.library.is_dir() != in_complete,
        "a library below complete_dir is not there before a job"
    );
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    assert_eq!(
        folder.parent(),
        Some(w.library.join(INCOMING).as_path()),
        "the job is published in the library's incoming folder"
    );
    assert!(folder.join("The.Office.S01E01.mkv").is_file());
    assert!(w.library_files().is_empty(), "nothing before the step");

    w.step().await;

    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(fs::read(w.library.join(PILOT)).unwrap(), w.video(0));
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Have(web_1080()),
        "the quality the release's name said"
    );
    assert_eq!(
        file_of(&w, id, 1, 1).await,
        Some((PILOT.to_owned(), 30_000))
    );
    let settled = w.grab(&grab.nzo_id).await;
    assert!(settled.settled.is_some());
    assert_eq!(
        w.grab_end(&grab.nzo_id),
        (Some("imported".to_owned()), 0, None)
    );
    assert!(w.live_grabs().await.is_empty());
    assert!(
        !folder.exists(),
        "every video of the job's folder was imported, so the folder goes"
    );
    assert!(w.incoming_files().is_empty());
    assert_eq!(
        files_below(&w.places.path().join("complete")),
        if in_complete {
            vec![format!("series/{PILOT}")]
        } else {
            Vec::new()
        },
        "nothing of the job is anywhere else"
    );
    assert!(w.blocks(id).is_empty());
    assert_eq!(w.queued().await, 0);

    // The step again, and a day on: nothing moves, nothing is settled twice.
    w.step().await;
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.grab(&grab.nzo_id).await, settled);
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.downloaded(), [E1]);
}

#[tokio::test]
async fn a_completed_jobs_video_lands_at_its_exact_library_path_and_the_episode_is_had() {
    imported_one(false).await;
}

#[tokio::test]
async fn a_library_below_complete_dir_is_made_by_the_first_job_and_filed_the_same() {
    imported_one(true).await;
}

#[tokio::test]
async fn a_season_pack_is_filed_episode_by_episode_and_a_sample_is_left_out() {
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.1080p.WEB-FUSE.mkv", 10_000),
        ("The.Office.S01E02.1080p.WEB-FUSE.mkv", 11_000),
        ("The.Office.S01E03.1080p.WEB-FUSE.mkv", 12_000),
        ("the.office.sample.mkv", 2_000),
        ("the.office.s01.nfo", 500),
    ]))
    .await;
    w.tvmaze.set_shows(vec![show(w.now())]);
    let season = "The.Office.S01.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![pack(season, Some(TVDB), 1, w.nzb_all())]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    assert_eq!(grab.title, season);
    let row = w.completed(&grab.nzo_id).await;
    let folder = w.folder_of(&row);

    w.step().await;

    let season_dir = "The Office (2005)/Season 01";
    assert_eq!(
        w.library_files(),
        [
            format!("{season_dir}/The Office (2005) - S01E01 - Pilot [1080p WEB-DL].mkv"),
            format!("{season_dir}/The Office (2005) - S01E02 - Diversity Day [1080p WEB-DL].mkv"),
            format!("{season_dir}/The Office (2005) - S01E03 - Health Care [1080p WEB-DL].mkv"),
        ]
    );
    for (number, file) in [(1, 0), (2, 1), (3, 2)] {
        assert_eq!(w.state(id, 1, number).await, EpisodeState::Have(web_1080()));
        let path = w
            .library_files()
            .into_iter()
            .find(|path| path.contains(&format!("S01E0{number}")))
            .unwrap();
        assert_eq!(fs::read(w.library.join(path)).unwrap(), w.video(file));
    }
    assert!(w.live_grabs().await.is_empty());
    assert!(w.blocks(id).is_empty());
    assert!(
        !folder.exists(),
        "the videos are imported, and the sample is no video to keep"
    );
}

#[tokio::test]
async fn a_sample_is_never_the_episode_however_large() {
    let (mut w, id) = pilot(Spec::new(&[
        ("The.Office.S01E01.mkv", 2_000),
        ("The.Office.S01E01.sample.mkv", 30_000),
    ]))
    .await;
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb_all())]);
    let (_, _folder) = grabbed_and_completed(&mut w).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(
        file_of(&w, id, 1, 1).await,
        Some((PILOT.to_owned(), 2_000)),
        "the episode, not the larger sample"
    );
}

/// The archive of the best release says that it unpacks to a pebibyte. Its job fails, so the release is
/// blocked and the episode comes from another.
#[tokio::test]
async fn a_release_that_claims_more_than_the_disk_has_is_blocked_and_another_is_grabbed() {
    let next = "The.Office.S01E01.720p.WEB.h264-FUSE";
    let video = b"the pilot".repeat(2_000);
    let mut w = World::start(Spec {
        posted: vec![
            ("8f3a01.rar".to_owned(), declaring(1 << 50)),
            ("The.Office.S01E01.720p.WEB.mkv".to_owned(), video.clone()),
        ],
        ..Spec::new(&[])
    })
    .await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(next, Some(TVDB), 1, 1, w.nzb(1)),
    ]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    assert_eq!(w.live_titles().await, [E1]);
    w.failed(&w.live_grabs().await[0].nzo_id).await;
    w.step().await;
    assert_eq!(
        w.blocks(id),
        [(E1.to_owned(), "failed: disk_full".to_owned())]
    );
    assert_eq!(w.live_titles().await, [next]);
    w.completed(&w.live_grabs().await[0].nzo_id).await;
    w.step().await;
    let filed = w.library_files();
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!(fs::read(w.library.join(&filed[0])).unwrap(), video);
}

#[tokio::test]
async fn a_failed_job_blocks_its_release_and_the_next_search_grabs_another() {
    let best = "The.Office.S01E01.1080p.BluRay.x264-FUSE";
    let next = "The.Office.S01E01.720p.WEB.h264-FUSE";
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.1080p.BluRay.mkv", 20_000),
        ("The.Office.S01E01.720p.WEB.mkv", 20_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(best, Some(TVDB), 1, 1, w.nzb(0)),
        release(next, Some(TVDB), 1, 1, w.nzb(1)),
    ]);
    w.lose(0);
    let id = w.add_all(OFFICE).await;

    w.step().await;
    let first = w.live_grabs().await.remove(0);
    assert_eq!(first.title, best);
    w.failed(&first.nzo_id).await;
    w.step().await;

    let blocks = w.blocks(id);
    assert_eq!(
        blocks,
        [(best.to_owned(), "failed: incomplete".to_owned())],
        "the kind of the failure, and none of the engine's words"
    );
    assert_eq!(
        w.episode(id, 1, 1).await.last.unwrap().outcome,
        GrabOutcome::Blocked(BlockReason::Failed(Some(FailKind::Incomplete)))
    );
    assert!(w.grab(&first.nzo_id).await.settled.is_some());
    assert_eq!(
        w.grab_end(&first.nzo_id).0.as_deref(),
        Some(blocks[0].1.as_str()),
        "the grab ended as its release was blocked"
    );
    assert_eq!(
        w.live_titles().await,
        [next],
        "the search that the failure queued found the release that is left"
    );
    assert_eq!(w.downloaded(), [best, next]);
    let second = w.live_grabs().await.remove(0);
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Grabbed(second.nzo_id.clone())
    );

    // The second release comes in, and the episode has the quality of the one that did.
    w.completed(&second.nzo_id).await;
    w.step().await;
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Have(Quality {
            resolution: Resolution::R720,
            source: Source::WebDl
        })
    );
    assert_eq!(
        w.library_files(),
        ["The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [720p WEB-DL].mkv"]
    );
    assert_eq!(w.blocks(id).len(), 1);
}

#[tokio::test]
async fn a_block_keeps_the_release_out_for_good() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 20_000)])).await;
    w.lose(0);
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    w.failed(&grab.nzo_id).await;
    w.step().await;
    assert!(
        w.live_grabs().await.is_empty(),
        "the only release is blocked"
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);

    // Every later look finds the release and passes it by.
    for _ in 0..3 {
        w.advance(DAY);
        w.step().await;
    }
    assert!(w.live_grabs().await.is_empty());
    assert_eq!(w.downloaded(), [E1], "never fetched again");
    assert_eq!(w.blocks(id).len(), 1);
}

#[tokio::test]
async fn a_job_the_user_deleted_blocks_its_release_and_wants_its_episode_again() {
    let best = "The.Office.S01E01.1080p.BluRay.x264-FUSE";
    let next = "The.Office.S01E01.720p.WEB.h264-FUSE";
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.1080p.BluRay.mkv", 20_000),
        ("The.Office.S01E01.720p.WEB.mkv", 20_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer.set_releases(vec![
        release(best, Some(TVDB), 1, 1, w.nzb(0)),
        release(next, Some(TVDB), 1, 1, w.nzb(1)),
    ]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let first = w.live_grabs().await.remove(0);
    assert_eq!(first.title, best);
    w.completed(&first.nzo_id).await;
    w.dispatcher
        .delete_history(
            vec![first.nzo_id.clone()],
            Removal::Delete,
            fusenet_server::dispatch::Files::Delete,
        )
        .await
        .unwrap();
    assert!(w.job(&first.nzo_id).await.is_none());

    w.step().await;

    assert_eq!(w.blocks(id), [(best.to_owned(), "removed".to_owned())]);
    assert!(w.grab(&first.nzo_id).await.settled.is_some());
    assert_eq!(w.grab_end(&first.nzo_id).0.as_deref(), Some("removed"));
    assert_eq!(w.live_titles().await, [next]);
    assert!(w.library_files().is_empty(), "nothing was imported");

    // The user deletes the other too, and wants the episode after all. It searches for nothing by
    // itself, as both are blocked, and a search of the episode finds what is there.
    let second = w.live_grabs().await.remove(0);
    w.completed(&second.nzo_id).await;
    w.dispatcher
        .delete_history(
            vec![second.nzo_id],
            Removal::Delete,
            fusenet_server::dispatch::Files::Delete,
        )
        .await
        .unwrap();
    for _ in 0..3 {
        w.advance(DAY);
        w.step().await;
    }
    assert!(w.live_grabs().await.is_empty());
    assert_eq!(w.blocks(id).len(), 2);
    let pilot = w.episode(id, 1, 1).await.id;
    for target in [SeriesTarget::Show(id), SeriesTarget::Season(id, 1)] {
        w.app.series().ask_search(target).await.unwrap();
        w.step().await;
        assert!(
            w.live_grabs().await.is_empty(),
            "{target:?} keeps the blocks"
        );
    }
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, pilot))
        .await
        .unwrap();
    w.step().await;
    assert_eq!(w.live_titles().await, [best]);
    assert_eq!(w.downloaded().len(), 3);
}

#[tokio::test]
async fn history_retention_keeps_the_jobs_of_shows_until_they_are_imported() {
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.mkv", 20_000),
        ("The.Office.S01E02.mkv", 20_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 2 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - DAY)),
    ]);
    let e2 = "The.Office.S01E02.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(e2, Some(TVDB), 1, 2, w.nzb(1)),
    ]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let grabs = w.live_grabs().await;
    assert_eq!(grabs.len(), 2, "{grabs:?}");
    for grab in &grabs {
        w.completed(&grab.nzo_id).await;
    }
    // Both jobs end before the watcher looks, and history is pruned to one job as it is after a
    // job ends with `history_retention = "number:1"`.
    let gone = w
        .store
        .retain_history(HistoryRetention::Number(1), Timestamp::now())
        .await
        .unwrap();
    assert!(gone.is_empty(), "{gone:?}");
    for grab in &grabs {
        assert!(w.job(&grab.nzo_id).await.is_some(), "{}", grab.title);
    }

    w.step().await;

    assert!(w.live_grabs().await.is_empty());
    assert!(w.blocks(id).is_empty(), "{:?}", w.blocks(id));
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Have(web_1080()));
    assert_eq!(w.library_files().len(), 2);
    // Once both are imported, history keeps one again.
    let gone = w
        .store
        .retain_history(HistoryRetention::Number(1), Timestamp::now())
        .await
        .unwrap();
    assert_eq!(gone.len(), 1, "{gone:?}");
}

/// What an import that stopped after the move and before the grab was settled leaves, and what
/// the next step makes of it.
#[tokio::test]
async fn an_import_that_ran_again_after_the_move_converges_on_one_file_and_one_settling() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    // The first step moved the video and was killed before it wrote anything else.
    let target = w.library.join(PILOT);
    w.claim(&grab.nzo_id, PILOT, 30_000).await;
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(folder.join("The.Office.S01E01.mkv"), &target).unwrap();
    fs::remove_file(folder.join("The.Office.S01E01.mkv")).unwrap();
    assert!(w.live_grabs().await.len() == 1);

    w.step().await;

    assert_eq!(w.library_files(), [PILOT], "the one file, not a second");
    assert_eq!(
        file_of(&w, id, 1, 1).await,
        Some((PILOT.to_owned(), 30_000))
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    let settled = w.grab(&grab.nzo_id).await;
    assert!(settled.settled.is_some());
    assert!(w.live_grabs().await.is_empty());
    assert!(w.blocks(id).is_empty());
    assert!(!folder.exists());
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.grab(&grab.nzo_id).await, settled, "settled once");
    assert_eq!(w.library_files(), [PILOT]);
}

#[tokio::test]
async fn an_import_that_stopped_after_the_copy_and_before_the_removal_is_finished_by_the_next() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    let target = w.library.join(PILOT);
    w.claim(&grab.nzo_id, PILOT, 30_000).await;
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(folder.join("The.Office.S01E01.mkv"), &target).unwrap();

    w.step().await;

    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(fs::read(&target).unwrap(), w.video(0));
    assert!(!folder.exists(), "the original is taken away");
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
}

#[tokio::test]
async fn a_finished_folder_with_a_video_deeper_than_the_import_looks_is_kept() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (_, folder) = grabbed_and_completed(&mut w).await;
    let mut deep = folder.clone();
    for level in 0..10 {
        deep = deep.join(format!("d{level}"));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("The.Office.Extras.mkv"), b"never seen").unwrap();

    w.step().await;

    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(
        fs::read(deep.join("The.Office.Extras.mkv")).unwrap(),
        b"never seen",
        "the folder holds a video the import never looked at, so it stays"
    );
}

#[tokio::test]
async fn a_file_somebody_else_put_at_an_episodes_name_is_kept_and_is_the_episodes_file() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (_, folder) = grabbed_and_completed(&mut w).await;
    let target = w.library.join(PILOT);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"my own copy").unwrap();

    w.step().await;

    assert_eq!(fs::read(&target).unwrap(), b"my own copy", "never replaced");
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(file_of(&w, id, 1, 1).await, Some((PILOT.to_owned(), 11)));
    assert!(
        folder.join("The.Office.S01E01.mkv").is_file(),
        "the download stays, since it was not imported"
    );
}

#[tokio::test]
async fn a_show_that_was_removed_gets_nothing_imported_from_its_grabs() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    w.app.series().remove(id).await.unwrap();

    w.step().await;
    w.advance(DAY);
    w.step().await;

    assert!(w.library_files().is_empty());
    assert!(
        folder.join("The.Office.S01E01.mkv").is_file(),
        "the download is the user's"
    );
    assert!(w.store.series_grab(&grab.nzo_id).await.unwrap().is_none());
    assert!(w.live_grabs().await.is_empty());
    assert_eq!(w.queued().await, 0);
}

/// The user puts a job of a show in another category, or in its own again, before the engine
/// begins it. The import files its video whatever the category is, so the job still lands where
/// the import cleans up after it, and nothing of the release is left in the open.
#[tokio::test]
async fn a_waiting_job_of_a_show_put_in_a_category_is_still_published_for_the_import() {
    for category in ["series", "*"] {
        let (mut w, id) = pilot(Spec::new(&[
            ("The.Office.S01E01.mkv", 30_000),
            ("The.Office.S01E01.nfo", 500),
        ]))
        .await;
        w.indexer
            .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb_all())]);
        w.dispatcher.pause_all(None).await.unwrap();
        w.step().await;
        let grab = w.live_grabs().await.remove(0);
        let snap = w.live.snapshot();
        let wanted = Wanted {
            cat: Some(category.to_owned()),
            ..Wanted::default()
        };
        let chosen = choose(&snap.settings, &snap.dirs.complete, &wanted, None);
        let change = JobChange::Category {
            category: chosen.category.clone(),
            pp: chosen.pp,
            priority: chosen.priority,
            script: chosen.script,
            output_dir: chosen.output_dir,
        };
        w.dispatcher
            .change_job(&grab.nzo_id, change, snap.dirs.work.clone())
            .await
            .unwrap();
        w.dispatcher.resume_all().await.unwrap();
        let row = w.completed(&grab.nzo_id).await;
        assert_eq!(row.category, chosen.category, "the category is the user's");
        let folder = w.folder_of(&row);
        assert_eq!(
            folder.parent(),
            Some(&*w.library.join(INCOMING)),
            "{category}"
        );

        w.step().await;
        assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
        assert_eq!(w.library_files(), [PILOT], "{category}");
        assert!(!folder.exists(), "{category}: {}", folder.display());
    }
}

/// The series category gets another folder while a job of a show is on its way. The job lands in
/// the library it was grabbed for, its video is filed in the new one, and what is left of the
/// job goes.
#[tokio::test]
async fn a_job_that_landed_in_the_library_before_it_moved_is_filed_in_the_new_one_and_removed() {
    let (mut w, id) = pilot(Spec::new(&[
        ("The.Office.S01E01.mkv", 30_000),
        ("The.Office.S01E01.nfo", 500),
    ]))
    .await;
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb_all())]);
    let (_, folder) = grabbed_and_completed(&mut w).await;
    let moved = w.places.path().join("moved");
    fs::create_dir(&moved).unwrap();
    put_library_at(&w, &moved).await;

    w.step().await;

    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(files_below(&moved), [PILOT]);
    assert!(!folder.exists(), "{}", folder.display());
}

#[tokio::test]
async fn a_job_with_no_video_blocks_its_release_goes_and_the_episode_is_wanted_again() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.nfo", 5_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;

    w.step().await;

    assert_eq!(
        w.blocks(id),
        [(E1.to_owned(), "no video for S01E01".to_owned())]
    );
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());
    assert_eq!(
        w.grab_end(&grab.nzo_id).0.as_deref(),
        Some("no video for S01E01")
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
    assert!(w.library_files().is_empty());
    assert!(
        !folder.exists(),
        "a folder that gave no video is removed, so that releases with nothing in them do not fill the disk"
    );
    assert_eq!(w.queued().await, 0, "the search it queued has run");
    assert_eq!(
        w.downloaded(),
        [E1],
        "and the blocked release was passed by"
    );
}

#[tokio::test]
async fn a_completed_job_keeps_numbered_and_ambiguous_videos_for_a_manual_import() {
    let (mut w, id) = pilot(Spec::new(&[
        ("The.Office.S01E07.mkv", 30_000),
        ("feature.mp4", 20_000),
    ]))
    .await;
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb_all())]);
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    w.step().await;

    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
    assert_eq!(
        w.grab_end(&grab.nzo_id).0.as_deref(),
        Some("no video for S01E01")
    );
    assert_eq!(
        fs::read(folder.join("The.Office.S01E07.mkv")).unwrap(),
        w.video(0)
    );
    assert_eq!(fs::read(folder.join("feature.mp4")).unwrap(), w.video(1));
    assert!(w.library_files().is_empty());
}

#[tokio::test]
async fn a_pack_with_a_video_missing_imports_the_rest_and_wants_the_one_it_lacks() {
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.1080p.WEB-FUSE.mkv", 10_000),
        ("The.Office.S01E03.1080p.WEB-FUSE.mkv", 12_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![show(w.now())]);
    let season = "The.Office.S01.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![pack(season, Some(TVDB), 1, w.nzb_all())]);
    let id = w.add_all(OFFICE).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    assert_eq!(grab.episodes.len(), 3);

    w.step().await;

    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(w.state(id, 1, 2).await, EpisodeState::Wanted);
    assert_eq!(w.state(id, 1, 3).await, EpisodeState::Have(web_1080()));
    assert_eq!(
        w.blocks(id),
        [(season.to_owned(), "no video for S01E02".to_owned())]
    );
    assert_eq!(w.library_files().len(), 2);
    assert!(!folder.exists(), "both videos in it were imported");
}

#[tokio::test]
async fn a_library_at_a_full_path_that_is_not_there_grabs_nothing_and_says_so_once() {
    let mut w = World::start(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add_all(OFFICE).await;
    // The disk the library is on is not mounted.
    fs::remove_dir(&w.library).unwrap();

    w.step().await;
    w.advance(DAY);
    w.step().await;

    assert!(w.live_grabs().await.is_empty(), "nothing is grabbed");
    assert!(w.indexer.requests().is_empty(), "nor looked for");
    assert!(!w.library.exists(), "the library is not made");
    let warnings = w.store.recent_warnings(10).await.unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].kind, "series");
    assert!(
        warnings[0].text.contains(&w.library.display().to_string()),
        "{warnings:?}"
    );

    fs::create_dir(&w.library).unwrap();
    let (grab, _) = grabbed_and_completed(&mut w).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
}

/// Puts a file where the show's folder goes, so that the import cannot make it.
fn block_the_shows_folder(w: &World) -> std::path::PathBuf {
    let show = w.library.join("The Office (2005)");
    fs::write(&show, b"not a folder").unwrap();
    show
}

#[tokio::test]
async fn an_import_that_cannot_be_made_is_tried_again_by_the_next_step() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    let show = block_the_shows_folder(&w);

    w.step().await;

    assert_eq!(w.live_grabs().await.len(), 1, "still live");
    assert!(folder.join("The.Office.S01E01.mkv").is_file());
    assert!(
        w.blocks(id).is_empty(),
        "a library that cannot be written blocks no release"
    );
    let warnings = w.store.recent_warnings(10).await.unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].text.contains(E1) && warnings[0].text.contains("could not be imported"),
        "{warnings:?}"
    );

    fs::remove_file(&show).unwrap();
    w.advance(60);
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());
    assert_eq!(files_below(&w.library), [PILOT], "the job's folder went");
}

#[tokio::test]
async fn an_import_that_fails_is_tried_again_a_minute_then_five_fifteen_an_hour_and_six_hours_later()
 {
    let (mut w, _) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    let show = block_the_shows_folder(&w);

    for (tries, wait) in [
        (1, 60),
        (2, 300),
        (3, 900),
        (4, 3_600),
        (5, 21_600),
        (6, 21_600),
    ] {
        w.step().await;
        assert_eq!(
            w.grab_end(&grab.nzo_id),
            (None, tries, Some(w.now() + wait)),
            "try {tries}"
        );
        w.advance(wait - 1);
        w.step().await;
        assert_eq!(
            w.grab_end(&grab.nzo_id).1,
            tries,
            "nothing is tried before the wait is over"
        );
        w.advance(1);
    }
    assert!(folder.join("The.Office.S01E01.mkv").is_file());
    let warnings = w.store.recent_warnings(10).await.unwrap();
    assert_eq!(warnings.len(), 1, "said once: {warnings:?}");

    fs::remove_file(&show).unwrap();
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.grab_end(&grab.nzo_id).0.as_deref(), Some("imported"));
}

#[tokio::test]
async fn a_library_that_is_gone_is_not_made_again_and_the_import_waits_for_it() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    let (grab, folder) = grabbed_and_completed(&mut w).await;
    // The disk the library is on, the job's folder with it, is not mounted.
    let away = w.library.with_extension("unmounted");
    fs::rename(&w.library, &away).unwrap();

    w.step().await;

    assert!(!w.library.exists(), "the library is not made");
    assert_eq!(w.live_grabs().await.len(), 1, "still live");
    assert!(w.blocks(id).is_empty());

    fs::rename(&away, &w.library).unwrap();
    assert!(folder.join("The.Office.S01E01.mkv").is_file());
    w.advance(60);
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());
}

/// A failed job retried from History: the retry is a new job, and the grab of the old one goes
/// with it, so what it downloads is imported.
#[tokio::test]
async fn a_failed_job_retried_from_history_is_imported_and_its_release_is_not_blocked() {
    let (mut w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 20_000)])).await;
    w.lose(0);
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    w.failed(&grab.nzo_id).await;
    // The indexer is down, and its answers of before are older than the cache keeps them, so the
    // search the failure queues waits.
    w.indexer.set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 503,
            code: 900,
            description: "down".into(),
        }),
        ..IndexerFaults::default()
    });
    w.advance(11 * 60);
    w.step().await;
    assert_eq!(w.blocks(id).len(), 1, "the failure blocked the release");
    assert_eq!(w.queued().await, 1, "and queued a search of the episode");
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);

    // The news server has the articles again, and the user retries the job from History.
    w.news.set_faults(Faults::default());
    w.indexer.set_faults(IndexerFaults::default());
    let retried = Retrier::new(
        w.app.store(),
        w.app.live().engine(),
        w.app.adder().grabber(),
        w.app.dispatcher(),
    )
    .retry(&grab.nzo_id, None)
    .await
    .unwrap();
    let Retried::Download(job) = retried else {
        panic!("{retried:?}");
    };
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Grabbed(job.clone()),
        "the grab follows the job"
    );
    assert!(w.blocks(id).is_empty(), "the release is not blocked now");
    assert_eq!(w.queued().await, 0, "the search the failure queued is gone");
    assert!(w.store.series_grab(&grab.nzo_id).await.unwrap().is_none());

    w.completed(&job).await;
    w.step().await;

    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(w.grab_end(&job), (Some("imported".to_owned()), 0, None));
    assert!(w.blocks(id).is_empty());
    assert_eq!(w.downloaded(), [E1], "no other release was fetched");
}

/// Six releases of the pilot, none of which holds a video, as a spammer posts them.
#[tokio::test]
async fn an_episode_blocked_five_times_in_a_week_is_grabbed_again_only_when_it_is_searched_for() {
    let groups = ["A", "B", "C", "D", "E", "F"];
    let files = [
        ("The.Office.S01E01.A.nfo", 5_000),
        ("The.Office.S01E01.B.nfo", 5_000),
        ("The.Office.S01E01.C.nfo", 5_000),
        ("The.Office.S01E01.D.nfo", 5_000),
        ("The.Office.S01E01.E.nfo", 5_000),
        ("The.Office.S01E01.F.nfo", 5_000),
    ];
    let mut w = World::start(Spec::new(&files)).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - DAY)),
    ]);
    let titles: Vec<String> = groups
        .iter()
        .map(|group| format!("The.Office.S01E01.1080p.WEB.h264-{group}"))
        .collect();
    w.indexer.set_releases(
        titles
            .iter()
            .enumerate()
            .map(|(file, title)| release(title, Some(TVDB), 1, 1, w.nzb(file)))
            .collect(),
    );
    let id = w.add_all(OFFICE).await;
    w.step().await;

    let mut folders = Vec::new();
    for _ in 0..5 {
        let grab = w.live_grabs().await.remove(0);
        let row = w.completed(&grab.nzo_id).await;
        folders.push(w.folder_of(&row));
        w.advance(60);
        w.step().await;
    }

    assert_eq!(w.blocks(id).len(), 5);
    assert!(
        w.live_grabs().await.is_empty(),
        "the sixth release is not grabbed after the fifth block"
    );
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Wanted);
    for folder in &folders {
        assert!(!folder.exists(), "{}", folder.display());
    }
    let said: Vec<String> = w
        .store
        .recent_warnings(10)
        .await
        .unwrap()
        .into_iter()
        .filter(|warning| warning.kind == "series" && warning.text.contains("S01E01"))
        .map(|warning| warning.text)
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");

    // The feed and the searches the schedule makes pass it by for days.
    for _ in 0..6 {
        w.advance(DAY);
        w.step().await;
    }
    assert_eq!(w.downloaded().len(), 5);
    assert!(w.live_grabs().await.is_empty());

    // The user searches for the episode.
    let pilot = w.episode(id, 1, 1).await.id;
    w.app
        .series()
        .ask_search(SeriesTarget::Episode(id, pilot))
        .await
        .unwrap();
    w.step().await;
    assert_eq!(w.downloaded().len(), 6);
    assert_eq!(w.live_grabs().await.len(), 1);
}

/// The watcher as `fusenet serve` runs it, with a tick far longer than the test: what it does
/// after its first step, it does because a job changed.
#[tokio::test]
async fn the_running_watcher_imports_a_job_once_it_completes_without_waiting_for_its_tick() {
    let (w, id) = pilot(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
    // The add woke the watcher; that wake is taken, so the step after the first is the tick's.
    w.app.series().wake().notified().await;
    let watcher = Watch::new(w.app.clone())
        .every(Duration::from_secs(3_600))
        .spawn();
    let started = Instant::now();
    loop {
        if matches!(w.state(id, 1, 1).await, EpisodeState::Have(_)) {
            break;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "never imported: {:?}, {:?}",
            w.state(id, 1, 1).await,
            w.live_grabs().await
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    watcher.abort();
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.downloaded(), [E1]);
}

/// An indexer that does not answer a grab holds the search up, and an episode that finished
/// downloading meanwhile is filed.
#[tokio::test]
async fn a_finished_episode_is_filed_while_an_indexer_holds_a_search_up() {
    let mut w = World::start(Spec::new(&[
        ("The.Office.S01E01.mkv", 30_000),
        ("The.Office.S01E02.mkv", 30_000),
    ]))
    .await;
    w.tvmaze.set_shows(vec![show(w.now())]);
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add_all(OFFICE).await;
    w.news.set_faults(Faults {
        hold: [w.source.message_id(0, 1)].into(),
        ..Faults::default()
    });
    w.step().await;
    assert_eq!(w.live_grabs().await.len(), 1);

    let held = "The.Office.S01E02.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![release(held, Some(TVDB), 1, 2, w.nzb(1))]);
    w.indexer.set_faults(IndexerFaults {
        hold_download: true,
        ..IndexerFaults::default()
    });
    let second = w.episode(id, 1, 2).await.id;
    let search = SeriesTarget::Episode(id, second);
    w.app.series().ask_search(search).await.unwrap();
    let watcher = Watch::new(w.app.clone())
        .every(Duration::from_secs(3_600))
        .spawn();
    let started = Instant::now();
    while !w.downloaded().contains(&held.to_owned()) {
        assert!(started.elapsed() < PATIENCE, "it was never asked for");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    w.news.set_faults(Faults::default());
    while !matches!(w.state(id, 1, 1).await, EpisodeState::Have(_)) {
        assert!(started.elapsed() < PATIENCE, "it was never filed");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let ended: i64 = w.sql(|conn| {
        conn.query_row(
            "SELECT count(*) FROM grab WHERE error IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
    });
    watcher.abort();
    assert_eq!(ended, 0, "the search is still waiting for the indexer");
}

/// A job the category's script failed, retried from History: the script runs again on the same
/// job, and the grab the watcher settled when the script failed is live again.
#[tokio::test]
async fn a_job_whose_script_failed_retried_from_history_is_imported() {
    let mut spec = Spec::new(&[("The.Office.S01E01.mkv", 30_000)]);
    spec.script = Some(
        "#!/bin/sh\nif [ -e \"$0.ran\" ]; then exit 0; fi\n: > \"$0.ran\"\n\
         echo 'the notifier is down'\nexit 1\n",
    );
    let (mut w, id) = pilot(spec).await;
    w.step().await;
    let grab = w.live_grabs().await.remove(0);
    w.failed(&grab.nzo_id).await;
    w.step().await;
    assert_eq!(w.blocks(id).len(), 1, "the failure blocked the release");
    assert!(w.grab(&grab.nzo_id).await.settled.is_some());

    let retried = Retrier::new(
        w.app.store(),
        w.app.live().engine(),
        w.app.adder().grabber(),
        w.app.dispatcher(),
    )
    .retry(&grab.nzo_id, None)
    .await
    .unwrap();
    assert_eq!(retried, Retried::Script(grab.nzo_id.clone()));
    assert_eq!(
        w.state(id, 1, 1).await,
        EpisodeState::Grabbed(grab.nzo_id.clone()),
        "the grab is live again"
    );
    assert!(w.blocks(id).is_empty());

    w.completed(&grab.nzo_id).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    assert_eq!(w.state(id, 1, 1).await, EpisodeState::Have(web_1080()));
    assert_eq!(
        w.grab_end(&grab.nzo_id),
        (Some("imported".to_owned()), 0, None)
    );
    assert_eq!(w.downloaded(), [E1]);
}

/// Puts a file with `bytes` at `path` below the library, as an earlier import left it.
fn on_disk(w: &World, path: &str, bytes: &[u8]) {
    let path = w.library.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// The show with a pilot and two more episodes of its first season, all aired.
async fn three_episodes(files: &[(&'static str, usize)]) -> World {
    let w = World::start(Spec::new(files)).await;
    w.tvmaze.set_shows(vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
            .tvdb(TVDB)
            .episode(1, 1, "Pilot", Some(w.now() - 3 * DAY))
            .episode(1, 2, "Diversity Day", Some(w.now() - 2 * DAY))
            .episode(1, 3, "Health Care", Some(w.now() - DAY)),
    ]);
    w
}

/// Writes `dir` as the folder of the shows' category.
async fn put_library_at(w: &World, dir: &Path) {
    let dir = dir.display().to_string();
    let edit = w.app.writer().edit(move |document| {
        let categories = document["category"].as_array_of_tables_mut().unwrap();
        let series = (categories.iter_mut())
            .find(|table| table["name"].as_str() == Some("series"))
            .unwrap();
        series["dir"] = fusenet_config::toml_edit::value(dir);
    });
    edit.await.unwrap();
}

/// A person chooses a new, empty folder before this version looked at the library for the first time. The
/// store has an episode's file, and none in that folder, so it is the library and takes the next.
#[tokio::test]
async fn a_new_empty_folder_is_the_library_whatever_was_filed_in_another() {
    let mut w = three_episodes(&[
        ("The.Office.S01E01.mkv", 30_000),
        ("The.Office.S01E03.mkv", 20_000),
    ])
    .await;
    let e3 = "The.Office.S01E03.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
    let id = w.add_all(OFFICE).await;
    grabbed_and_completed(&mut w).await;
    w.step().await;
    assert_eq!(w.library_files(), [PILOT]);
    w.sql(|conn| conn.execute("DELETE FROM meta WHERE key = 'libraries'", []))
        .unwrap();
    let dir = w.places.path().join("new");
    fs::create_dir(&dir).unwrap();
    put_library_at(&w, &dir).await;
    w.indexer
        .set_releases(vec![release(e3, Some(TVDB), 1, 3, w.nzb(1))]);
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.live_titles().await, [e3]);
    w.completed(&w.live_grabs().await[0].nzo_id).await;
    w.step().await;
    let (file, _) = file_of(&w, id, 1, 3).await.expect("it is filed");
    assert_eq!(fs::read(dir.join(file)).unwrap(), w.video(1));
}

/// The show has files that its folder held, and fusenet never filed one there.
#[tokio::test]
async fn a_library_whose_files_a_show_was_added_with_is_told_from_an_empty_mount_point() {
    let mut w = three_episodes(&[("The.Office.S01E03.mkv", 20_000)]).await;
    on_disk(&w, PILOT, b"a person's");
    w.add_all(OFFICE).await;
    w.step().await;
    fs::rename(&w.library, w.library.with_extension("away")).unwrap();
    fs::create_dir(&w.library).unwrap();
    let e3 = "The.Office.S01E03.1080p.WEB.h264-FUSE";
    w.indexer
        .set_releases(vec![release(e3, Some(TVDB), 1, 3, w.nzb(0))]);
    w.advance(DAY);
    w.step().await;
    assert_eq!(w.live_titles().await, [""; 0]);
}

/// The reviewer removed a show, whose files stay, and added it again: it had none of them, and
/// downloaded the whole show once more.
#[tokio::test]
async fn a_show_that_is_added_has_the_files_its_folder_holds_and_only_the_rest_is_searched_for() {
    let mut w = three_episodes(&[("The.Office.S01E03.mkv", 20_000)]).await;
    let e3 = "The.Office.S01E03.1080p.WEB.h264-FUSE";
    w.indexer.set_releases(vec![
        release(E1, Some(TVDB), 1, 1, w.nzb(0)),
        release(e3, Some(TVDB), 1, 3, w.nzb(0)),
    ]);
    let double = "The Office (2005)/Season 01/The Office (2005) - S01E01-E02 - Pilot + Diversity Day [720p HDTV].mkv";
    on_disk(&w, double, b"two episodes");
    on_disk(
        &w,
        "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [1080p WEB-DL].nfo",
        b"no video",
    );
    let before = w.library_files();

    let id = w.add_all(OFFICE).await;

    let quality = Quality {
        resolution: Resolution::R720,
        source: Source::Tv,
    };
    for number in [1, 2] {
        assert_eq!(w.state(id, 1, number).await, EpisodeState::Have(quality));
        assert_eq!(
            file_of(&w, id, 1, number).await,
            Some((double.to_owned(), 12)),
            "one file is both episodes, of the quality its name says"
        );
    }
    assert_eq!(w.state(id, 1, 3).await, EpisodeState::Wanted);
    assert_eq!(w.library_files(), before, "no file was moved");

    w.step().await;
    assert_eq!(w.live_titles().await, [e3]);
    let grab = w.live_grabs().await.remove(0);
    w.completed(&grab.nzo_id).await;
    w.step().await;
    assert_eq!(w.downloaded(), [e3]);
    let filed = w.library_files();
    assert_eq!(filed.len(), 3);

    // Removed and added again, the show has all it had, and asks for nothing.
    w.app.series().remove(id).await.unwrap();
    let again = w.add_all(OFFICE).await;
    let asked = w.tv_searches().len();
    w.advance(60);
    w.step().await;
    for number in 1..=3 {
        assert!(matches!(
            w.state(again, 1, number).await,
            EpisodeState::Have(_)
        ));
    }
    assert_eq!(w.tv_searches().len(), asked);
    assert_eq!(w.downloaded(), [e3]);
    assert_eq!(w.library_files(), filed);
    assert_eq!(fs::read(w.library.join(double)).unwrap(), b"two episodes");
}

#[cfg(unix)]
#[tokio::test]
async fn a_show_that_is_added_takes_no_link_no_other_shows_file_and_no_name_an_import_never_gives()
{
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let w = three_episodes(&[("The.Office.S01E01.mkv", 20_000)]).await;
    let outside = w.places.path().join("outside");
    let named = "The Office (2005) - S01E01 - Pilot [1080p WEB-DL].mkv";
    fs::create_dir_all(outside.join("Season 01")).unwrap();
    fs::write(outside.join("Season 01").join(named), b"not in the library").unwrap();
    let show = w.library.join("The Office (2005)");
    let season = show.join("Season 01");
    let none_is_taken = async |what: &str| {
        let id = w.add_all(OFFICE).await;
        for number in 1..=3 {
            assert_eq!(
                w.state(id, 1, number).await,
                EpisodeState::Wanted,
                "{what}: episode {number}"
            );
        }
        w.app.series().remove(id).await.unwrap();
    };

    symlink(&outside, &show).unwrap();
    none_is_taken("the show's folder is a link").await;
    fs::remove_file(&show).unwrap();

    fs::create_dir(&show).unwrap();
    symlink(outside.join("Season 01"), &season).unwrap();
    none_is_taken("the season's folder is a link").await;
    fs::remove_file(&season).unwrap();

    fs::create_dir(&season).unwrap();
    symlink(outside.join("Season 01").join(named), season.join(named)).unwrap();
    fs::create_dir(season.join("The Office (2005) - S01E02 - Diversity Day [720p HDTV].mkv"))
        .unwrap();
    for name in [
        "The Office (2001) - S01E02 - Diversity Day [720p HDTV].mkv",
        "The.Office.S01E02.720p.HDTV.x264-GRP.mkv",
        "The Office (2005) - S02E03 - Health Care [720p HDTV].mkv",
        "The Office (2005) - S01E03 - Health Care [720p HDTV].mkv.part",
    ] {
        fs::write(season.join(name), b"x").unwrap();
    }
    let not_text = OsStr::from_bytes(b"The Office (2005) - S01E03 - \xff [720p HDTV].mkv");
    fs::write(season.join(not_text), b"x").unwrap();
    let before = files_below(&w.library);
    none_is_taken("no name in the season's folder is an import's").await;
    assert_eq!(files_below(&w.library), before);
    assert_eq!(
        fs::read(outside.join("Season 01").join(named)).unwrap(),
        b"not in the library"
    );
}

#[tokio::test]
async fn a_show_that_gets_a_folder_of_its_own_has_the_files_of_that_one_and_not_of_its_namesake() {
    let w = three_episodes(&[("The.Office.S01E01.mkv", 20_000)]).await;
    let mut shows = vec![
        FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).episode(
            1,
            1,
            "Pilot",
            Some(w.now() - DAY),
        ),
    ];
    shows.push(
        FakeShow::new(9, "The Office", Some("2005-07-01"))
            .episode(1, 1, "First", Some(w.now() - DAY))
            .episode(1, 2, "Second", Some(w.now() - DAY)),
    );
    w.tvmaze.set_shows(shows);
    on_disk(&w, PILOT, b"the pilot");
    let own = "The Office (2005) [9]/Season 01/The Office (2005) [9] - S01E02 - Second [480p].mkv";
    on_disk(&w, own, b"the second");

    let office = w.add_all(OFFICE).await;
    let other = w.add_all(9).await;

    assert_eq!(file_of(&w, office, 1, 1).await, Some((PILOT.to_owned(), 9)));
    assert_eq!(file_of(&w, other, 1, 1).await, None);
    assert_eq!(file_of(&w, other, 1, 2).await, Some((own.to_owned(), 10)));
}

/// TVmaze drops the pilot while it is imported, and gives its number to the second episode. The database
/// makes what the refresh writes in the commit in which the import notes where it puts the video, so it
/// is always in the middle, and the real refresh after it finds nothing to change. What comes of it is
/// what comes of a refresh at once after the import, as `refresh_series` has it: the episode that has
/// the number now takes the place of the one that is dropped, whose video stays where it was filed.
#[tokio::test]
async fn a_refresh_in_the_middle_of_an_import_ends_as_one_right_after_it() {
    let mut ends = Vec::new();
    for in_the_middle in [true, false] {
        let mut w = World::start(Spec::new(&[("The.Office.S01E01.mkv", 30_000)])).await;
        let of = |second: u32| {
            FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
                .tvdb(TVDB)
                .episode(1, second, "Diversity Day", None)
        };
        let aired = Some(w.now() - DAY);
        w.tvmaze
            .set_shows(vec![of(2).episode(1, 1, "Pilot", aired)]);
        w.indexer
            .set_releases(vec![release(E1, Some(TVDB), 1, 1, w.nzb(0))]);
        let id = w.add_all(OFFICE).await;
        let (grab, folder) = grabbed_and_completed(&mut w).await;
        if in_the_middle {
            w.sql(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER refreshed AFTER UPDATE OF placing ON series_grab \
                     WHEN NEW.placing IS NOT NULL BEGIN \
                       DELETE FROM episode WHERE title = 'Pilot'; \
                       UPDATE episode SET number = 1 WHERE title = 'Diversity Day'; \
                     END",
                )
            })
            .unwrap();
        }
        w.step().await;
        assert_eq!(w.library_files(), [PILOT]);
        w.tvmaze.set_shows(vec![of(1)]);
        let refreshed = w.app.series().refresh(id).await.unwrap();
        let changes = (refreshed.added, refreshed.changed, refreshed.removed);
        assert_eq!(changes, if in_the_middle { (0, 0, 0) } else { (0, 1, 1) });
        w.step().await;
        ends.push((
            w.library_files(),
            file_of(&w, id, 1, 1).await,
            w.grab_end(&grab.nzo_id).0,
            w.blocks(id),
            folder.exists(),
        ));
    }
    assert_eq!(ends[0], ends[1]);
    let (files, recorded, outcome, _, folder) = &ends[0];
    assert_eq!(
        (files.as_slice(), recorded),
        ([PILOT.to_owned()].as_slice(), &None)
    );
    assert_eq!((outcome.as_deref(), *folder), (Some("imported"), false));
}

#[tokio::test]
async fn episode_naming_waits_until_the_watcher_has_matched_the_original_video() {
    let mut spec = Spec::new(&[("The.Office.S01E01.mkv", 30_000)]);
    spec.downloads =
        "sort_format = 'flattened'\nepisode_format = '{episode} - {title} - {series} [{quality}]'";
    let (mut w, id) = pilot(spec).await;
    let (_, folder) = grabbed_and_completed(&mut w).await;
    assert!(folder.join("The.Office.S01E01.mkv").is_file());
    w.step().await;
    let expected =
        "The Office (2005)/Season 01/S01E01 - Pilot - The Office (2005) [1080p WEB-DL].mkv";
    assert_eq!(
        file_of(&w, id, 1, 1).await,
        Some((expected.to_owned(), 30_000))
    );
    assert_eq!(fs::read(w.library.join(expected)).unwrap(), w.video(0));
}
