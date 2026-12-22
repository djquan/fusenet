//! System, Log: the end of fusenet's log file, and a download of it.
//!
//! ```text
//!   GET /system/log            ──► Logs::tail ──► visible_log (setup token out, secrets out)
//!                                    ──► the newest 500 lines, newest first, a level on each
//!   GET /system/log/download   ──► the text of `showlog`: the log, then the settings, redacted
//! ```
//!
//! A log line is text that anyone who can reach the server may have shaped (a refused file name,
//! a request path), so the page prints each with the escaping every value gets. The filters are
//! the visitor's and run in the browser over the 500 lines the page holds; **Refresh** reads the
//! file again.

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use crate::domain::Timestamp;
use crate::http::date;
use crate::http::pages::render;
use crate::http::process::showlog_text;
use crate::http::reply;
use crate::http::sab::showlog::{FILE_NAME, visible_log};
use crate::http::ui::pages::SYSTEM;
use crate::http::ui::settings::{Stamp, Tab, tabs};
use crate::http::ui::{Chrome, Visit};

/// How many lines the page holds.
const LINES: usize = 500;
/// How much of the end of the file is read to find them.
const TAIL: usize = 2 << 20;

const LEVELS: [(&str, &str); 5] = [
    ("ERROR", "error"),
    ("WARN", "warn"),
    ("INFO", "info"),
    ("DEBUG", "debug"),
    ("TRACE", "trace"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// When the line was written, which the page shows in the visitor's own zone. `None` for a
    /// line that does not start with a time, such as the second line of a message.
    pub at: Option<Stamp>,
    /// The line after its time.
    pub text: String,
    pub level: &'static str,
}

/// A line's time, when it starts with one, and the rest of it.
fn time_of(line: &str) -> (Option<Stamp>, &str) {
    let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
    match date::parse(first) {
        Some(secs) if first.contains('T') => (
            Some(Stamp::of(Timestamp::from_secs(secs))),
            rest.trim_start(),
        ),
        _ => (None, line),
    }
}

/// The level a line says it has: the word in front of the message, which the line's time may
/// come before.
fn level_of(line: &str) -> Option<&'static str> {
    line.split_whitespace().take(2).find_map(|word| {
        LEVELS
            .iter()
            .find(|(name, _)| *name == word)
            .map(|(_, level)| *level)
    })
}

/// The newest `max` lines of `text`, newest first. A line that says no level of its own, such as
/// the second line of a message, has the level of the line it continues.
fn lines(text: &str, max: usize) -> Vec<Line> {
    let mut level = "info";
    let mut all: Vec<Line> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            level = level_of(line).unwrap_or(level);
            let (at, text) = time_of(line);
            Line {
                at,
                text: text.to_owned(),
                level,
            }
        })
        .collect();
    let start = all.len().saturating_sub(max);
    all.drain(..start);
    all.reverse();
    all
}

#[derive(Template)]
#[template(path = "system_log.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    /// `None`: there is no log file.
    lines: Option<Vec<Line>>,
    refresh: String,
    download: String,
}

impl Page<'_> {
    /// How many lines the page holds, and that they are the newest when the log may have more.
    fn count_text(&self) -> String {
        match self.lines.as_deref().map(<[Line]>::len) {
            None => "There is no log file.".to_owned(),
            Some(1) => "1 line".to_owned(),
            Some(LINES) => format!("Newest {LINES} lines"),
            Some(n) => format!("{n} lines"),
        }
    }
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let startup = visit.app.startup();
    let logs = startup.logs.clone();
    let redactor = visit.app.live().redactor().clone();
    let read = tokio::task::spawn_blocking(move || {
        logs.tail(TAIL).unwrap_or_else(|error| {
            tracing::warn!(%error, "the log could not be read for the System page");
            None
        })
    })
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "the log could not be read for the System page");
        None
    });
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            tabs: tabs(&visit.base, "system", &SYSTEM, "log"),
            lines: read.map(|text| lines(&visible_log(&text, &redactor), LINES)),
            refresh: visit.at("/system/log"),
            download: visit.at("/system/log/download"),
        }),
    )
}

/// `Download log`: what `showlog` answers, as a file.
pub async fn download(visit: &Visit) -> Response<Body> {
    match showlog_text(&visit.app).await {
        Ok(text) => {
            let mut response = reply::message(StatusCode::OK, text);
            if let Ok(disposition) =
                HeaderValue::from_str(&format!("attachment; filename=\"{FILE_NAME}\""))
            {
                response
                    .headers_mut()
                    .insert(header::CONTENT_DISPOSITION, disposition);
            }
            response
        }
        Err(error) => {
            tracing::warn!(%error, "the log could not be made ready to download");
            reply::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not read its log. Try again.",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_the_word_before_the_message_whether_or_not_a_time_comes_first() {
        assert_eq!(
            level_of("2026-12-07T10:00:00.123456Z  INFO fusenet: listening"),
            Some("info")
        );
        assert_eq!(level_of("2026-12-07T10:00:00Z ERROR x: y"), Some("error"));
        assert_eq!(level_of("WARN seeded line"), Some("warn"));
        assert_eq!(level_of("2026-12-07T10:00:00Z TRACE x"), Some("trace"));
        assert_eq!(level_of("a continuation: ERROR is a word here"), None);
        assert_eq!(level_of("2026 info lower case is not a level"), None);
        assert_eq!(level_of(""), None);
    }

    #[test]
    fn the_newest_lines_come_first_and_a_line_with_no_level_has_its_parents() {
        let text = "\n2026-12-07T10:00:00Z  INFO a\n2026-12-07T10:00:01Z  WARN b\nmore of b\n\n2026-12-07T10:00:02Z ERROR c\nmore of c\n";
        let shown = lines(text, 100);
        let said: Vec<(Option<&str>, &str, &str)> = shown
            .iter()
            .map(|line| {
                (
                    line.at.as_ref().map(|at| at.iso.as_str()),
                    line.text.as_str(),
                    line.level,
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                (None, "more of c", "error"),
                (Some("2026-12-07T10:00:02Z"), "ERROR c", "error"),
                (None, "more of b", "warn"),
                (Some("2026-12-07T10:00:01Z"), "WARN b", "warn"),
                (Some("2026-12-07T10:00:00Z"), "INFO a", "info"),
            ]
        );
        let two = lines(text, 2);
        assert_eq!(two.len(), 2);
        assert_eq!(two[1].text, "ERROR c");
        assert!(lines("", 5).is_empty());
    }
}
