//! Runs a [`TmdbServer`] on its own so a person, an agent or a journey can point
//! `[movies] metadata_url` of `fusenet serve` at it, or `curl` at TMDB's own JSON. It knows the
//! movies of a `--catalog` file and the shows of a `--shows` one, prints `listening <addr>` on stdout and serves until it is
//! killed.
//!
//! ```text
//! cargo run -p fusenet-testserver --example serve-tmdb -- --catalog movies.json --api-key KEY
//! ```

use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use fusenet_testserver::{FakeMovie, ReleaseKind, TmdbConfig, TmdbServer, TmdbShow};
use serde_json::Value;

const USAGE: &str = "\
usage: serve-tmdb --catalog FILE --api-key KEY [--shows FILE] [--requests-file FILE]

  --catalog FILE   the movies it knows, a JSON array of objects with id, title, and optionally
                   original_title, release_date (like 1999-03-31), status, runtime, imdb,
                   popularity and releases, each with country (US), kind (premiere, limited,
                   theatrical, digital, physical, tv) and day (like 1999-03-31)
  --api-key KEY    the key it takes
  --shows FILE     the shows it knows, a JSON array of objects with id, name, and optionally
                   first_air_date (like 2013-09-24), status, tvdb and seasons, each with number,
                   episodes and optionally first_day
  --requests-file FILE
                   write one line for each request the server gets, as it gets it: the path
                   without its query, which has the key";

struct Options {
    catalog: PathBuf,
    api_key: String,
    shows: Option<PathBuf>,
    requests_file: Option<PathBuf>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Options, String> {
    let (mut catalog, mut api_key, mut shows, mut requests_file) = (None, None, None, None);
    while let Some(flag) = raw.next() {
        let mut value = || raw.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--catalog" => catalog = Some(value()?.into()),
            "--api-key" => api_key = Some(value()?),
            "--shows" => shows = Some(value()?.into()),
            "--requests-file" => requests_file = Some(value()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(Options {
        catalog: catalog.ok_or("--catalog is missing")?,
        api_key: api_key.ok_or("--api-key is missing")?,
        shows,
        requests_file,
    })
}

/// The titles of a catalog's text, each read by `read`. `kind` names one in an error.
fn titles<T>(
    text: &str,
    kind: &str,
    read: impl Fn(&Value) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let entries: Vec<Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| read(entry).map_err(|e| format!("{kind} {index}: {e}")))
        .collect()
}

/// The titles of the catalog file at `path`.
fn titles_of<T>(
    path: &Path,
    kind: &str,
    read: impl Fn(&Value) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    titles(&text, kind, read).map_err(|e| format!("{}: {e}", path.display()))
}

fn text<'a>(entry: &'a Value, name: &str) -> Result<&'a str, String> {
    let value = entry.get(name).and_then(Value::as_str);
    value.ok_or(format!("{name} needs a string"))
}

fn number(entry: &Value, name: &str) -> Result<u32, String> {
    let value = entry.get(name).and_then(Value::as_u64);
    value
        .and_then(|number| u32::try_from(number).ok())
        .ok_or(format!("{name} needs a number that fits"))
}

fn movie(entry: &Value) -> Result<FakeMovie, String> {
    let has = |name: &str| entry.get(name).is_some_and(|value| !value.is_null());
    let date = has("release_date").then(|| text(entry, "release_date"));
    let mut movie = FakeMovie::new(
        number(entry, "id")?,
        text(entry, "title")?,
        date.transpose()?,
    );
    if has("original_title") {
        movie = movie.original_title(text(entry, "original_title")?);
    }
    if has("status") {
        movie = movie.status(text(entry, "status")?);
    }
    if has("imdb") {
        movie = movie.imdb(text(entry, "imdb")?);
    }
    if has("runtime") {
        movie = movie.runtime(number(entry, "runtime")?);
    }
    if let Some(popularity) = entry.get("popularity").and_then(Value::as_f64) {
        movie = movie.popularity(popularity);
    }
    for release in entry
        .get("releases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = match text(release, "kind")? {
            "premiere" => ReleaseKind::Premiere,
            "limited" => ReleaseKind::LimitedTheatrical,
            "theatrical" => ReleaseKind::Theatrical,
            "digital" => ReleaseKind::Digital,
            "physical" => ReleaseKind::Physical,
            "tv" => ReleaseKind::Tv,
            other => return Err(format!("{other} is no kind of release")),
        };
        movie = movie.release(text(release, "country")?, kind, text(release, "day")?);
    }
    Ok(movie)
}

fn show(entry: &Value) -> Result<TmdbShow, String> {
    let day = |of: &Value, name: &str| match of.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => text(of, name).map(|day| Some(day.to_owned())),
    };
    let first = day(entry, "first_air_date")?;
    let mut show = TmdbShow::new(number(entry, "id")?, text(entry, "name")?, first.as_deref());
    if entry.get("status").is_some() {
        show = show.status(text(entry, "status")?);
    }
    if entry.get("tvdb").is_some() {
        show = show.tvdb(number(entry, "tvdb")?);
    }
    let seasons = entry.get("seasons").and_then(Value::as_array);
    for season in seasons.into_iter().flatten() {
        let first = day(season, "first_day")?;
        show = show.season(
            number(season, "number")?,
            first.as_deref(),
            number(season, "episodes")?,
        );
    }
    Ok(show)
}

/// Appends the path of each request to `file`.
fn append_requests(file: &Path, seen: &[String]) -> std::io::Result<()> {
    let text: String = seen
        .iter()
        .map(|request| format!("{}\n", request.split('?').next().unwrap_or_default()))
        .collect();
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(text.as_bytes())
}

fn run() -> Result<Infallible, String> {
    let options = parse(std::env::args().skip(1))?;
    let movies = titles_of(&options.catalog, "movie", movie)?;
    let shows = match &options.shows {
        Some(path) => titles_of(path, "show", show)?,
        None => Vec::new(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let server = TmdbServer::start(TmdbConfig::new(options.api_key, movies).shows(shows))
            .await
            .map_err(|e| format!("cannot start the server: {e}"))?;
        println!("listening {}", server.addr());
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let Some(path) = &options.requests_file else {
            return std::future::pending().await;
        };
        let mut written = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            let seen = server.requests();
            append_requests(path, &seen[written..])
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            written = seen.len();
        }
    })
}

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve-tmdb: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_catalog_holds_movies_with_their_releases() {
        let read = titles(
            r#"[{"id": 603, "title": "The Matrix", "original_title": "Matrix", "status": "Released",
                 "release_date": "1999-03-31", "runtime": 136, "imdb": "tt0133093", "popularity": 80.5,
                 "releases": [{"country": "US", "kind": "digital", "day": "1999-09-21"}]},
                {"id": 7, "title": "Plain", "release_date": null}]"#,
            "movie",
            movie,
        )
        .unwrap();
        let full = FakeMovie::new(603, "The Matrix", Some("1999-03-31"))
            .original_title("Matrix")
            .runtime(136)
            .imdb("tt0133093")
            .popularity(80.5)
            .release("US", ReleaseKind::Digital, "1999-09-21");
        let plain = FakeMovie::new(7, "Plain", None);
        assert_eq!(format!("{read:?}"), format!("{:?}", [full, plain]));
    }

    #[test]
    fn a_movie_that_does_not_fit_is_an_error_that_names_it() {
        for (entry, says) in [
            (r#"{"title": "N"}"#, "movie 0: id needs a number that fits"),
            (r#"{"id": 1}"#, "movie 0: title needs a string"),
            (
                r#"{"id": 1, "title": "N", "releases": [{"kind": "vhs"}]}"#,
                "movie 0: vhs is no kind of release",
            ),
        ] {
            assert_eq!(
                titles(&format!("[{entry}]"), "movie", movie).err().unwrap(),
                says
            );
        }
    }

    #[test]
    fn a_catalog_of_shows_holds_their_seasons() {
        let read = titles(
            r#"[{"id": 1396, "name": "Show", "first_air_date": "2013-09-24", "status": "Ended", "tvdb": 81189,
                 "seasons": [{"number": 1, "episodes": 2, "first_day": "2013-09-24"}, {"number": 2, "episodes": 1}]},
                {"id": 7, "name": "Plain"}]"#,
            "show",
            show,
        )
        .unwrap();
        let full = TmdbShow::new(1396, "Show", Some("2013-09-24"))
            .status("Ended")
            .tvdb(81189)
            .season(1, Some("2013-09-24"), 2)
            .season(2, None, 1);
        let plain = TmdbShow::new(7, "Plain", None);
        assert_eq!(format!("{read:?}"), format!("{:?}", [full, plain]));
        let wrong = r#"[{"id": 1, "name": "N", "seasons": [{"number": 1}]}]"#;
        assert_eq!(
            titles(wrong, "show", show).err().unwrap(),
            "show 0: episodes needs a number that fits"
        );
    }

    #[test]
    fn both_options_are_needed() {
        let parsed = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        assert!(parsed(&["--catalog", "a", "--api-key", "k"]).is_ok());
        for args in [&["--catalog", "a"][..], &["--api-key", "k"], &["--nope"]] {
            assert!(parsed(args).is_err(), "{args:?}");
        }
    }
}
