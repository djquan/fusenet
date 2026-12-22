//! What a person's Grab on the Search page does to the files the episodes of a show have, as
//! `movies_picked` has it of a movie: one fusenet placed gives way, and one it only found stays where it
//! is, with the new one beside it. A season pack does each by its episode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;

use fusenet_server::add::Wanted;
use fusenet_server::add::choice::choose;
use fusenet_server::collect::{INCOMING, REPLACED};
use fusenet_server::dispatch::JobChange;
use fusenet_server::domain::{EpisodeState, Monitor, SeriesId};
use fusenet_testserver::FakeShow;
use fusenet_tv::choose::ResolutionFilter;

use crate::series_kit::{DAY, OFFICE};
use crate::series_watch_kit::{Spec, World, files_below, pack, release};

const TVDB: u32 = 73_244;
const MINE: &[u8] = b"a person's own copy";

const FILES: [(&str, usize); 4] = [
    ("The.Office.S01E01.mkv", 10_000),
    ("The.Office.S01E02.mkv", 11_000),
    ("The.Office.S01E01.other.mkv", 20_000),
    ("The.Office.S01E02.other.mkv", 21_000),
];
const PILOT: &str = "The.Office.S01E01.720p.WEB.h264-ONE";
const SECOND: &str = "The.Office.S01E02.720p.WEB.h264-ONE";
const PILOT_AGAIN: &str = "The.Office.S01E01.1080p.WEB.h264-TWO";
const SEASON: &str = "The.Office.S01.1080p.WEB.h264-ALL";

type Files = BTreeMap<String, Vec<u8>>;

/// Where a file of the episode goes, with what its name has before the quality.
fn at(number: u16, mark: &str, quality: &str) -> String {
    let title = ["Pilot", "Diversity Day"][usize::from(number) - 1];
    format!(
        "The Office (2005)/Season 01/The Office (2005) - S01E0{number} - {title}{mark} [{quality} WEB-DL].mkv"
    )
}

fn put(w: &World, path: &str) {
    let to = w.library.join(path);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::write(to, MINE).unwrap();
}

/// A world with the releases listed, and a file of a person's at each of `mine` before the show is added
/// with nothing monitored.
async fn world(mine: &[&str]) -> (World, SeriesId) {
    let w = World::start(Spec::new(&FILES)).await;
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(w.now() - DAY))
        .episode(1, 2, "Diversity Day", Some(w.now() - DAY));
    w.tvmaze.set_shows(vec![show]);
    mine.iter().for_each(|path| put(&w, path));
    let id = w.add(OFFICE, ResolutionFilter::Any, Monitor::None).await;
    w.indexer.set_releases(vec![
        release(PILOT, Some(TVDB), 1, 1, w.nzb(0)),
        release(SECOND, Some(TVDB), 1, 2, w.nzb(1)),
        release(PILOT_AGAIN, Some(TVDB), 1, 1, w.nzb(2)),
        pack(SEASON, Some(TVDB), 1, w.nzb_files(&[2, 3])),
    ]);
    (w, id)
}

/// Grabs the release on Search, and has it imported.
async fn pick(w: &mut World, id: SeriesId, title: &str) {
    let job = w.grab_on_search(id, title).await;
    w.completed(&job).await;
    w.step().await;
    assert!(w.blocks(id).is_empty());
    assert!(!w.folder_of(&w.job(&job).await.unwrap()).exists());
}

fn library(w: &World) -> Files {
    let read = |path: String| (path.clone(), fs::read(w.library.join(path)).unwrap());
    w.library_files().into_iter().map(read).collect()
}

/// The bytes of the files that gave way, in the order they did.
fn replaced(w: &World) -> Vec<Vec<u8>> {
    let root = w.library.join(INCOMING).join(REPLACED);
    let read = |path: String| fs::read(root.join(path)).unwrap();
    files_below(&root).into_iter().map(read).collect()
}

/// The episode has the file at `path`, in the quality it says.
async fn has(w: &World, id: SeriesId, number: u16, path: &str) {
    let view = w.episode(id, 1, number).await;
    assert_eq!(view.file.as_ref().unwrap().to_str(), Some(path));
    let EpisodeState::Have(quality) = view.state else {
        panic!("{:?}", view.state);
    };
    assert!(path.contains(&quality.to_string()), "{path}");
}

/// Nothing of the person's goes, now or once everything that gave way is removed.
async fn stays(w: &mut World, path: &str) {
    for _ in 0..2 {
        assert_eq!(library(w).get(path).map(Vec::as_slice), Some(MINE));
        assert!(!replaced(w).contains(&MINE.to_vec()));
        w.advance(8 * DAY);
        w.step().await;
    }
}

#[tokio::test]
async fn a_file_that_was_there_stays_and_what_a_person_grabs_is_filed_beside_it() {
    let mine = at(1, "", "720p");
    let (mut w, id) = world(&[&mine]).await;
    pick(&mut w, id, PILOT).await;
    let beside = at(1, " (2)", "720p");
    let both = [(mine.clone(), MINE.to_vec()), (beside.clone(), w.video(0))];
    assert!(library(&w) == both.into(), "{:?}", w.library_files());
    assert!(replaced(&w).is_empty());
    has(&w, id, 1, &beside).await;

    // The one that is the episode's now is fusenet's, and gives way to the next.
    pick(&mut w, id, PILOT_AGAIN).await;
    let last = at(1, "", "1080p");
    let both = [(mine.clone(), MINE.to_vec()), (last.clone(), w.video(2))];
    assert!(library(&w) == both.into(), "{:?}", w.library_files());
    assert_eq!(replaced(&w), [w.video(0)]);
    has(&w, id, 1, &last).await;
    stays(&mut w, &mine).await;
}

#[tokio::test]
async fn a_pack_replaces_the_files_fusenet_placed_and_leaves_those_it_found() {
    let mine = at(1, "", "1080p");
    let (mut w, id) = world(&[&mine]).await;
    pick(&mut w, id, SECOND).await;
    pick(&mut w, id, SEASON).await;
    let (pilot, second) = (at(1, " (2)", "1080p"), at(2, "", "1080p"));
    let all = [
        (mine.clone(), MINE.to_vec()),
        (pilot.clone(), w.video(2)),
        (second.clone(), w.video(3)),
    ];
    assert!(library(&w) == all.into(), "{:?}", w.library_files());
    assert_eq!(replaced(&w), [w.video(1)]);
    has(&w, id, 1, &pilot).await;
    has(&w, id, 2, &second).await;
    stays(&mut w, &mine).await;
}

/// The person's file is of two episodes. A grab of one leaves it to the other, and one of both leaves it
/// there with no episode that has it.
#[tokio::test]
async fn a_file_of_two_episodes_that_was_found_stays_when_both_have_another() {
    let mine = "The Office (2005)/Season 01/The Office (2005) - S01E01-E02 - Mine [480p].mkv";
    let (mut w, id) = world(&[mine]).await;
    pick(&mut w, id, PILOT).await;
    has(&w, id, 1, &at(1, "", "720p")).await;
    has(&w, id, 2, mine).await;
    pick(&mut w, id, SECOND).await;
    has(&w, id, 2, &at(2, "", "720p")).await;
    assert_eq!(library(&w).len(), 3);
    assert!(replaced(&w).is_empty());
    stays(&mut w, mine).await;
}

/// No row knows the person's file, or the row says another size.
#[tokio::test]
async fn a_file_a_person_put_there_since_stays_and_the_grab_is_filed() {
    for had in [false, true] {
        let (mut w, id) = world(&[]).await;
        let mine = at(1, "", "720p");
        if had {
            pick(&mut w, id, PILOT).await;
        }
        let job = w.grab_on_search(id, PILOT).await;
        w.completed(&job).await;
        put(&w, &mine);
        w.step().await;
        let beside = at(1, " (2)", "720p");
        let both = [(mine.clone(), MINE.to_vec()), (beside.clone(), w.video(0))];
        assert!(library(&w) == both.into(), "{:?}", w.library_files());
        has(&w, id, 1, &beside).await;
        stays(&mut w, &mine).await;
    }
}

/// The Queue and the SABnzbd API change the category of a job that waits. It is the same grab after.
#[tokio::test]
async fn a_grab_that_is_put_in_another_category_leaves_a_file_that_was_found() {
    let mine = at(1, "", "720p");
    for category in ["series", "*"] {
        let (mut w, id) = world(&[&mine]).await;
        w.dispatcher.pause_all(None).await.unwrap();
        let job = w.grab_on_search(id, PILOT).await;
        let snap = w.live.snapshot();
        let wanted = Wanted {
            cat: Some(category.to_owned()),
            ..Wanted::default()
        };
        let chosen = choose(&snap.settings, &snap.dirs.complete, &wanted, None);
        let change = JobChange::Category {
            category: chosen.category,
            pp: chosen.pp,
            priority: chosen.priority,
            script: chosen.script,
            output_dir: chosen.output_dir,
        };
        let work = snap.dirs.work.clone();
        w.dispatcher.change_job(&job, change, work).await.unwrap();
        w.dispatcher.resume_all().await.unwrap();
        w.completed(&job).await;
        w.step().await;
        has(&w, id, 1, &at(1, " (2)", "720p")).await;
        assert_eq!(library(&w).len(), 2, "{category}");
        assert!(replaced(&w).is_empty());
        stays(&mut w, &mine).await;
    }
}

#[tokio::test]
async fn replace_moves_a_file_that_was_found() {
    let mine = at(1, "", "720p");
    let (mut w, id) = world(&[&mine]).await;
    let pilot = w.episode(id, 1, 1).await.id;
    w.app.series().replace(id, pilot).await.unwrap();
    pick(&mut w, id, PILOT_AGAIN).await;
    assert_eq!(w.library_files(), [at(1, "", "1080p")]);
    assert_eq!(replaced(&w), [MINE]);
}
