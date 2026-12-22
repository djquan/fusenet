//! The calendar feed as text: RFC 5545, read back by an unfolding and unescaping of its own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use crate::movies_kit::{Spec, World};
use crate::series_kit::at;

use fusenet_server::calendar::{Entry, tag, write};
use fusenet_server::store::Airs;
use fusenet_tv::AirDate;

fn entry(summary: &str) -> Entry {
    Entry {
        uid: "tvmaze-7@fusenet".to_owned(),
        summary: summary.to_owned(),
        when: Airs::At(at(1_705_280_400)),
        stamp: at(1_705_000_000),
        url: None,
    }
}

/// The content lines of a feed, unfolded. Every line ends with CRLF, has at most 75 bytes, and is
/// UTF-8 by itself.
fn lines(feed: &str) -> Vec<String> {
    let body = feed.strip_suffix("\r\n").expect("the last line ends");
    let mut lines: Vec<String> = Vec::new();
    for line in body.as_bytes().split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        assert!(line.len() <= 75, "{} bytes", line.len());
        let line = std::str::from_utf8(line).expect("a fold is between two characters");
        assert!(!line.contains('\r'), "{line:?}");
        match line.strip_prefix(' ') {
            Some(rest) => lines.last_mut().unwrap().push_str(rest),
            None => lines.push(line.to_owned()),
        }
    }
    assert_eq!(feed.matches('\n').count(), feed.matches("\r\n").count());
    lines
}

fn summary(text: &str) -> String {
    let feed = write(&[entry(text)]);
    let lines = lines(&feed);
    let found: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("SUMMARY:"))
        .collect();
    assert_eq!(found.len(), 1, "{lines:?}");
    found[0].to_owned()
}

#[test]
fn a_feed_with_nothing_in_it_is_a_calendar() {
    let feed = write(&[]);
    let lines = lines(&feed);
    assert_eq!(lines[..2], ["BEGIN:VCALENDAR", "VERSION:2.0"]);
    assert_eq!(lines.last().unwrap(), "END:VCALENDAR");
    assert!(lines.iter().any(|line| line.starts_with("PRODID:")));
    assert!(!feed.contains("VEVENT"));
}

#[test]
fn an_event_with_a_time_is_a_moment_in_utc_and_one_without_is_a_day() {
    let mut day = entry("Show S01E02 Two");
    day.when = Airs::On(AirDate::new(2024, 1, 4).unwrap());
    day.url = Some("https://fusenet.example/series/1#episode-2".to_owned());
    let feed = write(&[entry("Show S01E01 One"), day]);
    let lines = lines(&feed);
    let event = |n: usize| {
        let from = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| *line == "BEGIN:VEVENT")
            .nth(n)
            .unwrap()
            .0;
        let to = from
            + lines[from..]
                .iter()
                .position(|line| line == "END:VEVENT")
                .unwrap();
        lines[from + 1..to].to_vec()
    };
    assert_eq!(
        event(0),
        [
            "UID:tvmaze-7@fusenet",
            "DTSTAMP:20240111T190640Z",
            "DTSTART:20240115T010000Z",
            "SUMMARY:Show S01E01 One",
            "TRANSP:TRANSPARENT",
        ]
    );
    assert!(event(1).contains(&"DTSTART;VALUE=DATE:20240104".to_owned()));
    assert!(event(1).contains(&"URL:https://fusenet.example/series/1#episode-2".to_owned()));
}

#[test]
fn a_title_is_text_whatever_is_in_it() {
    for (title, written) in [
        (
            r"Salt, Pepper; and \ slash",
            r"Salt\, Pepper\; and \\ slash",
        ),
        ("one\r\ntwo\nthree\rfour", r"one\ntwo\nthree\nfour"),
        ("a\tb\u{0}c\u{7f}d", "a bcd"),
        (
            "x\r\nEND:VEVENT\r\nBEGIN:VEVENT",
            r"x\nEND:VEVENT\nBEGIN:VEVENT",
        ),
    ] {
        assert_eq!(summary(title), written, "{title:?}");
    }
}

/// A fold may come before each character, so each length up to three lines is tried, with
/// characters of one to four bytes.
#[test]
fn a_long_title_is_folded_between_two_characters() {
    for c in ['x', 'é', '日', '🚀'] {
        for n in 0..80 {
            let title: String = std::iter::repeat_n(c, n).collect();
            assert_eq!(summary(&title), title, "{n} of {c}");
        }
    }
    let title = "The 👩‍🚀 of Ünïcode, 第一話; ".repeat(20);
    assert_eq!(
        summary(&title).replace(r"\,", ",").replace(r"\;", ";"),
        title
    );
}

#[test]
fn the_tag_changes_with_what_is_shown_and_not_when_it_was_read_again() {
    let first = [entry("Show S01E01 One")];
    let mut read_again = first.clone();
    read_again[0].stamp = at(1_800_000_000);
    assert_eq!(tag(&first), tag(&read_again));
    let mut moved = first.clone();
    moved[0].when = Airs::On(AirDate::new(2024, 1, 15).unwrap());
    let renamed = [entry("Show S01E01 Two")];
    let none: [Entry; 0] = [];
    let tags = [tag(&first), tag(&moved), tag(&renamed), tag(&none)];
    for (at, one) in tags.iter().enumerate() {
        assert!(!tags[at + 1..].contains(one), "{tags:?}");
    }
}

/// Clients that are sent the feed at once hold one text and not one each, and a client that has it
/// is given none.
#[tokio::test]
async fn answers_that_are_sent_at_once_share_one_text() {
    let world = World::start(Spec::new(&[])).await;
    world
        .tmdb
        .set_movies(vec![world.film(7, "Quiet Harbor", 10, Some(20))]);
    let id = world.add(7).await;
    let feed = world.app.calendar();
    let read = || feed.read(&world.app, at(world.now()), |_| false);
    let (tag, first) = read().await.unwrap();
    let first = first.unwrap();
    assert!(first.contains("SUMMARY:Quiet Harbor"));
    let all = futures_util::future::join_all((0..20).map(|_| read())).await;
    for (its, text) in all.into_iter().map(Result::unwrap) {
        assert_eq!(its, tag);
        assert!(Arc::ptr_eq(&text.unwrap(), &first));
    }
    let had = feed.read(&world.app, at(world.now()), |has| has == tag);
    assert_eq!(had.await.unwrap(), (tag.clone(), None));

    world.app.movies().remove(id).await.unwrap();
    let (changed, text) = read().await.unwrap();
    assert_ne!(changed, tag);
    assert!(!text.unwrap().contains("Quiet Harbor"));
}
