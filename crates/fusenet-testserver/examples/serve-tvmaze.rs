//! Runs a [`TvmazeServer`] on its own so a person, an agent or a journey can point
//! `[series] metadata_url` of `fusenet serve` at it, or `curl` at TVmaze's own JSON. It knows
//! one show with a season of aired episodes and a season's worth of episodes still to come, or
//! the shows of a `--catalog` file, prints `listening <addr>` on stdout and serves until it is
//! killed.
//!
//! ```text
//! cargo run -p fusenet-testserver --example serve-tvmaze -- [options]
//! ```

use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fusenet_testserver::{FakeShow, TvmazeConfig, TvmazeServer};
use serde_json::Value;

const USAGE: &str = "\
usage: serve-tvmaze [options]

  --show NAME            the show's name (default Show)
  --id ID                its TVmaze id (default 1001)
  --tvdb ID              its TheTVDB id, 0 for none (default 81189)
  --premiered DATE       the date it premiered, like 2013-09-24 (default 2013-09-24)
  --aired N              how many episodes of season 1 have aired, each a day after the one
                         before and the first on the premiere date (default 1)
  --upcoming N           how many more episodes follow them, the first 30 days from now and
                         each a day after the one before (default 1)
  --catalog FILE         know the shows of this JSON file instead of the one above: an array
                         of objects with id, name, and optionally premiered, ended, status,
                         network, web_channel, country (null for none, US if left out), tvdb,
                         updated, type, genres, days (of the week), titles (other ones, each
                         a name or [name, country]) and episodes, each with
                         season, title, number (none for a special), airstamp (seconds since
                         1970, none for no date), airdate (where it airs, when that is another
                         day) and untimed (true for an episode TVmaze gives no time of day)
  --requests-file FILE   write one line for each request the server gets, as it gets it:
                         the path and query";

const SECONDS_PER_DAY: i64 = 86_400;
const UPCOMING_AFTER: i64 = 30 * SECONDS_PER_DAY;

struct Options {
    show: String,
    id: u32,
    tvdb: u32,
    premiered: String,
    aired: u32,
    upcoming: u32,
    catalog: Option<PathBuf>,
    requests_file: Option<PathBuf>,
}

fn number<T: std::str::FromStr>(flag: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{flag} needs a number, not {text}"))
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        show: "Show".to_owned(),
        id: 1001,
        tvdb: 81189,
        premiered: "2013-09-24".to_owned(),
        aired: 1,
        upcoming: 1,
        catalog: None,
        requests_file: None,
    };
    while let Some(flag) = raw.next() {
        let mut value = || raw.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--show" => options.show = value()?,
            "--id" => options.id = number(&flag, &value()?)?,
            "--tvdb" => options.tvdb = number(&flag, &value()?)?,
            "--premiered" => options.premiered = value()?,
            "--aired" => options.aired = number(&flag, &value()?)?,
            "--upcoming" => options.upcoming = number(&flag, &value()?)?,
            "--catalog" => options.catalog = Some(value()?.into()),
            "--requests-file" => options.requests_file = Some(value()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

/// Midnight UTC of a `YYYY-MM-DD` date, in seconds since 1970.
fn midnight(date: &str) -> Result<i64, String> {
    let bad = || format!("--premiered needs a date like 2013-09-24, not {date}");
    let mut parts = date.splitn(3, '-');
    let mut next = || -> Result<i64, String> {
        parts
            .next()
            .and_then(|part| part.parse().ok())
            .ok_or_else(bad)
    };
    let (year, month, day) = (next()?, next()?, next()?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(bad());
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Ok((era * 146_097 + day_of_era - 719_468) * SECONDS_PER_DAY)
}

/// The show: `aired` episodes from the premiere on, then `upcoming` ones from `now` plus 30 days.
fn show_of(options: &Options, now: i64) -> Result<FakeShow, String> {
    let premiere = midnight(&options.premiered)?;
    let mut show = FakeShow::new(options.id, &options.show, Some(&options.premiered));
    if options.tvdb != 0 {
        show = show.tvdb(options.tvdb);
    }
    for index in 0..options.aired {
        show = show.episode(
            1,
            index + 1,
            format!("Episode {}", index + 1),
            Some(premiere + i64::from(index) * SECONDS_PER_DAY),
        );
    }
    for index in 0..options.upcoming {
        let number = options.aired + index + 1;
        show = show.episode(
            1,
            number,
            format!("Episode {number}"),
            Some(now + UPCOMING_AFTER + i64::from(index) * SECONDS_PER_DAY),
        );
    }
    Ok(show)
}

/// The shows of the catalog file at `path`.
fn catalog(path: &Path) -> Result<Vec<FakeShow>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let entries: Vec<Value> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            show_from(entry).map_err(|e| format!("{}: show {index}: {e}", path.display()))
        })
        .collect()
}

/// The text of `name` in `entry`, `None` when it is left out or null.
fn text<'a>(entry: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    match entry.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or(format!("{name} needs a string")),
    }
}

/// The texts of the array `name` in `entry`, none when it is left out.
fn texts<'a>(entry: &'a Value, name: &str) -> Result<Vec<&'a str>, String> {
    let wrong = || format!("{name} needs an array of strings");
    match entry.get(name) {
        None => Ok(Vec::new()),
        Some(list) => (list.as_array().ok_or_else(wrong)?.iter())
            .map(|text| text.as_str().ok_or_else(wrong))
            .collect(),
    }
}

/// The number of `name` in `entry`, `None` when it is left out or null.
fn whole<T: TryFrom<i64>>(entry: &Value, name: &str) -> Result<Option<T>, String> {
    match entry.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .and_then(|number| T::try_from(number).ok())
            .map(Some)
            .ok_or(format!("{name} needs a number that fits")),
    }
}

fn show_from(entry: &Value) -> Result<FakeShow, String> {
    let id = whole(entry, "id")?.ok_or("id needs a number")?;
    let name = text(entry, "name")?.ok_or("name needs a string")?;
    let mut show = FakeShow::new(id, name, text(entry, "premiered")?);
    if let Some(ended) = text(entry, "ended")? {
        show = show.ended(ended);
    }
    if let Some(status) = text(entry, "status")? {
        show = show.status(status);
    }
    for title in entry
        .get("titles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let part = |at: usize| title.get(at).and_then(Value::as_str);
        let name = title
            .as_str()
            .or_else(|| part(0))
            .ok_or("titles needs names")?;
        show = show.title(name, part(1));
    }
    if let Some(network) = text(entry, "network")? {
        show = show.network(network);
    }
    if let Some(channel) = text(entry, "web_channel")? {
        show = show.web_channel(channel);
    }
    if entry.get("country").is_some() {
        show = show.country(text(entry, "country")?);
    }
    if let Some(tvdb) = whole(entry, "tvdb")? {
        show = show.tvdb(tvdb);
    }
    if let Some(updated) = whole(entry, "updated")? {
        show = show.updated(updated);
    }
    if let Some(kind) = text(entry, "type")? {
        show = show.kind(kind);
    }
    show = show.genres(&texts(entry, "genres")?);
    show = show.days(&texts(entry, "days")?);
    let episodes = match entry.get("episodes") {
        None => &Vec::new(),
        Some(list) => list.as_array().ok_or("episodes needs an array")?,
    };
    for (index, episode) in episodes.iter().enumerate() {
        let wrong = |e: String| format!("episode {index}: {e}");
        let season = whole(episode, "season")
            .map_err(wrong)?
            .ok_or_else(|| wrong("season needs a number".to_owned()))?;
        let title = text(episode, "title")
            .map_err(wrong)?
            .ok_or_else(|| wrong("title needs a string".to_owned()))?;
        let airstamp = whole(episode, "airstamp").map_err(wrong)?;
        show = match whole(episode, "number").map_err(wrong)? {
            Some(number) => show.episode(season, number, title, airstamp),
            None => show.special(season, title, airstamp),
        };
        if let Some(airdate) = text(episode, "airdate").map_err(wrong)? {
            show = show.on(airdate);
        }
        if episode.get("untimed").and_then(Value::as_bool) == Some(true) {
            show = show.untimed();
        }
    }
    Ok(show)
}

/// Appends a line for each request to `path`, and says how many it wrote.
fn append_requests(path: &std::path::Path, seen: &[String]) -> usize {
    if seen.is_empty() {
        return 0;
    }
    let text: String = seen.iter().map(|request| format!("{request}\n")).collect();
    let wrote = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    match wrote {
        Ok(()) => seen.len(),
        Err(error) => {
            eprintln!("serve-tvmaze: {}: {error}", path.display());
            0
        }
    }
}

fn run() -> Result<Infallible, String> {
    let options = parse(std::env::args().skip(1))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).map_err(|e| e.to_string()))?;
    let shows = match &options.catalog {
        Some(path) => catalog(path)?,
        None => vec![show_of(&options, now)?],
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let server = TvmazeServer::start(TvmazeConfig::new(shows))
            .await
            .map_err(|e| format!("cannot start the server: {e}"))?;
        println!("listening {}", server.addr());
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut written = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            if let Some(path) = &options.requests_file {
                written += append_requests(path, &server.requests()[written..]);
            }
        }
    })
}

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve-tvmaze: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn parsed(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn the_flags_set_the_show() {
        let options = parsed(&[
            "--show",
            "Other",
            "--id",
            "7",
            "--tvdb",
            "0",
            "--premiered",
            "2020-02-29",
            "--aired",
            "3",
            "--upcoming",
            "2",
            "--requests-file",
            "/tmp/requests",
            "--catalog",
            "/tmp/shows.json",
        ])
        .unwrap();
        assert_eq!(
            (
                options.show.as_str(),
                options.id,
                options.tvdb,
                options.premiered.as_str(),
                options.aired,
                options.upcoming,
                options.requests_file,
            ),
            (
                "Other",
                7,
                0,
                "2020-02-29",
                3,
                2,
                Some(PathBuf::from("/tmp/requests"))
            )
        );
        assert_eq!(options.catalog, Some(PathBuf::from("/tmp/shows.json")));
    }

    fn written(name: &str, text: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("serve-tvmaze-{name}-{}.json", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_catalog_holds_shows_with_their_episodes_and_specials() {
        let path = written(
            "catalog",
            r#"[
              {"id": 7, "name": "Copper and Ash", "premiered": "2024-01-02", "ended": "2025-03-04",
               "status": "Ended", "network": "Bramble", "web_channel": "Stream", "country": "GB",
               "tvdb": 99, "updated": 5,
               "episodes": [
                 {"season": 1, "number": 1, "title": "One", "airstamp": 1704153600},
                 {"season": 1, "title": "A Christmas", "airstamp": 1704240000},
                 {"season": 2, "number": 1, "title": "Later"},
                 {"season": 2, "number": 2, "title": "Streamed", "airstamp": 1704326400, "untimed": true}
               ]},
              {"id": 8, "name": "Plain", "country": null}
            ]"#,
        );
        let shows = catalog(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let full = FakeShow::new(7, "Copper and Ash", Some("2024-01-02"))
            .ended("2025-03-04")
            .status("Ended")
            .network("Bramble")
            .web_channel("Stream")
            .country(Some("GB"))
            .tvdb(99)
            .updated(5)
            .episode(1, 1, "One", Some(1_704_153_600))
            .special(1, "A Christmas", Some(1_704_240_000))
            .episode(2, 1, "Later", None)
            .episode(2, 2, "Streamed", Some(1_704_326_400))
            .untimed();
        let plain = FakeShow::new(8, "Plain", None).country(None);
        assert_eq!(format!("{:?}", shows), format!("{:?}", [full, plain]));
    }

    #[test]
    fn a_catalog_show_that_does_not_fit_is_an_error_that_names_it() {
        for (entry, says) in [
            (r#"{"name": "N"}"#, "show 1: id needs a number"),
            (r#"{"id": 1}"#, "show 1: name needs a string"),
            (
                r#"{"id": -1, "name": "N"}"#,
                "show 1: id needs a number that fits",
            ),
            (
                r#"{"id": 1, "name": "N", "episodes": {}}"#,
                "show 1: episodes needs an array",
            ),
            (
                r#"{"id": 1, "name": "N", "episodes": [{"season": 1, "number": 1}]}"#,
                "show 1: episode 0: title needs a string",
            ),
            (
                r#"{"id": 1, "name": "N", "episodes": [{"season": 1, "title": "T", "airstamp": "soon"}]}"#,
                "show 1: episode 0: airstamp needs a number that fits",
            ),
        ] {
            let path = written(
                "refused",
                &format!(r#"[{{"id": 1, "name": "Fine"}}, {entry}]"#),
            );
            let error = catalog(&path).err().unwrap();
            std::fs::remove_file(path).unwrap();
            assert!(error.ends_with(says), "{error}");
        }
    }

    #[test]
    fn a_flag_that_is_not_one_or_has_no_value_or_no_number_is_refused() {
        assert_eq!(parsed(&["--nope"]).err().unwrap(), "unknown option --nope");
        assert_eq!(
            parsed(&["--id"]).err().unwrap(),
            "--id needs a value".to_owned()
        );
        assert_eq!(
            parsed(&["--aired", "many"]).err().unwrap(),
            "--aired needs a number, not many"
        );
    }

    #[test]
    fn a_date_is_midnight_utc() {
        assert_eq!(midnight("1970-01-01").unwrap(), 0);
        assert_eq!(midnight("2013-09-24").unwrap(), 1_379_980_800);
        assert_eq!(midnight("2020-02-29").unwrap(), 1_582_934_400);
        assert!(midnight("2013-13-01").is_err());
        assert!(midnight("yesterday").is_err());
    }
}
