//! The calendar feed: the air dates of the watched shows and the release days of the watched
//! movies, as iCalendar (RFC 5545), for the calendar of a phone (`docs/features/plan.md`).
//!
//! ```text
//!   Store::calendar ──► entries ──► Vec<Entry> ─┬─► write ─► the feed
//!                                               └─► tag ───► its ETag, which no refresh changes
//! ```

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Weak};

use fusenet_tv::AirDate;

use crate::app::AppState;
use crate::domain::Timestamp;
use crate::store::{Airs, CalendarEpisode, CalendarMovie, StoreError};

/// How many days back the feed goes, and how many ahead.
const BACK: i64 = 30;
const AHEAD: i64 = 365;

/// The most bytes a line of iCalendar has, its end not counted (RFC 5545, 3.1).
const LINE: usize = 75;

/// An event of the calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What the event is, for as long as it is there: a date that moves keeps it.
    pub uid: String,
    /// What the calendar shows.
    pub summary: String,
    /// When it is.
    pub when: Airs,
    /// When what it says was read.
    pub stamp: Timestamp,
    /// The page of the show or the movie, when an address of fusenet is known.
    pub url: Option<String>,
}

/// The feed as every client of it is given it. It is read and written for one request at a time, and
/// those that are answered at once share one text, so whoever has the link and asks for nothing but
/// the feed takes one of the store's readers and the memory of one feed.
#[derive(Debug, Default)]
pub struct Feed {
    last: tokio::sync::Mutex<(String, Weak<String>)>,
}

impl Feed {
    /// The [`tag`] of the feed at `now`, and its text unless the client `has` a feed of that tag.
    pub async fn read(
        &self,
        app: &AppState,
        now: Timestamp,
        has: impl Fn(&str) -> bool,
    ) -> Result<(String, Option<Arc<String>>), StoreError> {
        let mut last = self.last.lock().await;
        let entries = entries(app, now).await?;
        let tag = tag(&entries);
        if has(&tag) {
            return Ok((tag, None));
        }
        let shared = last.1.upgrade().filter(|_| last.0 == tag);
        let text = shared.unwrap_or_else(|| Arc::new(write(&entries)));
        *last = (tag.clone(), Arc::downgrade(&text));
        Ok((tag, Some(text)))
    }
}

/// What is in the feed at `now`: the monitored episodes of watched shows and the monitored movies,
/// from 30 days back to a year ahead, in whole days of UTC.
pub async fn entries(app: &AppState, now: Timestamp) -> Result<Vec<Entry>, StoreError> {
    let Some((from, to)) = window(now) else {
        return Ok(Vec::new());
    };
    let (episodes, movies) = app.store().calendar(from, to).await?;
    // Only the address the operator gave: one guessed from a request may be `localhost`.
    let snapshot = app.snapshot();
    let site = snapshot
        .settings
        .web
        .public_url
        .as_ref()
        .map(|url| url.as_str().trim_end_matches('/'));
    let mut entries: Vec<Entry> = episodes.iter().map(|row| of_episode(row, site)).collect();
    for row in &movies {
        entries.extend(of_movie(row, site, from, to));
    }
    Ok(entries)
}

fn window(now: Timestamp) -> Option<(AirDate, AirDate)> {
    let today = AirDate::of_unix(now.secs())?;
    Some((today.plus_days(-BACK)?, today.plus_days(AHEAD)?))
}

fn of_episode(row: &CalendarEpisode, site: Option<&str>) -> Entry {
    let episode = &row.episode;
    Entry {
        uid: format!("tvmaze-{}@fusenet", row.tvmaze),
        summary: format!(
            "{} S{:02}E{:02} {}",
            episode.show, episode.season, episode.number, episode.title
        )
        .trim_end()
        .to_owned(),
        when: row.airs,
        stamp: row.read,
        url: site.map(|site| format!("{site}/series/{}#episode-{}", episode.series, episode.id)),
    }
}

/// The day a movie comes to cinemas and the day it comes out at home, those that are in the feed.
fn of_movie(
    row: &CalendarMovie,
    site: Option<&str>,
    from: AirDate,
    to: AirDate,
) -> impl Iterator<Item = Entry> {
    let movie = &row.movie;
    let title = match movie.year {
        Some(year) => format!("{} ({year})", movie.title),
        None => movie.title.clone(),
    };
    [
        ("cinemas", "in cinemas", movie.dates.cinemas),
        ("home", "at home", movie.dates.home()),
    ]
    .into_iter()
    .filter_map(move |(key, place, day)| {
        let day = AirDate::of_unix(day?.secs()).filter(|day| (from..=to).contains(day))?;
        Some(Entry {
            uid: format!("tmdb-{}-{key}@fusenet", row.tmdb),
            summary: format!("{title} {place}"),
            when: Airs::On(day),
            stamp: row.read,
            url: site.map(|site| format!("{site}/movies/{}", movie.id)),
        })
    })
}

/// What tells one feed from another, as the opaque part of an `ETag`. When each event was read is
/// not in it: a show is read again every day, and a client that has the same events has nothing
/// to fetch.
pub fn tag(entries: &[Entry]) -> String {
    let mut hasher = DefaultHasher::new();
    for entry in entries {
        (&entry.uid, &entry.summary, entry.when, &entry.url).hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// The feed.
pub fn write(entries: &[Entry]) -> String {
    let mut out = String::with_capacity(160 + entries.len() * 200);
    for text in [
        "BEGIN:VCALENDAR",
        "VERSION:2.0",
        "PRODID:-//fusenet//fusenet//EN",
        "CALSCALE:GREGORIAN",
        "NAME:fusenet",
        "X-WR-CALNAME:fusenet",
        "REFRESH-INTERVAL;VALUE=DURATION:PT1H",
        "X-PUBLISHED-TTL:PT1H",
    ] {
        line(&mut out, text);
    }
    for entry in entries {
        line(&mut out, "BEGIN:VEVENT");
        line(&mut out, &format!("UID:{}", entry.uid));
        line(&mut out, &format!("DTSTAMP:{}", moment(entry.stamp)));
        line(
            &mut out,
            &match entry.when {
                Airs::At(at) => format!("DTSTART:{}", moment(at)),
                Airs::On(day) => format!("DTSTART;VALUE=DATE:{}", date(day)),
            },
        );
        line(&mut out, &format!("SUMMARY:{}", text(&entry.summary)));
        if let Some(url) = &entry.url {
            line(&mut out, &format!("URL:{url}"));
        }
        line(&mut out, "TRANSP:TRANSPARENT");
        line(&mut out, "END:VEVENT");
    }
    line(&mut out, "END:VCALENDAR");
    out
}

/// `20240114`.
fn date(day: AirDate) -> String {
    format!("{:04}{:02}{:02}", day.year(), day.month(), day.day())
}

/// `20240115T010000Z`.
fn moment(at: Timestamp) -> String {
    let secs = at.secs().rem_euclid(86_400);
    let day = AirDate::of_unix(at.secs()).map_or_else(|| "19700101".to_owned(), date);
    format!(
        "{day}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// `value` as a TEXT of iCalendar (3.3.11): a line break is `\n`, and no other control character
/// is allowed.
fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.replace("\r\n", "\n").chars() {
        match c {
            '\\' => out.push_str(r"\\"),
            ';' => out.push_str(r"\;"),
            ',' => out.push_str(r"\,"),
            '\n' | '\r' => out.push_str(r"\n"),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Writes a line, folded at 75 bytes between two characters (3.1): the rest goes on in the next
/// line, after a space that is no part of it.
fn line(out: &mut String, text: &str) {
    let mut used = 0;
    for c in text.chars() {
        if used + c.len_utf8() > LINE {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(c);
        used += c.len_utf8();
    }
    out.push_str("\r\n");
}
