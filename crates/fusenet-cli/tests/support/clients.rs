//! What the client contract tests of the SABnzbd API share: a server with a job in every state a
//! dashboard, an exporter or an app lists, the formats of the strings those clients parse, and a
//! call that keeps the status and the headers.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use fusenet_testserver::Faults;

use super::files_source;
use super::json::Json;
use super::origin::{Origin, Page};
use super::sab::urlencode;
use super::serve::{Resp, Serve};
use super::stack::{Make, Stack};

const FILES: [(&str, usize); 3] = [
    ("ok.bin", 60_000),
    ("lost.bin", 60_000),
    ("big.bin", 6_000_000),
];
const PART: usize = 20_000;
const SLOW: u64 = 30_000;

/// A server whose history has a job that completed and one that failed (an article of its file
/// is not on the news server). [`World::go_live`] adds what a poll finds in the queue.
pub struct World {
    pub stack: Stack,
    pub origin: Origin,
    pub done: String,
    pub failed: String,
    lost: String,
}

/// The jobs of a queue that is busy: one downloading at a few KB/s, one behind it, and a link
/// the origin answers with a 503, so it is fetched again and again.
pub struct Live {
    pub big: String,
    pub queued: String,
    pub link: String,
}

impl World {
    pub async fn start(name: &str) -> World {
        let lost = files_source(&FILES, PART).message_id(1, 2);
        let stack = Stack::start(
            name,
            Make {
                files: FILES.to_vec(),
                part_size: PART,
                faults: Faults {
                    missing: [lost.clone()].into(),
                    ..Faults::default()
                },
                downloads: "addurl_allowed_hosts = [\"127.0.0.1\"]\nbandwidth_max = \"1MB/s\"\n\
                            [[category]]\nname = \"books\"\ndir = \"books\"\n"
                    .to_owned(),
                ..Make::default()
            },
        )
        .await;
        let failed = stack.add_nzb("Lost.Job", &stack.nzb_of(1), "").await;
        stack.failed(&failed).await;
        let done = stack.add_nzb("Ok.Job", &stack.nzb_of(0), "").await;
        stack.completed(&done).await;
        let world = World {
            stack,
            origin: Origin::start().await,
            done,
            failed,
            lost,
        };
        world.until_speed(|speed| speed == "0").await;
        world
    }

    /// Polls the queue header until `check` holds of its `speed`: the measure falls to nothing at
    /// a pause and two seconds after the last body, and rises a moment after a job fetches.
    pub async fn until_speed(&self, check: impl Fn(&str) -> bool) {
        let started = Instant::now();
        loop {
            let queue = self.call("mode=queue").await;
            if check(queue.get("queue").get("speed").str()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the speed never settled: {queue:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn key(&self) -> String {
        self.stack.key()
    }

    pub fn serve(&self) -> &Serve {
        &self.stack.serve
    }

    pub async fn call(&self, query: &str) -> Json {
        self.stack.call(query).await
    }

    pub async fn raw(&self, query: &str) -> Resp {
        raw(&self.stack.serve, query, &self.key()).await
    }

    /// Slows the news server down and adds the jobs of a busy queue, and returns when the first
    /// is downloading and the queue has measured a speed.
    pub async fn go_live(&self) -> Live {
        self.stack.news.set_faults(Faults {
            missing: [self.lost.clone()].into(),
            slow_bytes_per_sec: Some(SLOW),
            ..Faults::default()
        });
        let big = self
            .stack
            .add_nzb("Big.Job", &self.stack.nzb_of(2), "")
            .await;
        let queued = self
            .stack
            .add_nzb("Second.Job", &self.stack.nzb_of(0), "")
            .await;
        self.origin.set("/stuck.nzb", Page::status(503));
        let link = self.origin.url("/stuck.nzb");
        let added = self
            .call(&format!(
                "mode=addurl&name={}&nzbname=Linked.Job&cat=tv",
                urlencode(&link)
            ))
            .await;
        let link = super::sab::added(&added);
        self.until_speed(|speed| speed != "0").await;
        Live { big, queued, link }
    }
}

/// `GET /api?<query>&apikey=<key>&output=json`, with the status and the headers.
pub async fn raw(serve: &Serve, query: &str, key: &str) -> Resp {
    serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await
}

/// Whether the reply says it is JSON, as aiohttp and `requests` read it.
pub fn is_json(response: &Resp) -> bool {
    response
        .header("content-type")
        .is_some_and(|value| value.starts_with("application/json"))
}

pub fn kind(json: &Json) -> &'static str {
    match json {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Num(_) => "number",
        Json::Str(_) => "string",
        Json::Arr(_) => "array",
        Json::Obj(_) => "object",
    }
}

/// Every `(key, kind)` is in `object` with that JSON type, the way a typed decoder reads it.
pub fn expect_kinds(what: &str, object: &Json, fields: &[(&str, &str)]) {
    for (key, want) in fields {
        assert!(object.has(key), "{what} has no {key}: {object:?}");
        assert_eq!(kind(object.get(key)), *want, "{what}.{key} in {object:?}");
    }
}

/// The text of a decimal number as a Go `,string` tag or Python's `float()` reads it.
pub fn decimal(text: &str) -> f64 {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    assert!(
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && fraction.bytes().all(|b| b.is_ascii_digit()),
        "{text:?} is not a decimal number"
    );
    text.parse().unwrap()
}

/// A whole number written as text, as `Integer.parseInt` reads it.
pub fn whole(text: &str) -> u64 {
    assert!(
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
        "{text:?} is not a whole number"
    );
    text.parse().unwrap()
}

fn scale(letter: &str) -> f64 {
    match letter {
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        "T" => 1024.0_f64.powi(4),
        "P" => 1024.0_f64.powi(5),
        other => panic!("{other:?} is not one of K M G T P"),
    }
}

/// `to_units` without a B: `608 K`, `1.5 M`, and a bare number of bytes below a K. This is what
/// `speed`, `diskspace*_norm` and the history sizes are. The bytes.
pub fn letter_size(text: &str) -> f64 {
    match text.split_once(' ') {
        None => whole(text) as f64,
        Some((number, letter)) => decimal(number) * scale(letter),
    }
}

/// `to_units` with a B: `300 KB`, `0 B`, as the sizes of a queue and of a slot are. The bytes.
pub fn b_size(text: &str) -> f64 {
    let (number, unit) = text
        .split_once(' ')
        .unwrap_or_else(|| panic!("{text:?} has no unit"));
    let number = decimal(number);
    match unit {
        "B" => number,
        _ => number * scale(unit.strip_suffix('B').unwrap_or_else(|| panic!("{text:?}"))),
    }
}

/// `H:MM:SS`, or `D:HH:MM:SS`, as the parts it splits into: Sonarr's rule, and NZBHydra2's for
/// three.
pub fn time_left(text: &str) -> Vec<u32> {
    let parts: Vec<&str> = text.split(':').collect();
    assert!(
        parts.len() == 3 || parts.len() == 4,
        "{text:?} is not H:MM:SS or D:HH:MM:SS"
    );
    for part in &parts[1..] {
        assert!(part.len() == 2, "{text:?}: {part:?} is not two digits");
    }
    parts
        .iter()
        .map(|part| {
            part.parse::<u32>()
                .unwrap_or_else(|_| panic!("{text:?}: {part:?}"))
        })
        .collect()
}

/// A dotted version as the integers it splits into, as CouchPotato and PEP 440 read it.
pub fn dotted(text: &str) -> Vec<u32> {
    text.split('.')
        .map(|part| {
            part.parse::<u32>()
                .unwrap_or_else(|_| panic!("{text:?} is not numeric and dotted"))
        })
        .collect()
}

/// The ids of the slots of a queue or a history answer, in order.
pub fn ids(answer: &Json, list: &str) -> Vec<String> {
    answer
        .get(list)
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

/// The slot of `id` in a queue or a history answer.
pub fn slot_in<'a>(answer: &'a Json, list: &str, id: &str) -> &'a Json {
    answer
        .get(list)
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("nzo_id").str() == id)
        .unwrap_or_else(|| panic!("{id} is not in {answer:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refuses<T>(read: impl FnOnce() -> T + std::panic::UnwindSafe) -> bool {
        std::panic::catch_unwind(read).is_err()
    }

    #[test]
    fn the_readers_take_what_sabnzbd_writes() {
        assert_eq!(decimal("191.87"), 191.87);
        assert_eq!(decimal("0"), 0.0);
        assert_eq!(whole("100"), 100);
        assert_eq!(letter_size("0"), 0.0);
        assert_eq!(letter_size("512"), 512.0);
        assert_eq!(letter_size("608 K"), 608.0 * 1024.0);
        assert_eq!(letter_size("1.5 M"), 1.5 * 1024.0 * 1024.0);
        assert_eq!(b_size("0 B"), 0.0);
        assert_eq!(b_size("300 KB"), 300.0 * 1024.0);
        assert_eq!(time_left("0:00:30"), [0, 0, 30]);
        assert_eq!(time_left("1:02:03:04"), [1, 2, 3, 4]);
        assert_eq!(dotted("4.5.0"), [4, 5, 0]);
    }

    #[test]
    fn the_readers_refuse_what_a_strict_client_throws_on() {
        for text in [
            "", "soon", "1e3", "NaN", "inf", ".5", "1.5.5", "1,5", "1 K", "--1",
        ] {
            assert!(refuses(|| decimal(text)), "{text:?}");
        }
        for text in ["", "12.5", "-1", "1 ", "+1"] {
            assert!(refuses(|| whole(text)), "{text:?}");
        }
        for text in ["608 KB", "608 k", "608 X", "608K", " 608 K", "608  K"] {
            assert!(refuses(|| letter_size(text)), "{text:?}");
        }
        for text in ["608 K", "608", "608 B ", "1 XB", "300KB", "300 MiB"] {
            assert!(refuses(|| b_size(text)), "{text:?}");
        }
        for text in [
            "",
            "soon",
            "0:00",
            "0:0:00",
            "0:00:00.5",
            "1:2:3:4:5",
            "0:00:-1",
            "-1:00:00",
        ] {
            assert!(refuses(|| time_left(text)), "{text:?}");
        }
        for text in ["develop", "4.5", "4.x.0", "", "4..0"] {
            if text == "4.5" {
                assert_eq!(dotted(text), [4, 5]);
            } else {
                assert!(refuses(|| dotted(text)), "{text:?}");
            }
        }
    }
}
