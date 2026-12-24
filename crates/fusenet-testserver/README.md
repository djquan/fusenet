# fusenet-testserver

A real NNTP server, a fake Newznab indexer and a fake TVmaze for tests and benchmarks, each with fault injection. It listens on a TCP socket on `127.0.0.1`, with implicit TLS if asked, and speaks enough of RFC 3977 to serve `BODY`, `STAT`, `GROUP`, `DATE` and `AUTHINFO`. It builds each article from an `ArticleSource` with the encoder of [`fusenet-yenc`](../fusenet-yenc/README.md). It knows nothing about the client under test.

The crate is `publish = false`. The project's tests use it instead of mocks: a client test talks to this server over a real socket, and a failure case sets one of its `Faults`.

## Entry points

| Item | Role |
| --- | --- |
| `TestServer::start(ServerConfig)` | Binds a free port and serves until `shutdown()`. `addr()` gives the address. Several servers can run at once |
| `ServerConfig` | The articles, an optional login, TLS, a session limit, faults, and whether to cache encoded articles |
| `ArticleSource` | `Files` (real bytes, split into parts) or `Synthetic` (seeded pseudo-random files of any size, which need no storage). `nzb()` writes the matching NZB, and `expected_sha256()` gives each file's hash |
| `Faults` | Missing, corrupt, truncated or stalled articles, bad CRCs, wrong headers, slow or chunked output, latency, held replies, refused logins, connection limits, dropped connections, and more. `TestServer::set_faults` changes them while the server runs |
| `Stats` | What the server saw: connections, logins, how many times each article was asked for, and the bytes of the bodies it sent |
| `DeadAddress` | An address where nothing answers, for unreachable-server tests |
| `DiskFiller::fill(shared, dir)` | Takes the lock that keeps every other filler off the filesystem of `shared` (a directory on it, such as `/dev/shm`), then writes `filler.bin` in `dir` with the smaller of `MOST_FILLED` (768 MiB) and a quarter of the free space. `claim()` is what a job must list to be too big while the filler exists and to fit once `release()` removes it: the free space with the filler plus half of the filler. Dropping it removes the file and gives the lock back. For a test that needs a disk that cannot hold a job, with no mock: the check that holds the job is the real free-space check |
| `test_ca_der()` | The CA certificate that signs the server's TLS certificate, from `fixtures/nntp/tls/` |

Message-ids are `<file>.<part>@fusenet.test`, with a 0-based file index and a 1-based part number (`ArticleSource::message_id`).

## Example

```rust
use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let articles = ArticleSource::Files {
        files: vec![("hello.bin".to_owned(), vec![7; 250_000])],
        part_size: 100_000,
    };
    let mut config = ServerConfig::new(articles.clone());
    config.faults = Faults {
        missing: [articles.message_id(0, 2)].into(),
        ..Faults::default()
    };
    let server = TestServer::start(config).await?;

    let nzb = articles.nzb("fusenet.test");
    assert_eq!(nzb.matches("<segment ").count(), 3);
    println!("serving {} articles at {}", 3, server.addr());

    server.shutdown().await;
    Ok(())
}
```

This example and the one below run as doctests (`cargo test -p fusenet-testserver --doc`). For whole downloads against the server, read `crates/fusenet/tests/support/` and `crates/fusenet-cli/tests/support/`.

## The fake indexer

`IndexerServer` is a Newznab indexer on `127.0.0.1`: a real HTTP server (axum) that answers `t=caps`, `t=search`, `t=tvsearch` and `t=movie`, and returns an NZB for a release's link. Its pages are written with [`fusenet-newznab`](../fusenet-newznab/README.md), so a client reads them as it would an indexer's. It is the other half of a grab that really downloads: give a `Release` the NZB of an `ArticleSource` that a `TestServer` serves, and the NZB the link returns points at articles that exist.

| Item | Role |
| --- | --- |
| `IndexerServer::start(IndexerConfig)` | Binds a free port and serves until `shutdown()`. `addr()`, `url()` and `api_url()` say where |
| `IndexerConfig::new(key, releases)` | The key, `api_path` (default `/api`), the `caps` (default `full_caps()`: `q`, `season`, `ep` and every TV id for `tvsearch`, `imdbid` and `tmdbid` for `movie`, the standard categories, pages of 100) and the first faults |
| `IndexerConfig { tls: true, .. }` | HTTPS with the certificate of `fixtures/nntp/tls` (for `127.0.0.1` and `localhost`), so a client that trusts `test_ca_der()` can speak to it, and links that start with `https://`. `serve-indexer --tls` does the same for a person or a script |
| `Release` | An `Item` as the indexer lists it, plus the NZB bytes a download returns. `Release::new`, `Release::episode`, `Release::movie`, `Release::album`, and `dated_episodes` for a run of them with dates `step_seconds` apart, so three indexers can have interleaved, dense and short date ranges |
| `IndexerFaults` | `set_faults` swaps the whole set while the server runs; the next request sees it. See below |
| `set_releases`, `requests()` | Replace the catalog; every request seen, with its method, path, query and a `SeenKind` (caps, a search function, the download of a guid, other) |

A search answers newest first and honours `q` (every word, any case), `cat` (a parent finds its children), the ids and `season` and `ep` that the caps list for the function, `offset` and `limit` (at most the caps' `max`, 100 when `limit` is left out), and writes `<newznab:response offset total>`. An item carries only the `category` and `size` attributes, the two the Newznab spec says are always there, unless the request asks for `extended=1`, as NZBgeek and DrunkenSlug do: then it carries the rest of the `Release`'s item too (`grabs`, `files`, `poster`, `group`, `password`, `usenetdate`, the ids and the other attributes). Caps need no key. Every other route answers error 100 without it, a function the caps do not offer is 203, a missing, unknown or unreadable parameter is 200, 202 or 201, all with HTTP 200 as indexers send them. A link is `/api?t=get&id=GUID&apikey=KEY` unless a fault moves the key. A page that is short because the releases ran out needs no fault: give it a catalog whose size is not a multiple of the page size.

| Fault | What the indexer does |
| --- | --- |
| `api_delay`, `download_delay` | Answers caps and searches, or downloads, that long after the request. A request that is waiting is released when the server shuts down |
| `rate_limit` | Every request: `429`, `Retry-After`, and `<error code="500" description="Request limit reached"/>` |
| `error` | Every request: this status and error document, for example `200` with code 100, 300 or 500 |
| `takedowns` | The download of a guid answers `404`, `410`, or `200` with error 300. The release is still listed |
| `non_nzb` | The download of a guid answers `200` with an HTML page |
| `malformed` | `Items`: items 1, 3, 5 and 7 of every page have no title, no link, an unreadable size and date, and a mismatched tag. `Truncated`: 60 percent of the document. `Html`: a Cloudflare block page with `200`. `Blocked`: the same page with `403` |
| `missing_sizes` | No size anywhere, and `length="0"` |
| `api_limits` | `<newznab:apilimits>` with these numbers on every page |
| `page_cap` | At most this many items a page whatever `limit` says: a short page while older releases remain |
| `total` | `<newznab:response total>` says this whatever was found, as DOGnzb does |
| `link_key` | The key in `r=` after `&` in the path (`/getnzb/GUID.nzb&i=1&r=KEY`), or in the path (`/fetch/KEY/GUID.nzb`), and every such link works |
| `link_origin` | Links and comment URLs start with this, for example a local listener |
| `redirect_download_to` | A download that passes the key check answers `302` to this URL, for example `http://169.254.169.254/` |
| `hostile_strings` | Markup and a `javascript:` URL in titles, descriptions and comments |
| `key_in_extras` | The key in `comments` and in a `coverurl` attribute as well as the link |

```rust
use fusenet_testserver::{IndexerConfig, IndexerFaults, IndexerServer, dated_episodes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn get(server: &IndexerServer, target: &str) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(server.addr()).await?;
    let request = format!("GET {target} HTTP/1.1\r\nHost: indexer\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let releases = dated_episodes("Show", 81189, 3, 1_700_000_000, 3600, b"<nzb/>");
    let server = IndexerServer::start(IndexerConfig::new("KEY", releases)).await?;

    let page = get(&server, "/api?t=tvsearch&cat=5000&apikey=KEY").await?;
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("Show.S01E01.1080p.WEB.h264-FUSE"));

    server.set_faults(IndexerFaults { rate_limit: Some(60), ..IndexerFaults::default() });
    let refused = get(&server, "/api?t=tvsearch&cat=5000&apikey=KEY").await?;
    assert!(refused.starts_with("HTTP/1.1 429") && refused.contains("retry-after: 60"));

    server.shutdown().await;
    Ok(())
}
```

## The fake TVmaze

`TvmazeServer` is TVmaze on `127.0.0.1`: a real HTTP server (axum) that answers in TVmaze's own JSON and field names, so the client under test reads what `api.tvmaze.com` would send. A test sets `[series] metadata_url` to `url()`.

| Item | Role |
| --- | --- |
| `TvmazeServer::start(TvmazeConfig)` | Binds a free port and serves until `shutdown()`. `addr()` and `url()` say where |
| `TvmazeConfig::new(shows)` | The shows TVmaze knows, and the first `faults` |
| `FakeShow::new(id, name, premiered)` | A running show. `premiered` is `Some("2013-09-24")` or `None`. Chain `tvdb(id)`, `status(..)`, `ended(date)`, `network(..)`, `web_channel(..)`, `country(Some("GB"))` (the channels' country, `US` unless set, `None` for none) and `updated(seconds)` |
| `.episode(season, number, title, airstamp)`, `.special(season, title, airstamp)` | An episode, or a special with no number and the type `significant_special`, which only `/shows/{id}/episodes?specials=1` lists. `airstamp` is seconds since 1970 or `None`: the episode's `airdate`, `airtime` and `airstamp` are written from it in UTC, and are `""`, `""` and `null` without one. `.untimed()` empties the `airtime` of the episode added last |
| `set_shows`, `set_faults`, `requests()` | Replace the shows or the faults while it runs. `requests()` is every path and query seen, in order, whatever it was answered with |

| Route | Answer |
| --- | --- |
| `GET /search/shows?q=` | `[{"score", "show"}]` for the shows whose name holds every word of `q`, in any case, best score first (the exact name scores 1). `[]` for nothing or an empty `q`; `400` with no `q` |
| `GET /shows/{id}` | The show. With `?embed=episodes` it has `_embedded.episodes` too, with no special, as on TVmaze. `404` for an id it does not know |
| `GET /shows/{id}/episodes` | The show's episodes, a bare list; with `?specials=1` the specials too, in the order they were given. Each has the fields of the real answer in `fixtures/tv/show-sherlock-specials/`, and one id in every list. `404` for an id it does not know |
| `GET /lookup/shows?thetvdb=ID` | `301` to `/shows/{id}` on this server, as TVmaze does; `404` for an id no show has |

| Fault | What TVmaze does |
| --- | --- |
| `too_many` | The next N requests are `429`, then none |
| `error` | Every request is `500`, once `too_many` is spent |
| `hold` | A request is recorded and then waits until `set_faults` gives a set without `hold`, or the server shuts down |
| `lose` | The next N requests are carried out and the connection breaks in the middle of the answer |

```rust
use fusenet_testserver::{FakeShow, TvmazeConfig, HttpFaults, TvmazeServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn get(server: &TvmazeServer, target: &str) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(server.addr()).await?;
    let request = format!("GET {target} HTTP/1.1\r\nHost: tvmaze\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let alpha = FakeShow::new(1001, "Alpha", Some("2013-09-24"))
        .tvdb(81189)
        .episode(1, 1, "Pilot", Some(1_380_067_200));
    let server = TvmazeServer::start(TvmazeConfig::new(vec![alpha])).await?;

    let episodes = get(&server, "/shows/1001/episodes?specials=1").await?;
    assert!(episodes.starts_with("HTTP/1.1 200") && episodes.contains("2013-09-25T00:00:00+00:00"));

    server.set_faults(HttpFaults { too_many: 1, ..HttpFaults::default() });
    assert!(get(&server, "/shows/1001").await?.starts_with("HTTP/1.1 429"));
    assert!(get(&server, "/shows/1001").await?.starts_with("HTTP/1.1 200"));
    assert_eq!(server.requests().len(), 3);

    server.shutdown().await;
    Ok(())
}
```

## The fake TMDB

`TmdbServer` answers version 3 of TMDB's API for one `api_key`: `GET /3/search/movie?query=` (`year`, `primary_release_year`, `page`, 20 hits a page, the most popular first), `GET /3/movie/{id}`, `GET /3/movie/{id}/release_dates`, `GET /3/tv/{id}`, `GET /3/find/{id}?external_source=tvdb_id` (a show by its TheTVDB id) and `GET /3/authentication`. A movie and a show take `append_to_response` with the parts that Seerr asks for; `release_dates` and `external_ids` say something, and `credits`, `videos` and the rest are empty. `FakeMovie::new(id, title, release_date)` is a movie; chain `original_title`, `imdb`, `status`, `runtime`, `popularity` and `release(country, ReleaseKind, day)`. `TmdbConfig::shows` adds shows: `TmdbShow::new(id, name, first_air_date)` with `tvdb`, `status` and `season(number, first_day, episodes)`. A wrong key is `401` with status code 7, an unknown movie `404` with 34, too many requests `429` with 25, as TMDB has them. A test sets `[movies] metadata_url` to `url()`.

## The fake Pushover

`PushoverServer` takes `POST /1/messages.json` and `POST /1/users/validate.json` for one application token and one user key, and keeps what it took for `messages()`. It refuses with `400`, the field that is wrong as `"invalid"` and Pushover's words, checks the lengths Pushover's API states, and answers `429` once `remaining` messages are spent. With `quotes_keys` it refuses every message in words that hold the keys it was sent with. A test sets `[pushover] url` to `url()`.

## The faults of the web services

TVmaze, TMDB and Pushover share `HttpFaults`: `too_many`, `error`, `hold`, and `lose`, which carries the next N requests out and breaks the connection in the middle of the answer, so the client cannot know what came of them.

## Standalone server

`examples/serve.rs` runs a `TestServer` on its own, so a person, an agent or the benchmark harness can point a real downloader at it. It serves files from `--dir`, or `--synthetic NAME:BYTES` files, writes the NZB, prints `listening <addr>`, and serves until it is killed:

```sh
cargo run -p fusenet-testserver --example serve -- --synthetic demo.bin:5000000 --nzb /tmp/demo.nzb
```

`--stats-file FILE` rewrites FILE with the counters every 100 ms, `open_connections` (the sessions open when it was written) among them, which a script can use to know that a client that ended has been counted in full. Run it with no arguments to list its options. The [`verify`](../../.claude/skills/verify/SKILL.md) skill and `bench/run.py` both drive it.

## Standalone indexer

`examples/serve-indexer.rs` runs an `IndexerServer` on its own so a person, an agent or a journey can point Sonarr, Prowlarr or `curl` at it. It lists episodes of one show, each of which downloads the same NZB (`--nzb FILE`, or one that no news server serves), prints `listening <addr>`, and serves until it is killed. `--catalog FILE` lists the releases of a JSON file instead, each with the NZB file it names, as `scripts/demo/` does. Every fault is a flag, and `--faults-file FILE` is read again whenever it changes, one `flag value` per line, so a script can switch faults while it runs. `--requests-file FILE` gets a line for each request as it comes (`caps`, `search FUNCTION`, `download GUID` or `other`, then the path and query), within 100 ms, so a script can count what the indexer was asked. Each 100 ms tick applies the faults file before it writes the requests, so a request that shows in the file was seen after the faults written before it were applied: a script that sends one more request and waits for it in the file knows both the counts and the faults are current (`indexer_synced` in the `verify` skill's `common.sh`):

```sh
cargo run -p fusenet-testserver --example serve-indexer -- --releases 50 --faults-file /tmp/faults &
echo '--rate-limit 30' > /tmp/faults    # now every request is a 429
: > /tmp/faults                          # and now none is
```

Run it with an unknown flag to list the options.

## Standalone TVmaze

`examples/serve-tmdb.rs` (`--catalog FILE --api-key KEY`, and `--shows FILE` and `--requests-file FILE`) runs a `TmdbServer`, and `examples/serve-pushover.rs` (`--app-token T --user-key U --messages-file FILE`, a line of JSON for each message it takes) a `PushoverServer`.

`examples/serve-tvmaze.rs` runs a `TvmazeServer` on its own so a journey can point `[series] metadata_url` of `fusenet serve` at it. It knows one show (`--show`, `--id`, `--tvdb` with 0 for none, `--premiered`) with `--aired` episodes of season 1 from the premiere on and `--upcoming` more that air from 30 days from now, or the shows of a JSON file (`--catalog FILE`, with their episodes, specials and air times), prints `listening <addr>`, and serves until it is killed. `--requests-file FILE` gets the path and query of each request, within 100 ms. Run it with an unknown flag to list the options.

```sh
cargo run -p fusenet-testserver --example serve-tvmaze -- --aired 3 --upcoming 2 &
```

The flag parsing and the date of the premiere have unit tests in the example.

## Tests

`tests/protocol.rs` speaks NNTP to the server by hand over a plain socket and holds it to RFC 3977, RFC 4643 and its faults. It uses no client crate.

`tests/disk.rs` runs `DiskFiller` on a real filesystem: what it holds, that its claim is too big with it and fits without it, that dropping it removes its file, and that a second filler waits for the first.

`tests/tmdb.rs` and `tests/pushover.rs` hold the answers, the refusals and the faults of those two. `tests/tvmaze.rs` speaks HTTP to the fake TVmaze by hand. It holds every route and field name, the dates written from an airstamp (a leap day, the epoch), the search's words and order, the redirect of a lookup, the shows changing while the server runs, each fault, and a shutdown that does not wait for a held request.

`tests/indexer.rs` speaks HTTP to the fake indexer by hand and reads its answers with `fusenet-newznab`. It covers caps, search by text, category, ids, season and episode, paging, every link style, every fault, the faults changing while the server runs, a shutdown that does not wait for a delayed answer, and a grab that downloads the NZB and then the articles it names from a `TestServer`. The flag parsing of `serve-indexer` has unit tests in the example.
