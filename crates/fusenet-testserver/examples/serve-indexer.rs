//! Runs an [`IndexerServer`] on its own so a person, an agent or a journey can point a real
//! Newznab client at it with curl. It lists episodes of one show, every one of which downloads
//! the same NZB, or the releases of a `--catalog` file, prints `listening <addr>` on stdout and
//! serves until it is killed. Faults are set by flags and, while it runs, by editing
//! `--faults-file`.
//!
//! ```text
//! cargo run -p fusenet-testserver --example serve-indexer -- [options]
//! ```

use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use fusenet_newznab::ApiLimits;
use fusenet_testserver::{
    ArticleSource, ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, LinkKey, Malformed,
    Release, SeenKind, SeenRequest, Takedown, dated_episodes,
};
use serde_json::Value;

const USAGE: &str = "\
usage: serve-indexer [options]

  --api-key KEY          the key a search and a download need (default indexerkey)
  --api-path PATH        the path of the API (default /api)
  --tls                  serve HTTPS with the certificate of fixtures/nntp/tls, for 127.0.0.1 and
                         localhost, and start links with https://
  --nzb FILE             the NZB every release downloads (default: an NZB of one 100000 byte
                         file that no news server serves)
  --catalog FILE         list the releases of this JSON file instead of the episodes of --show:
                         an array of objects with title, guid, posted (seconds since 1970),
                         size, nzb (a file, relative to the catalog's folder), and optionally
                         categories (default [5000, 5040]), tvdb, tmdb, season, episode, grabs
                         and aired_on, the day of a daily show's episode, like 2024-01-15
  --show NAME            the show whose episodes are listed (default Show)
  --tvdb ID              its TVDB id (default 81189)
  --releases N           how many episodes (default 25)
  --movies N             N movies besides, in the categories 2000 and 2040 (default 0)
  --albums N             N albums besides, in the categories 3000 and 3010 (default 0)
  --newest EPOCH         when the newest was posted (default 1700000000)
  --step-seconds N       how long before the one before each of the others was posted (default 3600)
  --description-bytes N  give every release a description of N bytes, so that a page weighs what
                         a real indexer's does (default: no description)
  --requests-file FILE   write one line for each request the server gets, as it gets it:
                         `caps`, `search FUNCTION`, `download GUID` or `other`, then the path and query
  --faults-file FILE     read the faults below from this file, one `flag value` per line, and
                         again whenever it changes, every 100 ms, before the requests of that tick are
                         written: a request that shows in --requests-file was seen after the faults
                         written before it were applied. An empty file means no faults

faults, each of which is also a flag:
  --api-delay-ms MS             answer caps and searches MS late
  --download-delay-ms MS        answer downloads MS late
  --rate-limit SECONDS          answer 429 with this Retry-After and `Request limit reached`
  --error STATUS:CODE:TEXT      answer every request with this error document
  --takedown GUID:KIND          answer the download of GUID as taken down; KIND is 404, 410
                                or 300 (an error document with status 200). Repeatable
  --non-nzb GUID                answer the download of GUID with an HTML page. Repeatable
  --malformed KIND              items, truncated or html
  --missing-sizes               leave every size out
  --api-limits CUR:MAX:GRABCUR:GRABMAX
                                add newznab:apilimits to every page
  --page-cap N                  at most N items a page whatever `limit` says
  --total N                     say N in newznab:response whatever was found
  --link-key KIND               apikey, r or fetch: where a link carries the key
  --link-origin URL             start links with URL instead of this server's address
  --redirect-download-to URL    answer downloads with a 302 to URL
  --hostile-strings             put markup and javascript: URLs in titles and comments
  --key-in-extras               put the key in comments and a cover URL too";

struct Options {
    api_key: String,
    api_path: String,
    tls: bool,
    nzb: Option<PathBuf>,
    catalog: Option<PathBuf>,
    show: String,
    tvdb: u32,
    releases: usize,
    movies: usize,
    albums: usize,
    newest: i64,
    step_seconds: i64,
    description_bytes: usize,
    faults_file: Option<PathBuf>,
    requests_file: Option<PathBuf>,
    faults: IndexerFaults,
}

fn number<T: std::str::FromStr>(flag: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{flag} needs a number, not {text}"))
}

/// Applies a fault flag and the value it takes from `args`. `Ok(false)` means the flag is not a
/// fault.
fn apply_fault(
    faults: &mut IndexerFaults,
    flag: &str,
    args: &mut impl Iterator<Item = String>,
) -> Result<bool, String> {
    let mut value = || args.next().ok_or(format!("{flag} needs a value"));
    match flag {
        "--api-delay-ms" => {
            faults.api_delay = Some(Duration::from_millis(number(flag, &value()?)?));
        }
        "--download-delay-ms" => {
            faults.download_delay = Some(Duration::from_millis(number(flag, &value()?)?));
        }
        "--rate-limit" => faults.rate_limit = Some(number(flag, &value()?)?),
        "--error" => {
            let text = value()?;
            let mut parts = text.splitn(3, ':');
            let (Some(status), Some(code), Some(description)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Err(format!("--error needs STATUS:CODE:TEXT, not {text}"));
            };
            faults.error = Some(ErrorReply {
                status: number(flag, status)?,
                code: number(flag, code)?,
                description: description.to_owned(),
            });
        }
        "--takedown" => {
            let text = value()?;
            let (guid, kind) = text
                .rsplit_once(':')
                .ok_or(format!("--takedown needs GUID:KIND, not {text}"))?;
            let kind = match kind {
                "404" => Takedown::NotFound,
                "410" => Takedown::Gone,
                "300" => Takedown::ErrorDocument,
                other => return Err(format!("--takedown KIND is 404, 410 or 300, not {other}")),
            };
            faults.takedowns.insert(guid.to_owned(), kind);
        }
        "--non-nzb" => {
            faults.non_nzb.insert(value()?);
        }
        "--malformed" => {
            faults.malformed = Some(match value()?.as_str() {
                "items" => Malformed::Items,
                "truncated" => Malformed::Truncated,
                "html" => Malformed::Html,
                other => {
                    return Err(format!(
                        "--malformed is items, truncated or html, not {other}"
                    ));
                }
            });
        }
        "--missing-sizes" => faults.missing_sizes = true,
        "--api-limits" => {
            let text = value()?;
            let numbers: Vec<u32> = text
                .split(':')
                .map(|part| number(flag, part))
                .collect::<Result<_, _>>()?;
            let [api_current, api_max, grab_current, grab_max] = numbers[..] else {
                return Err(format!(
                    "--api-limits needs CUR:MAX:GRABCUR:GRABMAX, not {text}"
                ));
            };
            faults.api_limits = Some(ApiLimits {
                api_current: Some(api_current),
                api_max: Some(api_max),
                grab_current: Some(grab_current),
                grab_max: Some(grab_max),
                ..ApiLimits::default()
            });
        }
        "--page-cap" => faults.page_cap = Some(number(flag, &value()?)?),
        "--total" => faults.total = Some(number(flag, &value()?)?),
        "--link-key" => {
            faults.link_key = match value()?.as_str() {
                "apikey" => LinkKey::ApiKey,
                "r" => LinkKey::RParam,
                "fetch" => LinkKey::FetchPath,
                other => return Err(format!("--link-key is apikey, r or fetch, not {other}")),
            };
        }
        "--link-origin" => faults.link_origin = Some(value()?),
        "--redirect-download-to" => faults.redirect_download_to = Some(value()?),
        "--hostile-strings" => faults.hostile_strings = true,
        "--key-in-extras" => faults.key_in_extras = true,
        _ => return Ok(false),
    }
    Ok(true)
}

/// The faults a faults file holds: one flag per line, and after it, if it takes one, its value
/// as the rest of the line.
fn faults_from_text(text: &str) -> Result<IndexerFaults, String> {
    let mut faults = IndexerFaults::default();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (flag, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let mut args = std::iter::once(value.trim().to_owned());
        if !apply_fault(&mut faults, flag, &mut args)? {
            return Err(format!("{flag} is not a fault"));
        }
    }
    Ok(faults)
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        api_key: "indexerkey".to_owned(),
        api_path: "/api".to_owned(),
        tls: false,
        nzb: None,
        catalog: None,
        show: "Show".to_owned(),
        tvdb: 81189,
        releases: 25,
        movies: 0,
        albums: 0,
        newest: 1_700_000_000,
        step_seconds: 3600,
        description_bytes: 0,
        faults_file: None,
        requests_file: None,
        faults: IndexerFaults::default(),
    };
    while let Some(flag) = raw.next() {
        if apply_fault(&mut options.faults, &flag, &mut raw)? {
            continue;
        }
        let mut value = || raw.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--api-key" => options.api_key = value()?,
            "--api-path" => options.api_path = value()?,
            "--tls" => options.tls = true,
            "--nzb" => options.nzb = Some(value()?.into()),
            "--catalog" => options.catalog = Some(value()?.into()),
            "--show" => options.show = value()?,
            "--tvdb" => options.tvdb = number(&flag, &value()?)?,
            "--releases" => options.releases = number(&flag, &value()?)?,
            "--movies" => options.movies = number(&flag, &value()?)?,
            "--albums" => options.albums = number(&flag, &value()?)?,
            "--newest" => options.newest = number(&flag, &value()?)?,
            "--step-seconds" => options.step_seconds = number(&flag, &value()?)?,
            "--description-bytes" => options.description_bytes = number(&flag, &value()?)?,
            "--faults-file" => options.faults_file = Some(value()?.into()),
            "--requests-file" => options.requests_file = Some(value()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

/// `bytes` bytes of text that read like an indexer's description of the release `title`.
fn description(title: &str, bytes: usize) -> String {
    let line = format!("{title}: video 1920x1080 h264, audio English AAC 2.0, subtitles English. ");
    line.chars().cycle().take(bytes).collect()
}

/// The releases of the catalog file at `path`, each with the NZB its `nzb` names.
fn catalog(path: &Path) -> Result<Vec<Release>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let entries: Vec<Value> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            release_of(entry, folder)
                .map_err(|e| format!("{}: release {index}: {e}", path.display()))
        })
        .collect()
}

/// One release of a catalog, its NZB read from `folder` unless its path is absolute.
fn release_of(entry: &Value, folder: &Path) -> Result<Release, String> {
    let text = |name: &str| {
        entry
            .get(name)
            .and_then(Value::as_str)
            .ok_or(format!("{name} needs a string"))
    };
    let number = |name: &str| -> Result<Option<u64>, String> {
        match entry.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .map(Some)
                .ok_or(format!("{name} needs a number")),
        }
    };
    let small = |name: &str| -> Result<Option<u32>, String> {
        number(name)?
            .map(|value| u32::try_from(value).map_err(|_| format!("{name} is too large")))
            .transpose()
    };
    let posted = entry
        .get("posted")
        .and_then(Value::as_i64)
        .ok_or("posted needs a number")?;
    let size = number("size")?.ok_or("size needs a number")?;
    let nzb_path = folder.join(text("nzb")?);
    let nzb =
        std::fs::read(&nzb_path).map_err(|e| format!("cannot read {}: {e}", nzb_path.display()))?;
    let mut release = Release::new(text("title")?, text("guid")?, posted, size, nzb);
    if let Some(categories) = entry.get("categories") {
        release.item.categories = categories
            .as_array()
            .ok_or("categories needs an array")?
            .iter()
            .map(|category| {
                category
                    .as_u64()
                    .and_then(|number| u32::try_from(number).ok())
                    .ok_or("categories needs numbers")
            })
            .collect::<Result<_, _>>()?;
    }
    release.item.ids.tvdb = small("tvdb")?;
    release.item.ids.tmdb = small("tmdb")?;
    if let Some(grabs) = small("grabs")? {
        release.item.grabs = Some(grabs);
    }
    if let Some(season) = small("season")? {
        release
            .item
            .attrs
            .push(("season".to_owned(), format!("S{season:02}")));
    }
    if let Some(episode) = small("episode")? {
        release
            .item
            .attrs
            .push(("episode".to_owned(), format!("E{episode:02}")));
    }
    if let Some(day) = entry.get("aired_on") {
        let wrong = "aired_on needs a day like 2024-01-15";
        let mut parts = day.as_str().ok_or(wrong)?.split('-');
        let mut next = || {
            parts
                .next()
                .and_then(|part| part.parse::<u16>().ok())
                .ok_or(wrong)
        };
        let (year, month, day) = (next()?, next()?, next()?);
        let small = |number: u16| u8::try_from(number).map_err(|_| wrong);
        release = release.aired_on(year, small(month)?, small(day)?);
    }
    Ok(release)
}

/// Appends a line for each request to `path`, and says how many it wrote.
fn append_requests(path: &std::path::Path, seen: &[SeenRequest]) -> usize {
    if seen.is_empty() {
        return 0;
    }
    let mut text = String::new();
    for request in seen {
        let what = match &request.kind {
            SeenKind::Caps => "caps".to_owned(),
            SeenKind::Search(function) => format!("search {}", function.as_str()),
            SeenKind::Download { guid } => format!("download {guid}"),
            SeenKind::Other => "other".to_owned(),
        };
        text.push_str(&format!("{what} {}?{}\n", request.path, request.query));
    }
    let wrote = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    match wrote {
        Ok(()) => seen.len(),
        Err(error) => {
            eprintln!("serve-indexer: {}: {error}", path.display());
            0
        }
    }
}

fn run() -> Result<Infallible, String> {
    let options = parse(std::env::args().skip(1))?;
    let nzb = match &options.nzb {
        Some(path) => {
            std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?
        }
        None => ArticleSource::Synthetic {
            seed: 1,
            files: vec![("demo.bin".to_owned(), 100_000)],
            part_size: 100_000,
        }
        .nzb("news.verify")
        .into_bytes(),
    };
    let mut releases = match &options.catalog {
        Some(path) => catalog(path)?,
        None => dated_episodes(
            &options.show,
            options.tvdb,
            options.releases,
            options.newest,
            options.step_seconds,
            &nzb,
        ),
    };
    for number in 0..options.movies {
        releases.push(Release::movie(
            &format!("{}", number + 1),
            1_000_000 + u32::try_from(number).unwrap_or(0),
            options
                .newest
                .saturating_sub(i64::try_from(number).unwrap_or(0) * options.step_seconds),
            Arc::<[u8]>::from(nzb.as_slice()),
        ));
    }
    for number in 0..options.albums {
        releases.push(Release::album(
            "Artist",
            &format!("Album{}", number + 1),
            options
                .newest
                .saturating_sub(i64::try_from(number).unwrap_or(0) * options.step_seconds),
            Arc::<[u8]>::from(nzb.as_slice()),
        ));
    }
    if options.description_bytes > 0 {
        for release in &mut releases {
            release.item.description =
                Some(description(&release.item.title, options.description_bytes));
        }
    }
    let mut config = IndexerConfig::new(options.api_key, releases);
    config.api_path = options.api_path;
    config.tls = options.tls;
    config.faults = options.faults;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let server = IndexerServer::start(config)
            .await
            .map_err(|e| format!("cannot start the server: {e}"))?;
        println!("listening {}", server.addr());
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut applied = None;
        let mut written = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            if let Some(path) = &options.faults_file {
                let text = std::fs::read_to_string(path).unwrap_or_default();
                if applied.as_ref() != Some(&text) {
                    match faults_from_text(&text) {
                        Ok(faults) => server.set_faults(faults),
                        Err(message) => {
                            eprintln!("serve-indexer: {}: {message}", path.display());
                        }
                    }
                    applied = Some(text);
                }
            }
            if let Some(path) = &options.requests_file {
                written += append_requests(path, &server.requests()[written..]);
            }
        }
    })
}

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve-indexer: {message}\n\n{USAGE}");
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
    fn every_fault_flag_sets_its_fault() {
        let options = parsed(&[
            "--api-delay-ms",
            "250",
            "--download-delay-ms",
            "500",
            "--rate-limit",
            "30",
            "--error",
            "503:900:Down for maintenance: back soon",
            "--takedown",
            "g-1:404",
            "--takedown",
            "g-2:410",
            "--takedown",
            "g-3:300",
            "--non-nzb",
            "g-4",
            "--malformed",
            "truncated",
            "--missing-sizes",
            "--api-limits",
            "1:2:3:4",
            "--page-cap",
            "10",
            "--total",
            "100",
            "--link-key",
            "fetch",
            "--link-origin",
            "http://127.0.0.1:9",
            "--redirect-download-to",
            "http://169.254.169.254/",
            "--hostile-strings",
            "--key-in-extras",
        ])
        .unwrap();
        let faults = options.faults;
        assert_eq!(faults.api_delay, Some(Duration::from_millis(250)));
        assert_eq!(faults.download_delay, Some(Duration::from_millis(500)));
        assert_eq!(faults.rate_limit, Some(30));
        assert_eq!(
            faults.error,
            Some(ErrorReply {
                status: 503,
                code: 900,
                description: "Down for maintenance: back soon".to_owned()
            })
        );
        assert_eq!(faults.takedowns["g-1"], Takedown::NotFound);
        assert_eq!(faults.takedowns["g-2"], Takedown::Gone);
        assert_eq!(faults.takedowns["g-3"], Takedown::ErrorDocument);
        assert!(faults.non_nzb.contains("g-4"));
        assert_eq!(faults.malformed, Some(Malformed::Truncated));
        assert!(faults.missing_sizes && faults.hostile_strings && faults.key_in_extras);
        assert_eq!(faults.api_limits.unwrap().grab_max, Some(4));
        assert_eq!((faults.page_cap, faults.total), (Some(10), Some(100)));
        assert_eq!(faults.link_key, LinkKey::FetchPath);
        assert_eq!(faults.link_origin.as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(
            faults.redirect_download_to.as_deref(),
            Some("http://169.254.169.254/")
        );
    }

    #[test]
    fn the_other_flags_set_what_is_listed() {
        let options = parsed(&[
            "--api-key",
            "k",
            "--api-path",
            "/api/v1/api",
            "--tls",
            "--show",
            "Other",
            "--tvdb",
            "5",
            "--releases",
            "3",
            "--newest",
            "10",
            "--step-seconds",
            "2",
            "--description-bytes",
            "3000",
            "--faults-file",
            "f",
            "--catalog",
            "c.json",
        ])
        .unwrap();
        assert_eq!(options.api_key, "k");
        assert_eq!(options.api_path, "/api/v1/api");
        assert!(options.tls);
        assert_eq!(
            (options.show.as_str(), options.tvdb, options.releases),
            ("Other", 5, 3)
        );
        assert_eq!((options.newest, options.step_seconds), (10, 2));
        assert_eq!(options.description_bytes, 3000);
        assert_eq!(options.faults_file, Some(PathBuf::from("f")));
        assert_eq!(options.catalog, Some(PathBuf::from("c.json")));
    }

    /// A folder of its own under the system's temporary folder, empty.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("serve-indexer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nzb")).unwrap();
        dir
    }

    #[test]
    fn a_catalog_lists_its_releases_each_with_the_nzb_it_names() {
        let dir = scratch("catalog");
        std::fs::write(dir.join("nzb/e1.nzb"), b"episode").unwrap();
        std::fs::write(dir.join("nzb/pack.nzb"), b"pack").unwrap();
        let movie = dir.join("movie.nzb");
        std::fs::write(&movie, b"movie").unwrap();
        let text = format!(
            r#"[
              {{"title": "Show.S01E02.1080p.WEB.h264-FUSE", "guid": "tvdb81189s1e2", "posted": 1700000000,
                "size": 1500000000, "tvdb": 81189, "season": 1, "episode": 2, "nzb": "nzb/e1.nzb"}},
              {{"title": "Show.S02.1080p.BluRay.x264-FUSE", "guid": "pack", "posted": 1690000000,
                "size": 9000000000, "season": 2, "nzb": "nzb/pack.nzb"}},
              {{"title": "Movie.2019.1080p.BluRay.x264-FUSE", "guid": "movie", "posted": 1600000000,
                "size": 4000000000, "categories": [2000, 2040], "grabs": 1234, "nzb": {movie:?}}}
            ]"#
        );
        std::fs::write(dir.join("catalog.json"), text).unwrap();
        let releases = catalog(&dir.join("catalog.json")).unwrap();

        let episode = Release::episode("Show", 81189, 1, 2, 1_700_000_000, b"episode".as_slice());
        assert_eq!(releases[0].item, episode.item);
        assert_eq!(&*releases[0].nzb, b"episode");

        let pack = &releases[1];
        assert_eq!(pack.item.title, "Show.S02.1080p.BluRay.x264-FUSE");
        assert_eq!(pack.item.categories, vec![5000, 5040]);
        assert_eq!(pack.item.ids.tvdb, None);
        assert_eq!(
            pack.item.attrs,
            vec![("season".to_owned(), "S02".to_owned())]
        );
        assert_eq!(
            (pack.item.size, &*pack.nzb),
            (Some(9_000_000_000), b"pack".as_slice())
        );

        let film = &releases[2];
        assert_eq!(film.item.categories, vec![2000, 2040]);
        assert_eq!(film.item.grabs, Some(1234), "the grabs the catalog gives");
        assert!(film.item.attrs.is_empty());
        assert_eq!(
            (film.item.posted, &*film.nzb),
            (Some(1_600_000_000), b"movie".as_slice())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_catalog_entry_that_does_not_fit_is_an_error_that_names_it() {
        let dir = scratch("refused");
        std::fs::write(dir.join("nzb/a.nzb"), b"a").unwrap();
        let good = r#""title": "T", "guid": "g", "posted": 1, "size": 2, "nzb": "nzb/a.nzb""#;
        for (entry, says) in [
            (
                r#"{"guid": "g", "posted": 1, "size": 2, "nzb": "nzb/a.nzb"}"#.to_owned(),
                "title needs a string",
            ),
            (
                r#"{"title": "T", "guid": "g", "posted": 1, "size": "big", "nzb": "nzb/a.nzb"}"#
                    .to_owned(),
                "size needs a number",
            ),
            (
                r#"{"title": "T", "guid": "g", "posted": 1, "size": 2, "nzb": "nzb/none.nzb"}"#
                    .to_owned(),
                "cannot read",
            ),
            (
                format!("{{{good}, \"categories\": 5000}}"),
                "categories needs an array",
            ),
            (
                format!("{{{good}, \"season\": 5000000000}}"),
                "season is too large",
            ),
        ] {
            std::fs::write(
                dir.join("catalog.json"),
                format!(
                    "[{good_entry}, {entry}]",
                    good_entry = format_args!("{{{good}}}")
                ),
            )
            .unwrap();
            let error = catalog(&dir.join("catalog.json")).err().unwrap();
            assert!(
                error.contains("release 1: ") && error.contains(says),
                "{error}"
            );
        }
        std::fs::write(dir.join("catalog.json"), "{}").unwrap();
        assert!(catalog(&dir.join("catalog.json")).is_err(), "not an array");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_description_has_the_bytes_asked_for_and_names_the_release() {
        let text = description("Show.S01E01.1080p.WEB.h264-FUSE", 3000);
        assert_eq!(text.len(), 3000);
        assert!(text.starts_with("Show.S01E01.1080p.WEB.h264-FUSE: video"));
    }

    #[test]
    fn a_flag_that_does_not_fit_is_an_error_that_names_it() {
        for args in [
            &["--nope"][..],
            &["--rate-limit"],
            &["--rate-limit", "soon"],
            &["--error", "200:500"],
            &["--takedown", "g"],
            &["--takedown", "g:500"],
            &["--malformed", "weird"],
            &["--link-key", "weird"],
            &["--api-limits", "1:2:3"],
        ] {
            assert!(parsed(args).is_err(), "{args:?}");
        }
        assert_eq!(parsed(&["--nope"]).err().unwrap(), "unknown option --nope");
    }

    #[test]
    fn a_faults_file_holds_one_flag_per_line_and_empty_means_none() {
        let faults = faults_from_text(
            "--rate-limit 7\n\n  --error 200:500:Request limit reached  \n--missing-sizes\n--takedown a:b:410\n",
        )
        .unwrap();
        assert_eq!(faults.rate_limit, Some(7));
        assert_eq!(faults.error.unwrap().description, "Request limit reached");
        assert!(faults.missing_sizes);
        assert_eq!(faults.takedowns["a:b"], Takedown::Gone);
        let none = faults_from_text("").unwrap();
        assert_eq!(none.rate_limit, None);
        assert!(none.takedowns.is_empty());
        assert!(faults_from_text("--api-key x").is_err(), "not a fault");
        assert!(faults_from_text("--rate-limit").is_err(), "no value");
    }
}
