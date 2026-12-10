//! The fake Newznab indexer, spoken to over a real socket with a hand-written HTTP client, and
//! read back with `fusenet-newznab`. Every fault has a test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use fusenet_newznab::{
    ApiError, ApiLimits, Caps, Feed, Function, Item, ProblemKind, ReadError, SearchParam,
    read_caps, read_feed,
};
use fusenet_testserver::{
    ArticleSource, ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, LinkKey, Malformed,
    Release, SeenKind, ServerConfig, Takedown, TestServer, dated_episodes, full_caps,
};
use fusenet_yenc::{Decoder, Status};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const KEY: &str = "indexerkey";
const NEWEST: i64 = 1_700_000_000;
const WAIT: Duration = Duration::from_secs(20);

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    fn feed(&self) -> Feed {
        read_feed(&self.body).unwrap_or_else(|error| panic!("{error:?}\n{}", self.text()))
    }

    fn error(&self) -> ApiError {
        match read_feed(&self.body) {
            Err(ReadError::Api(error)) => error,
            other => panic!("not an error document: {other:?}\n{}", self.text()),
        }
    }
}

async fn send(addr: SocketAddr, method: &str, target: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request =
        format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(WAIT, stream.read_to_end(&mut raw))
        .await
        .expect("no answer")
        .unwrap();
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no header end in {:?}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|line| {
            let (name, value) = line.split_once(':').unwrap();
            (name.trim().to_owned(), value.trim().to_owned())
        })
        .collect();
    Reply {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

async fn get(server: &IndexerServer, target: &str) -> Reply {
    send(server.addr(), "GET", target).await
}

async fn api(server: &IndexerServer, query: &str) -> Reply {
    get(server, &format!("/api?{query}&apikey={KEY}")).await
}

fn titles(feed: &Feed) -> Vec<&str> {
    feed.items.iter().map(|item| item.title.as_str()).collect()
}

/// The path and query of a link into the indexer, as a client that follows it would send.
fn target(server: &IndexerServer, link: &str) -> String {
    link.strip_prefix(&server.url())
        .unwrap_or_else(|| panic!("{link} is not under {}", server.url()))
        .to_owned()
}

fn nzb() -> Vec<u8> {
    ArticleSource::Files {
        files: vec![("one.bin".to_owned(), vec![7; 2500])],
        part_size: 1000,
    }
    .nzb("news.test")
    .into_bytes()
}

/// Six releases: a movie, then three Alpha and two Beta episodes interleaved, newest first.
fn small_catalog() -> Vec<Release> {
    let nzb = nzb();
    let mut releases = Vec::new();
    for episode in 1..=3 {
        releases.push(Release::episode(
            "Alpha",
            1001,
            1,
            episode,
            NEWEST - 3600 * i64::from(2 * episode - 1),
            nzb.clone(),
        ));
    }
    for episode in 1..=2 {
        releases.push(Release::episode(
            "Beta",
            2002,
            2,
            episode,
            NEWEST - 1800 - 3600 * i64::from(2 * episode - 1),
            nzb.clone(),
        ));
    }
    let mut movie = Release::new(
        "Gamma.2020.1080p.BluRay.x264-FUSE",
        "m-1",
        NEWEST - 100,
        4_000_000_000,
        nzb,
    );
    movie.item.categories = vec![2000, 2040];
    movie.item.ids.imdb = Some(903_747);
    movie.item.ids.tmdb = Some(603);
    releases.push(movie);
    releases
}

const ALPHA1: &str = "Alpha.S01E01.1080p.WEB.h264-FUSE";
const ALPHA2: &str = "Alpha.S01E02.1080p.WEB.h264-FUSE";
const ALPHA3: &str = "Alpha.S01E03.1080p.WEB.h264-FUSE";
const BETA1: &str = "Beta.S02E01.1080p.WEB.h264-FUSE";
const BETA2: &str = "Beta.S02E02.1080p.WEB.h264-FUSE";
const GAMMA: &str = "Gamma.2020.1080p.BluRay.x264-FUSE";

async fn start(releases: Vec<Release>) -> IndexerServer {
    IndexerServer::start(IndexerConfig::new(KEY, releases))
        .await
        .unwrap()
}

async fn start_small() -> IndexerServer {
    start(small_catalog()).await
}

fn faults(change: impl FnOnce(&mut IndexerFaults)) -> IndexerFaults {
    let mut faults = IndexerFaults::default();
    change(&mut faults);
    faults
}

#[tokio::test]
async fn caps_are_served_without_a_key_and_read_back_equal() {
    let server = start_small().await;
    let reply = get(&server, "/api?t=caps").await;
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .header("content-type")
            .unwrap()
            .starts_with("text/xml")
    );
    let caps = read_caps(&reply.body).unwrap();
    assert_eq!(caps, full_caps());
    assert!(caps.supports(Function::TvSearch, &SearchParam::TvdbId));
    assert!(caps.supports(Function::Movie, &SearchParam::ImdbId));
    assert!(!caps.searching.book.available);
    server.shutdown().await;
}

#[tokio::test]
async fn with_tls_the_indexer_answers_over_https_and_its_links_say_so() {
    use std::sync::Arc;

    use fusenet_testserver::test_ca_der;
    use rustls::pki_types::{CertificateDer, ServerName};
    use tokio_rustls::TlsConnector;

    let server = IndexerServer::start(IndexerConfig {
        tls: true,
        ..IndexerConfig::new(KEY, small_catalog())
    })
    .await
    .unwrap();
    assert!(server.url().starts_with("https://127.0.0.1:"));
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(test_ca_der().unwrap()))
        .unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect(server.addr()).await.unwrap();
    let mut stream = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let request = format!(
        "GET /api?t=tvsearch&cat=5000&apikey={KEY} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(WAIT, stream.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("https://127.0.0.1:"), "{text}");
    assert!(!text.contains("http://127.0.0.1:"), "{text}");
    server.shutdown().await;
}

#[tokio::test]
async fn caps_can_be_replaced_so_an_indexer_can_lack_ids_or_a_function() {
    let mut caps = Caps::default();
    caps.searching.search.available = true;
    caps.searching.search.params = vec![SearchParam::Q];
    let config = IndexerConfig {
        caps: caps.clone(),
        ..IndexerConfig::new(KEY, small_catalog())
    };
    let server = IndexerServer::start(config).await.unwrap();
    assert_eq!(
        read_caps(&get(&server, "/api?t=caps").await.body).unwrap(),
        caps
    );
    let reply = api(&server, "t=tvsearch&cat=5000").await;
    assert_eq!(
        (reply.status, reply.error()),
        (200, ApiError::function_not_available("tvsearch"))
    );
    let reply = api(&server, "t=search&q=alpha").await;
    assert_eq!(reply.feed().items.len(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn a_search_needs_the_key_and_answers_100_without_it() {
    let server = start_small().await;
    for target in [
        "/api?t=search".to_owned(),
        "/api?t=search&apikey=".to_owned(),
        "/api?t=search&apikey=wrong".to_owned(),
        format!("/api?t=search&apikey={KEY}x"),
    ] {
        let reply = get(&server, &target).await;
        assert_eq!(reply.status, 200, "{target}");
        assert_eq!(reply.error(), ApiError::incorrect_credentials(), "{target}");
    }
    assert_eq!(api(&server, "t=search").await.feed().items.len(), 6);
    server.shutdown().await;
}

#[tokio::test]
async fn bad_requests_get_the_errors_an_indexer_gives() {
    let server = start_small().await;
    let reply = get(&server, &format!("/api?apikey={KEY}")).await;
    assert_eq!(
        (reply.status, reply.error()),
        (200, ApiError::missing_parameter("t"))
    );
    let reply = api(&server, "t=details").await;
    assert_eq!(reply.error(), ApiError::no_such_function("details"));
    let reply = api(&server, "t=movie&imdbid=abc").await;
    assert_eq!(reply.error(), ApiError::incorrect_parameter("imdbid"));
    let reply = api(&server, "t=music&q=x").await;
    assert_eq!(reply.error(), ApiError::function_not_available("music"));
    server.shutdown().await;
}

#[tokio::test]
async fn an_rss_request_lists_the_category_newest_first() {
    let server = start_small().await;
    let reply = api(
        &server,
        "t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100",
    )
    .await;
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .header("content-type")
            .unwrap()
            .starts_with("application/rss+xml")
    );
    let feed = reply.feed();
    assert_eq!(titles(&feed), [ALPHA1, BETA1, ALPHA2, BETA2, ALPHA3]);
    assert_eq!(feed.response.map(|r| (r.offset, r.total)), Some((0, 5)));
    assert!(feed.problems.is_empty());
    let all = api(&server, "t=search").await.feed();
    assert_eq!(titles(&all), [GAMMA, ALPHA1, BETA1, ALPHA2, BETA2, ALPHA3]);
    server.shutdown().await;
}

#[tokio::test]
async fn a_parent_category_finds_its_children_and_not_the_other_way() {
    let server = start_small().await;
    let movie = api(&server, "t=search&cat=2000").await.feed();
    assert_eq!(titles(&movie), [GAMMA]);
    let child = api(&server, "t=search&cat=2040").await.feed();
    assert_eq!(titles(&child), [GAMMA]);
    let sibling = api(&server, "t=search&cat=2030").await.feed();
    assert!(sibling.items.is_empty());
    let both = api(&server, "t=search&cat=2000,5000").await.feed();
    assert_eq!(both.items.len(), 6);
    server.shutdown().await;
}

#[tokio::test]
async fn text_ids_season_and_episode_narrow_a_search() {
    let server = start_small().await;
    assert_eq!(
        titles(&api(&server, "t=search&q=alpha+s01").await.feed()),
        [ALPHA1, ALPHA2, ALPHA3]
    );
    assert!(
        api(&server, "t=search&q=alpha+beta")
            .await
            .feed()
            .items
            .is_empty()
    );
    let by_id = api(&server, "t=tvsearch&tvdbid=2002").await.feed();
    assert_eq!(titles(&by_id), [BETA1, BETA2]);
    let by_episode = api(&server, "t=tvsearch&tvdbid=1001&season=1&ep=2")
        .await
        .feed();
    assert_eq!(titles(&by_episode), [ALPHA2]);
    let by_season = api(&server, "t=tvsearch&tvdbid=1001&season=1").await.feed();
    assert_eq!(by_season.items.len(), 3);
    let wrong_season = api(&server, "t=tvsearch&tvdbid=1001&season=2").await.feed();
    assert!(wrong_season.items.is_empty());
    let unknown_id = api(&server, "t=tvsearch&tvdbid=999").await.feed();
    assert!(unknown_id.items.is_empty());
    let movie = api(&server, "t=movie&imdbid=0903747").await.feed();
    assert_eq!(titles(&movie), [GAMMA]);
    let movie = api(&server, "t=movie&tmdbid=603&cat=2000").await.feed();
    assert_eq!(titles(&movie), [GAMMA]);
    assert!(
        api(&server, "t=movie&imdbid=0000001")
            .await
            .feed()
            .items
            .is_empty()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn an_id_the_caps_do_not_list_is_ignored_the_way_a_sloppy_indexer_ignores_it() {
    let mut caps = full_caps();
    caps.searching.tv.params = vec![SearchParam::Q, SearchParam::Season, SearchParam::Ep];
    let config = IndexerConfig {
        caps,
        ..IndexerConfig::new(KEY, small_catalog())
    };
    let server = IndexerServer::start(config).await.unwrap();
    let feed = api(&server, "t=tvsearch&tvdbid=999&cat=5000").await.feed();
    assert_eq!(
        feed.items.len(),
        5,
        "the id is not in the caps, so it does not filter"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn pages_are_cut_by_offset_and_limit_and_the_last_one_is_short() {
    let releases = dated_episodes("Dense", 7, 250, NEWEST, 60, &nzb());
    let server = start(releases).await;
    let mut seen = Vec::new();
    let mut sizes = Vec::new();
    for offset in [0, 100, 200, 300] {
        let feed = api(
            &server,
            &format!("t=tvsearch&cat=5000&offset={offset}&limit=100"),
        )
        .await
        .feed();
        sizes.push(feed.items.len());
        assert_eq!(
            feed.response.map(|r| (r.offset, r.total)),
            Some((offset, 250))
        );
        seen.extend(feed.items);
    }
    assert_eq!(sizes, [100, 100, 50, 0]);
    let dates: Vec<i64> = seen.iter().map(|item| item.posted.unwrap()).collect();
    assert!(
        dates.windows(2).all(|pair| pair[0] > pair[1]),
        "newest first, no repeats"
    );
    assert_eq!(dates[0], NEWEST);
    assert_eq!(dates[249], NEWEST - 249 * 60);
    let mut guids: Vec<&str> = seen.iter().map(|item| item.guid.as_str()).collect();
    guids.sort_unstable();
    guids.dedup();
    assert_eq!(guids.len(), 250);
    server.shutdown().await;
}

#[tokio::test]
async fn a_page_is_the_caps_default_without_a_limit_and_never_over_the_caps_maximum() {
    let mut caps = full_caps();
    caps.limits.default = 20;
    caps.limits.max = 50;
    let config = IndexerConfig {
        caps,
        ..IndexerConfig::new(KEY, dated_episodes("Dense", 7, 120, NEWEST, 60, &nzb()))
    };
    let server = IndexerServer::start(config).await.unwrap();
    assert_eq!(api(&server, "t=search").await.feed().items.len(), 20);
    assert_eq!(
        api(&server, "t=search&limit=1000").await.feed().items.len(),
        50
    );
    assert_eq!(api(&server, "t=search&limit=7").await.feed().items.len(), 7);
    assert_eq!(api(&server, "t=search&limit=0").await.feed().items.len(), 0);
    assert_eq!(
        api(&server, "t=search&offset=110").await.feed().items.len(),
        10
    );
    server.shutdown().await;
}

#[tokio::test]
async fn three_indexers_with_interleaved_dense_and_short_date_ranges() {
    let nzb = nzb();
    let a = start(dated_episodes("A", 1, 300, NEWEST, 600, &nzb)).await;
    let b = start(dated_episodes("B", 2, 3000, NEWEST - 300, 60, &nzb)).await;
    let c = start(dated_episodes("C", 3, 40, NEWEST - 100, 3600, &nzb)).await;
    let oldest = |feed: &Feed| feed.items.last().unwrap().posted.unwrap();
    let a_page = api(&a, "t=tvsearch&cat=5000&limit=100").await.feed();
    let b_page = api(&b, "t=tvsearch&cat=5000&limit=100").await.feed();
    let c_page = api(&c, "t=tvsearch&cat=5000&limit=100").await.feed();
    assert_eq!(
        (a_page.items.len(), b_page.items.len(), c_page.items.len()),
        (100, 100, 40)
    );
    assert!(
        oldest(&b_page) > oldest(&a_page),
        "the dense one is exhausted at a later date"
    );
    assert_eq!(c_page.response.unwrap().total, 40);
    for server in [a, b, c] {
        server.shutdown().await;
    }
}

#[tokio::test]
async fn every_request_is_recorded_with_what_it_asked_for() {
    let server = start_small().await;
    get(&server, "/api?t=caps").await;
    api(&server, "t=tvsearch&cat=5000").await;
    api(&server, "t=search&q=x").await;
    get(&server, "/api?t=get&id=tvdb1001s1e1&apikey=indexerkey").await;
    get(&server, "/elsewhere").await;
    let seen = server.requests();
    let kinds: Vec<&SeenKind> = seen.iter().map(|request| &request.kind).collect();
    assert_eq!(
        kinds,
        [
            &SeenKind::Caps,
            &SeenKind::Search(Function::TvSearch),
            &SeenKind::Search(Function::Search),
            &SeenKind::Download {
                guid: "tvdb1001s1e1".to_owned()
            },
            &SeenKind::Other,
        ]
    );
    assert_eq!(seen[1].param("cat").as_deref(), Some("5000"));
    assert_eq!(seen[1].method, "GET");
    assert_eq!(seen[1].path, "/api");
    assert_eq!(seen[2].param("q").as_deref(), Some("x"));
    assert_eq!(seen[4].path, "/elsewhere");
    server.shutdown().await;
}

#[tokio::test]
async fn an_items_link_downloads_an_nzb_that_points_at_posts_the_nntp_server_serves() {
    let articles = ArticleSource::Files {
        files: vec![(
            "payload.bin".to_owned(),
            (0..=255u8).cycle().take(2500).collect(),
        )],
        part_size: 1000,
    };
    let nntp = TestServer::start(ServerConfig::new(articles.clone()))
        .await
        .unwrap();
    let release = Release::new(
        "Payload.S01E01.720p.WEB.h264-FUSE",
        "payload-1",
        NEWEST,
        2500,
        articles.nzb("news.test").into_bytes(),
    );
    let server = start(vec![release]).await;

    let feed = api(&server, "t=search&q=payload").await.feed();
    let item = &feed.items[0];
    let reply = get(&server, &target(&server, &item.download_url)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("application/x-nzb"));
    assert!(
        reply
            .header("content-disposition")
            .unwrap()
            .contains("Payload.S01E01.720p.WEB.h264-FUSE.nzb")
    );
    let parsed = fusenet_nzb::parse(&reply.body).unwrap();
    assert_eq!(parsed.files.len(), 1);
    assert_eq!(parsed.files[0].segments.len(), 3);

    let stream = TcpStream::connect(nntp.addr()).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("200"), "{line}");
    let mut downloaded = Vec::new();
    for segment in &parsed.files[0].segments {
        writer
            .write_all(format!("BODY <{}>\r\n", segment.message_id.as_str()).as_bytes())
            .await
            .unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("222"), "{line}");
        let mut body = Vec::new();
        loop {
            reader.read_until(b'\n', &mut body).await.unwrap();
            if body.ends_with(b"\r\n.\r\n") {
                break;
            }
        }
        let mut out = vec![0; 1000];
        let feed = Decoder::new().feed(&body, &mut out).unwrap();
        let Status::Done(part) = feed.status else {
            panic!("article not complete");
        };
        downloaded.extend_from_slice(&out[..part.len]);
    }
    assert_eq!(
        downloaded,
        articles.read(0, 0..2500).unwrap(),
        "a grab really downloads"
    );
    nntp.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn the_key_in_a_link_is_where_the_fault_puts_it_and_the_link_works_there() {
    let server = start_small().await;
    let link_of = |feed: &Feed| feed.items[0].download_url.clone();

    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let link = link_of(&feed);
    assert_eq!(
        link,
        format!("{}/api?t=get&id=tvdb1001s1e1&apikey={KEY}", server.url())
    );
    assert_eq!(get(&server, &target(&server, &link)).await.status, 200);

    server.set_faults(faults(|f| f.link_key = LinkKey::RParam));
    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let link = link_of(&feed);
    assert_eq!(
        link,
        format!("{}/getnzb/tvdb1001s1e1.nzb&i=1&r={KEY}", server.url())
    );
    let reply = get(&server, &target(&server, &link)).await;
    assert_eq!(
        (reply.status, reply.header("content-type")),
        (200, Some("application/x-nzb"))
    );
    let wrong = link.replace(KEY, "nope");
    assert_eq!(
        get(&server, &target(&server, &wrong)).await.error(),
        ApiError::incorrect_credentials()
    );

    server.set_faults(faults(|f| f.link_key = LinkKey::FetchPath));
    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let link = link_of(&feed);
    assert_eq!(
        link,
        format!("{}/fetch/{KEY}/tvdb1001s1e1.nzb", server.url())
    );
    assert_eq!(get(&server, &target(&server, &link)).await.status, 200);
    let wrong = link.replace(KEY, "nope");
    assert_eq!(
        get(&server, &target(&server, &wrong)).await.error(),
        ApiError::incorrect_credentials()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_download_with_the_wrong_key_or_no_such_release_is_refused() {
    let server = start_small().await;
    let reply = get(&server, "/api?t=get&id=tvdb1001s1e1&apikey=nope").await;
    assert_eq!(reply.error(), ApiError::incorrect_credentials());
    let reply = get(&server, "/api?t=get&id=tvdb1001s1e1").await;
    assert_eq!(reply.error(), ApiError::incorrect_credentials());
    let reply = get(&server, &format!("/api?t=get&id=nothing&apikey={KEY}")).await;
    assert_eq!(
        (reply.status, reply.error()),
        (404, ApiError::no_such_item())
    );
    let reply = get(&server, &format!("/getnzb/nothing.nzb&i=1&r={KEY}")).await;
    assert_eq!(
        (reply.status, reply.error()),
        (404, ApiError::no_such_item())
    );
    server.shutdown().await;
}

#[tokio::test]
async fn links_and_pages_name_the_indexer_by_its_own_address_unless_told_otherwise() {
    let server = start_small().await;
    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let item = &feed.items[0];
    assert!(
        item.download_url
            .starts_with(&format!("http://127.0.0.1:{}/", server.addr().port()))
    );
    assert_eq!(
        item.comments.as_deref(),
        Some(format!("{}/details/tvdb1001s1e1", server.url()).as_str())
    );
    assert_eq!(item.guid, "tvdb1001s1e1");

    server.set_faults(faults(|f| {
        f.link_origin = Some("http://127.0.0.1:4242".to_owned())
    }));
    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let item = &feed.items[0];
    assert_eq!(
        item.download_url,
        format!("http://127.0.0.1:4242/api?t=get&id=tvdb1001s1e1&apikey={KEY}")
    );
    assert_eq!(
        item.comments.as_deref(),
        Some("http://127.0.0.1:4242/details/tvdb1001s1e1")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_api_path_can_be_anything_such_as_tabula_rasas() {
    let config = IndexerConfig {
        api_path: "/api/v1/api".to_owned(),
        ..IndexerConfig::new(KEY, small_catalog())
    };
    let server = IndexerServer::start(config).await.unwrap();
    assert_eq!(get(&server, "/api/v1/api?t=caps").await.status, 200);
    assert_eq!(get(&server, "/api?t=caps").await.status, 404);
    let feed = get(&server, &format!("/api/v1/api?t=search&apikey={KEY}"))
        .await
        .feed();
    assert!(feed.items[0].download_url.contains("/api/v1/api?t=get&id="));
    assert_eq!(
        get(&server, &target(&server, &feed.items[0].download_url))
            .await
            .status,
        200
    );
    server.shutdown().await;
}

#[tokio::test]
async fn other_methods_and_paths_are_refused() {
    let server = start_small().await;
    assert_eq!(send(server.addr(), "POST", "/api?t=caps").await.status, 405);
    assert_eq!(
        send(server.addr(), "DELETE", "/api?t=caps").await.status,
        405
    );
    assert_eq!(get(&server, "/").await.status, 404);
    assert_eq!(get(&server, "/getnzb/").await.status, 404);
    assert_eq!(get(&server, "/fetch/only-a-key").await.status, 404);
    server.shutdown().await;
}

#[tokio::test]
async fn faults_change_while_the_server_runs() {
    let server = start_small().await;
    assert_eq!(api(&server, "t=search").await.status, 200);
    server.set_faults(faults(|f| f.rate_limit = Some(30)));
    assert_eq!(api(&server, "t=search").await.status, 429);
    server.set_faults(IndexerFaults::default());
    assert_eq!(api(&server, "t=search").await.status, 200);
    server.shutdown().await;
}

#[tokio::test]
async fn the_catalog_changes_while_the_server_runs() {
    let server = start_small().await;
    assert_eq!(api(&server, "t=search").await.feed().items.len(), 6);
    server.set_releases(dated_episodes("New", 5, 2, NEWEST, 60, &nzb()));
    assert_eq!(api(&server, "t=search").await.feed().items.len(), 2);
    server.set_releases(Vec::new());
    let feed = api(&server, "t=search").await.feed();
    assert!(feed.items.is_empty());
    assert_eq!(feed.response.map(|r| r.total), Some(0));
    server.shutdown().await;
}

#[tokio::test]
async fn a_slow_indexer_answers_late_and_a_client_that_gives_up_gets_nothing() {
    let server = start_small().await;
    server.set_faults(faults(|f| f.api_delay = Some(Duration::from_millis(400))));
    let started = Instant::now();
    assert_eq!(api(&server, "t=caps").await.status, 200);
    // timing: a floor the server's own delay sets; load only adds.
    assert!(started.elapsed() >= Duration::from_millis(400));
    let started = Instant::now();
    assert_eq!(api(&server, "t=search").await.status, 200);
    // timing: as above.
    assert!(started.elapsed() >= Duration::from_millis(400));

    server.set_faults(faults(|f| f.api_delay = Some(Duration::from_secs(3600))));
    let gave_up = tokio::time::timeout(Duration::from_millis(300), api(&server, "t=search")).await;
    assert!(gave_up.is_err(), "the answer is an hour away");

    // Back to normal: the search is answered within WAIT, which the hour's delay would not be.
    server.set_faults(IndexerFaults::default());
    assert_eq!(api(&server, "t=search").await.status, 200);
    server.shutdown().await;
}

#[tokio::test]
async fn a_slow_download_is_slow_and_a_search_is_not() {
    let server = start_small().await;
    // A search under an hour's download delay is answered within WAIT: it is not delayed.
    server.set_faults(faults(|f| {
        f.download_delay = Some(Duration::from_secs(3600))
    }));
    assert_eq!(api(&server, "t=search").await.status, 200);
    server.set_faults(faults(|f| {
        f.download_delay = Some(Duration::from_millis(400))
    }));
    let started = Instant::now();
    let reply = get(&server, &format!("/api?t=get&id=tvdb1001s1e1&apikey={KEY}")).await;
    assert_eq!(reply.status, 200);
    // timing: a floor the server's own delay sets; load only adds.
    assert!(started.elapsed() >= Duration::from_millis(400));
    server.shutdown().await;
}

#[tokio::test]
async fn a_shutdown_does_not_wait_for_an_answer_that_is_an_hour_away() {
    let server = start_small().await;
    server.set_faults(faults(|f| f.api_delay = Some(Duration::from_secs(3600))));
    let addr = server.addr();
    let waiting = tokio::spawn(async move { send(addr, "GET", "/api?t=caps").await.status });
    tokio::time::sleep(Duration::from_millis(200)).await;
    tokio::time::timeout(WAIT, server.shutdown())
        .await
        .expect("shutdown hung");
    waiting.abort();
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "nothing listens any more"
    );
}

#[tokio::test]
async fn a_limit_answers_429_with_retry_after_and_the_text_clients_match_on_every_route() {
    let server = start_small().await;
    server.set_faults(faults(|f| f.rate_limit = Some(42)));
    for target in [
        "/api?t=caps".to_owned(),
        format!("/api?t=search&apikey={KEY}"),
        format!("/api?t=get&id=tvdb1001s1e1&apikey={KEY}"),
        format!("/getnzb/tvdb1001s1e1.nzb&i=1&r={KEY}"),
        format!("/fetch/{KEY}/tvdb1001s1e1.nzb"),
    ] {
        let reply = get(&server, &target).await;
        assert_eq!(reply.status, 429, "{target}");
        assert_eq!(reply.header("retry-after"), Some("42"), "{target}");
        let error = reply.error();
        assert_eq!(error, ApiError::request_limit(), "{target}");
        assert!(error.is_limit());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn an_error_document_replaces_every_answer() {
    let server = start_small().await;
    for (status, code, text) in [
        (200, 100, "Incorrect user credentials"),
        (200, 500, "Request limit reached"),
        (200, 300, "No such item"),
        (503, 900, "Maintenance"),
    ] {
        server.set_faults(faults(|f| {
            f.error = Some(ErrorReply {
                status,
                code,
                description: text.to_owned(),
            });
        }));
        for target in [
            "/api?t=caps".to_owned(),
            format!("/api?t=tvsearch&apikey={KEY}"),
            format!("/api?t=get&id=tvdb1001s1e1&apikey={KEY}"),
        ] {
            let reply = get(&server, &target).await;
            assert_eq!(reply.status, status, "{target}");
            assert_eq!(reply.error(), ApiError::new(code, text), "{target}");
        }
    }
    server.shutdown().await;
}

#[tokio::test]
async fn a_takedown_is_a_404_a_410_or_an_error_300_for_that_release_only() {
    let server = start_small().await;
    let download = |guid: &str| format!("/api?t=get&id={guid}&apikey={KEY}");
    for (takedown, status) in [
        (Takedown::NotFound, 404),
        (Takedown::Gone, 410),
        (Takedown::ErrorDocument, 200),
    ] {
        server.set_faults(faults(|f| {
            f.takedowns.insert("tvdb1001s1e1".to_owned(), takedown);
        }));
        let gone = get(&server, &download("tvdb1001s1e1")).await;
        assert_eq!(gone.status, status, "{takedown:?}");
        assert_eq!(gone.error(), ApiError::no_such_item(), "{takedown:?}");
        let other = get(&server, &download("tvdb1001s1e2")).await;
        assert_eq!(other.status, 200);
        assert_eq!(other.header("content-type"), Some("application/x-nzb"));
    }
    let feed = api(&server, "t=search&q=alpha+s01e01").await.feed();
    assert_eq!(feed.items.len(), 1, "a taken down release is still listed");
    server.shutdown().await;
}

#[tokio::test]
async fn a_body_that_is_not_an_nzb_comes_with_a_200() {
    let server = start_small().await;
    server.set_faults(faults(|f| {
        f.non_nzb.insert("tvdb1001s1e1".to_owned());
    }));
    let reply = get(&server, &format!("/api?t=get&id=tvdb1001s1e1&apikey={KEY}")).await;
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert!(fusenet_nzb::parse(&reply.body).is_err());
    assert!(reply.text().contains("<html"));
    let other = get(&server, &format!("/api?t=get&id=tvdb1001s1e2&apikey={KEY}")).await;
    assert!(fusenet_nzb::parse(&other.body).is_ok());
    server.shutdown().await;
}

#[tokio::test]
async fn a_download_can_redirect_to_a_link_local_address() {
    let server = start_small().await;
    server.set_faults(faults(|f| {
        f.redirect_download_to = Some("http://169.254.169.254/latest/meta-data/".to_owned());
    }));
    let reply = get(&server, &format!("/api?t=get&id=tvdb1001s1e1&apikey={KEY}")).await;
    assert_eq!(reply.status, 302);
    assert_eq!(
        reply.header("location"),
        Some("http://169.254.169.254/latest/meta-data/")
    );
    let bad_key = get(&server, "/api?t=get&id=tvdb1001s1e1&apikey=nope").await;
    assert_eq!(
        bad_key.status, 200,
        "the key is checked before the redirect"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn items_with_a_syntax_error_a_missing_title_a_missing_link_and_a_bad_size_are_in_the_page() {
    let server = IndexerServer::start(IndexerConfig::new(
        KEY,
        dated_episodes("Dense", 7, 12, NEWEST, 60, &nzb()),
    ))
    .await
    .unwrap();
    server.set_faults(faults(|f| f.malformed = Some(Malformed::Items)));
    let feed = api(&server, "t=search&limit=10").await.feed();
    assert_eq!(feed.items_in_document(), 10, "the page still has ten items");
    let kinds: Vec<(Option<usize>, ProblemKind)> = feed
        .problems
        .iter()
        .map(|problem| {
            let kind = match &problem.kind {
                ProblemKind::Xml(_) => ProblemKind::Xml(String::new()),
                other => other.clone(),
            };
            (problem.item, kind)
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (Some(1), ProblemKind::MissingTitle),
            (Some(3), ProblemKind::MissingDownloadUrl),
            (Some(5), ProblemKind::BadSize),
            (Some(5), ProblemKind::BadDate),
            (Some(7), ProblemKind::Xml(String::new())),
        ]
    );
    assert_eq!(
        feed.items.len(),
        7,
        "three items are lost, the one with a bad size is kept"
    );
    let bad = feed.items.iter().find(|item| item.size.is_none()).unwrap();
    assert_eq!(bad.posted, None);
    let short = api(&server, "t=search&limit=2").await.feed();
    assert_eq!(short.items_in_document(), 2);
    assert_eq!(
        short.problems.len(),
        1,
        "only item 1 of a two item page is broken"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_page_cut_off_in_the_middle_keeps_what_came_before() {
    let server = IndexerServer::start(IndexerConfig::new(
        KEY,
        dated_episodes("Dense", 7, 30, NEWEST, 60, &nzb()),
    ))
    .await
    .unwrap();
    server.set_faults(faults(|f| f.malformed = Some(Malformed::Truncated)));
    let feed = api(&server, "t=search&limit=30").await.feed();
    assert!(
        !feed.items.is_empty() && feed.items.len() < 30,
        "{}",
        feed.items.len()
    );
    assert!(matches!(
        feed.problems.last().unwrap().kind,
        ProblemKind::Truncated
    ));
    let caps = get(&server, "/api?t=caps").await;
    assert!(read_caps(&caps.body).is_err(), "caps are cut off too");
    server.shutdown().await;
}

#[tokio::test]
async fn a_block_page_comes_where_the_xml_should_be() {
    let server = start_small().await;
    server.set_faults(faults(|f| f.malformed = Some(Malformed::Html)));
    for target in [
        "/api?t=caps".to_owned(),
        format!("/api?t=search&apikey={KEY}"),
    ] {
        let reply = get(&server, &target).await;
        assert_eq!(reply.status, 200);
        assert!(
            reply
                .header("content-type")
                .unwrap()
                .starts_with("text/html")
        );
        assert!(matches!(
            read_feed(&reply.body),
            Err(ReadError::WrongRoot { .. })
        ));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn sizes_can_be_missing_from_every_item() {
    let server = start_small().await;
    assert!(
        api(&server, "t=search")
            .await
            .feed()
            .items
            .iter()
            .all(|item| item.size.is_some())
    );
    server.set_faults(faults(|f| f.missing_sizes = true));
    let reply = api(&server, "t=search").await;
    let feed = reply.feed();
    assert_eq!(feed.items.len(), 6);
    assert!(feed.items.iter().all(|item| item.size.is_none()));
    assert!(
        feed.problems.is_empty(),
        "a missing size is not a syntax problem"
    );
    assert!(reply.text().contains("length=\"0\""));
    server.shutdown().await;
}

#[tokio::test]
async fn apilimits_come_with_every_page_when_asked_for() {
    let server = start_small().await;
    assert_eq!(api(&server, "t=search").await.feed().api_limits, None);
    let limits = ApiLimits {
        api_current: Some(98),
        api_max: Some(100),
        grab_current: Some(1),
        grab_max: Some(5),
        api_oldest: Some(NEWEST - 3600),
        grab_oldest: Some(NEWEST - 7200),
    };
    server.set_faults(faults(|f| f.api_limits = Some(limits)));
    assert_eq!(
        api(&server, "t=search").await.feed().api_limits,
        Some(limits)
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_total_that_lies_and_a_page_that_stops_short_are_what_paging_must_not_trust() {
    let server = start(dated_episodes("Dense", 7, 250, NEWEST, 60, &nzb())).await;
    server.set_faults(faults(|f| f.total = Some(100)));
    for offset in [0, 100, 200] {
        let feed = api(&server, &format!("t=search&offset={offset}&limit=100"))
            .await
            .feed();
        assert_eq!(
            feed.response.map(|r| r.total),
            Some(100),
            "DOGnzb says 100 whatever it has"
        );
    }
    assert_eq!(
        api(&server, "t=search&offset=200&limit=100")
            .await
            .feed()
            .items
            .len(),
        50
    );

    server.set_faults(faults(|f| f.page_cap = Some(30)));
    let feed = api(&server, "t=search&offset=0&limit=100").await.feed();
    assert_eq!(
        feed.items.len(),
        30,
        "older releases remain but the page is short"
    );
    assert_eq!(feed.response.map(|r| r.total), Some(250));
    let next = api(&server, "t=search&offset=30&limit=100").await.feed();
    assert_eq!(next.items[0].guid, "tvdb7s1e31");
    server.shutdown().await;
}

#[tokio::test]
async fn hostile_strings_are_in_titles_and_comments_and_the_xml_stays_valid() {
    let server = start_small().await;
    server.set_faults(faults(|f| f.hostile_strings = true));
    let reply = api(&server, "t=search&q=alpha+s01e01").await;
    let feed = reply.feed();
    assert!(feed.problems.is_empty());
    let item = &feed.items[0];
    assert!(item.title.starts_with(ALPHA1));
    assert!(
        item.title.contains("<script>alert(1)</script>"),
        "{}",
        item.title
    );
    assert!(item.title.contains("<img src=x onerror=alert(1)>"));
    assert_eq!(
        item.comments.as_deref(),
        Some("javascript:alert(document.cookie)")
    );
    assert!(
        item.description
            .as_deref()
            .unwrap()
            .contains("<b onmouseover=alert(1)>")
    );
    assert!(
        !reply.text().contains("<script>"),
        "the markup is escaped in the document"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_key_can_leak_into_comments_and_a_cover_url_as_well_as_the_link() {
    let server = start_small().await;
    let clean = api(&server, "t=search&q=alpha+s01e01").await.feed();
    let item = &clean.items[0];
    assert!(!item.comments.as_deref().unwrap().contains(KEY));
    assert!(item.attrs.iter().all(|(_, value)| !value.contains(KEY)));
    assert!(
        item.download_url.contains(KEY),
        "an indexer's link carries its key"
    );

    server.set_faults(faults(|f| f.key_in_extras = true));
    let leaky = api(&server, "t=search&q=alpha+s01e01&extended=1")
        .await
        .feed();
    let item = &leaky.items[0];
    assert!(item.comments.as_deref().unwrap().contains(KEY));
    let cover = item
        .attrs
        .iter()
        .find(|(name, _)| name == "coverurl")
        .unwrap();
    assert!(cover.1.contains(KEY), "{cover:?}");
    server.shutdown().await;
}

/// The names of the `newznab:attr` elements of the first item of `xml`, in order.
fn attr_names(xml: &str) -> Vec<String> {
    let start = xml.find("<item>").unwrap();
    let end = xml[start..].find("</item>").unwrap() + start;
    xml[start..end]
        .split("<newznab:attr name=\"")
        .skip(1)
        .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
        .collect()
}

#[tokio::test]
async fn an_item_has_only_its_category_and_size_attributes_unless_the_request_asks_for_extended() {
    let mut release = Release::episode("Alpha", 1001, 1, 1, NEWEST, nzb());
    release.item.grabs = Some(42);
    let server = start(vec![release]).await;

    let base = api(&server, "t=search&q=alpha").await;
    assert_eq!(
        attr_names(&base.text()),
        ["category", "category", "size"],
        "{}",
        base.text()
    );
    let item = &base.feed().items[0];
    assert_eq!(
        (item.grabs, item.files, item.ids.tvdb),
        (None, None, None),
        "without extended=1"
    );
    assert_eq!(item.posted, Some(NEWEST), "<pubDate> keeps the date");
    assert_eq!(item.size, Some(1_500_000_000));
    assert_eq!(item.categories, [5000, 5040]);
    assert!(item.comments.is_some(), "the elements stay");

    for query in [
        "t=search&q=alpha&extended=1",
        "t=search&q=alpha&extended=true",
    ] {
        let extended = api(&server, query).await;
        assert_eq!(
            attr_names(&extended.text()),
            [
                "category",
                "category",
                "size",
                "usenetdate",
                "files",
                "grabs",
                "poster",
                "group",
                "password",
                "tvdbid",
                "season",
                "episode"
            ],
            "{query}"
        );
        let item = &extended.feed().items[0];
        assert_eq!(
            (item.grabs, item.ids.tvdb),
            (Some(42), Some(1001)),
            "{query}"
        );
    }
    assert_eq!(
        attr_names(&api(&server, "t=search&q=alpha&extended=0").await.text()),
        ["category", "category", "size"]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn every_listed_item_has_a_guid_a_link_a_size_and_a_date_that_read_back() {
    let server = start_small().await;
    let feed = api(&server, "t=search&extended=1").await.feed();
    for item in &feed.items {
        let Item {
            guid,
            download_url,
            size,
            posted,
            categories,
            ..
        } = item;
        assert!(!guid.is_empty() && !download_url.is_empty());
        assert!(size.unwrap() > 0 && posted.unwrap() > 0 && !categories.is_empty());
    }
    let alpha = feed.items.iter().find(|item| item.title == ALPHA1).unwrap();
    assert_eq!(alpha.ids.tvdb, Some(1001));
    assert!(
        alpha
            .attrs
            .contains(&("season".to_owned(), "S01".to_owned()))
    );
    assert!(
        alpha
            .attrs
            .contains(&("episode".to_owned(), "E01".to_owned()))
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_movie_and_an_album_are_listed_in_their_own_categories_and_found_by_their_searches() {
    let nzb = nzb();
    let server = start(vec![
        Release::episode("Alpha", 1001, 1, 1, NEWEST, nzb.clone()),
        Release::movie("One", 1_000_001, NEWEST - 10, nzb.clone()),
        Release::album("Artist", "Album1", NEWEST - 20, nzb),
    ])
    .await;
    let movies = api(&server, "t=movie&cat=2000&extended=1").await.feed();
    assert_eq!(titles(&movies), ["Movie.One.2008.1080p.BluRay.x264-FUSE"]);
    assert_eq!(movies.items[0].ids.imdb, Some(1_000_001));
    assert_eq!(movies.items[0].categories, [2000, 2040]);
    let by_id = api(&server, "t=movie&imdbid=1000001").await.feed();
    assert_eq!(by_id.items.len(), 1);
    let music = api(&server, "t=search&cat=3000").await.feed();
    assert_eq!(titles(&music), ["Artist-Album1-2008-FLAC-FUSE"]);
    assert_eq!(music.items[0].categories, [3000, 3010]);
    let tv = api(&server, "t=tvsearch&cat=5000").await.feed();
    assert_eq!(tv.items.len(), 1, "a movie and an album are not TV");
}
