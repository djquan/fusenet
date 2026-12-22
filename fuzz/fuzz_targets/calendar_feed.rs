#![no_main]

use fusenet_server::calendar::{Entry, tag, write};
use fusenet_server::domain::Timestamp;
use fusenet_server::store::Airs;
use fusenet_tv::AirDate;
use libfuzzer_sys::fuzz_target;

/// A property of an event with its value as it was written, or as it reads once unescaped.
type Property = (String, String);

/// Reads a feed as RFC 5545 has it and nothing more leniently: lines of at most 75 bytes that end in
/// CRLF, folded between two characters (3.1), and `BEGIN` and `END` that nest.
fn read(feed: &str) -> Vec<Vec<Property>> {
    let mut lines: Vec<String> = Vec::new();
    let whole = feed.strip_suffix("\r\n").expect("the last line ends");
    for line in whole.as_bytes().split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        assert!(line.len() <= 75);
        let line = std::str::from_utf8(line).expect("a fold is between two characters");
        assert!(!line.contains(char::is_control), "{line:?}");
        match line.strip_prefix(' ') {
            Some(rest) => lines.last_mut().expect("a line to go on").push_str(rest),
            None => lines.push(line.to_owned()),
        }
    }
    assert_eq!(feed.matches('\n').count(), feed.matches("\r\n").count());
    let mut events = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    for line in &lines {
        let (name, value) = line.split_once(':').expect("a name and a value");
        match name {
            "BEGIN" => {
                assert_eq!(open.len(), usize::from(value == "VEVENT"));
                open.push(value);
                if value == "VEVENT" {
                    events.push(Vec::new());
                }
            }
            "END" => assert_eq!(open.pop(), Some(value)),
            _ if open.len() == 2 => {
                let event: &mut Vec<Property> = events.last_mut().expect("an open event");
                event.push((name.to_owned(), value.to_owned()));
            }
            _ => assert_eq!(open, ["VCALENDAR"]),
        }
    }
    assert!(open.is_empty());
    events
}

/// The value of a TEXT (3.3.11), which has no comma, semicolon or backslash but in an escape.
fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some(c @ ('\\' | ';' | ',')) => c,
                other => panic!("the escape {other:?}"),
            },
            ',' | ';' => panic!("a bare {c}"),
            c => c,
        });
    }
    out
}

/// The text of a title as a calendar shows it.
fn shown(text: &str) -> String {
    let lines = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', " ");
    lines
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let entries: Vec<Entry> = text
        .split('\0')
        .zip(1..)
        .map(|(summary, n): (&str, i64)| {
            // Any moment of the years 1 to 9999, which are all that a stamp and a day can have.
            let secs = summary.bytes().fold(n, |hash, byte| {
                hash.wrapping_mul(0x0100_0000_01b3)
                    .wrapping_add(i64::from(byte))
            });
            let secs = secs.rem_euclid(315_000_000_000) - 62_000_000_000;
            let day = AirDate::of_unix(secs).expect("a year a day can have");
            Entry {
                uid: format!("tvmaze-{n}@fusenet"),
                summary: summary.to_owned(),
                when: if n % 2 == 0 {
                    Airs::On(day)
                } else {
                    Airs::At(Timestamp::from_secs(secs))
                },
                stamp: Timestamp::from_secs(secs),
                url: (n % 3 == 0)
                    .then(|| format!("https://fusenet.example/series/{n}#episode-{n}")),
            }
        })
        .collect();
    let feed = write(&entries);
    let events = read(&feed);
    assert_eq!(events.len(), entries.len());
    for (event, entry) in events.iter().zip(&entries) {
        let names: Vec<&str> = event.iter().map(|(name, _)| name.as_str()).collect();
        let start = match entry.when {
            Airs::At(_) => "DTSTART",
            Airs::On(_) => "DTSTART;VALUE=DATE",
        };
        let mut wanted = vec!["UID", "DTSTAMP", start, "SUMMARY"];
        wanted.extend(entry.url.as_ref().map(|_| "URL"));
        wanted.push("TRANSP");
        assert_eq!(names, wanted);
        let value = |name: &str| {
            let found = event.iter().find(|(known, _)| known == name);
            found.map(|(_, value)| value.as_str())
        };
        assert_eq!(value("UID"), Some(entry.uid.as_str()));
        assert_eq!(unescape(value("SUMMARY").unwrap()), shown(&entry.summary));
        assert_eq!(value("URL"), entry.url.as_deref());
        let moment = value("DTSTAMP").unwrap().as_bytes();
        assert!(moment.len() == 16 && moment[8] == b'T' && moment[15] == b'Z');
        let day = value(start).unwrap();
        assert_eq!(day.len(), if start == "DTSTART" { 16 } else { 8 });
    }
    let again = entries.clone();
    assert_eq!(tag(&again), tag(&entries));
});
