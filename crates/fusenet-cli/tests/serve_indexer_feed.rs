//! `fusenet serve`'s per-indexer Newznab feed, run as a process against the fake indexer: the
//! caps it re-serves, Sonarr's test sequence, the links it writes, and that no indexer key is in
//! anything it answers or keeps (HP7, HP9, HP10 and HP21 of `docs/web-server/plan.md`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_newznab::{Function, SearchParam, read_feed};
use fusenet_testserver::{IndexerFaults, LinkKey, Malformed, SeenKind, full_caps};
use support::indexers::{INDEXER_KEY, NEWEST, Opts, World};
use support::serve::Req;

fn faults() -> IndexerFaults {
    IndexerFaults::default()
}

/// What the app is told is in `"{what}"`: a Newznab error document's code.
fn error_code(text: &str) -> String {
    let (_, rest) = text.split_once("code=\"").unwrap_or(("", ""));
    rest.split('"').next().unwrap_or("").to_owned()
}

mod caps {
    use super::*;

    #[tokio::test]
    async fn the_caps_an_app_reads_are_the_indexers_under_fusenets_name() {
        let world = World::start("feed-caps", Opts::default()).await;
        let served = world.caps("/3/api?t=caps").await;
        let mut upstream = full_caps();
        upstream.server_title = Some("fusenet".to_owned());
        assert_eq!(served, upstream, "re-served as the indexer wrote them");
        assert_eq!(served.limits.max, 100);
        assert!(!served.categories.is_empty());
        assert_eq!(
            world.caps("/api/v1/indexer/3/newznab?t=caps").await,
            served,
            "the Prowlarr path answers alike"
        );
    }

    #[tokio::test]
    async fn caps_are_fetched_once_and_kept() {
        let world = World::start("feed-caps-once", Opts::default()).await;
        for _ in 0..3 {
            world.caps("/3/api?t=caps").await;
        }
        let fetched = world
            .indexer
            .requests()
            .iter()
            .filter(|seen| seen.kind == SeenKind::Caps)
            .count();
        assert_eq!(fetched, 1);
        let kept: (Vec<u8>, i64) = world
            .db()
            .query_row(
                "SELECT caps, caps_fetched FROM indexer_state WHERE indexer_id = 3",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(String::from_utf8_lossy(&kept.0).contains("<caps>"));
        assert!(kept.1 > 1_600_000_000);
    }

    #[tokio::test]
    async fn caps_the_indexer_does_not_send_are_an_error_an_app_can_read() {
        let world = World::start(
            "feed-caps-down",
            Opts {
                faults: IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..faults()
                },
                ..Opts::default()
            },
        )
        .await;
        let response = world.feed("t=caps").await;
        assert_eq!(response.status, 502, "{}", response.text());
        assert_eq!(error_code(&response.text()), "900");
    }
}

mod sonarr {
    use super::*;

    /// Sonarr's own rule for a Newznab indexer (`Newznab.cs`, read in the research): it needs
    /// `q` in `search`, or one of `q`, `tvdbid` and `rid` in `tv-search` with both `season` and
    /// `ep`.
    fn sonarr_accepts(caps: &fusenet_newznab::Caps) -> bool {
        let tv = |param: SearchParam| caps.supports(Function::TvSearch, &param);
        caps.supports(Function::Search, &SearchParam::Q)
            || ((tv(SearchParam::Q) || tv(SearchParam::TvdbId) || tv(SearchParam::TvRageId))
                && tv(SearchParam::Season)
                && tv(SearchParam::Ep))
    }

    #[tokio::test]
    async fn the_test_sequence_passes_on_every_path_an_app_may_use() {
        let world = World::start("feed-sonarr", Opts::default()).await;
        for base in ["/3/api", "/api/v1/indexer/3/newznab"] {
            let caps = world.caps(&format!("{base}?t=caps")).await;
            assert!(sonarr_accepts(&caps), "{base}");
            let page = world
                .get(&format!(
                    "{base}?t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100"
                ))
                .await;
            assert_eq!(page.status, 200, "{base}: {}", page.text());
            let feed = read_feed(&page.body).unwrap();
            assert!(
                !feed.items.is_empty(),
                "{base}: Sonarr fails an empty result"
            );
            for item in &feed.items {
                assert!(item.size.is_some(), "Sonarr rejects an item with no size");
                assert!(item.posted.is_some());
                assert!(!item.download_url.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn an_rss_page_has_every_release_newest_first_with_what_sonarr_reads() {
        let world = World::start("feed-rss", Opts::default()).await;
        let feed = world
            .items("t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100")
            .await;
        assert_eq!(feed.items.len(), 5);
        let posted: Vec<i64> = feed.items.iter().filter_map(|item| item.posted).collect();
        assert_eq!(
            posted,
            (0..5).map(|n| NEWEST - n * 3600).collect::<Vec<_>>()
        );
        let newest = &feed.items[0];
        assert_eq!(
            newest.title,
            "Show.S01E05.1080p.WEB.h264-FUSE".replace("E05", "E01")
        );
        assert_eq!(newest.ids.tvdb, Some(81189));
        assert_eq!(newest.categories, [5000, 5040]);
        assert_eq!(newest.size, Some(1_500_000_000));
        assert!(
            feed.response.is_none(),
            "a per-indexer feed has no newznab:response, as Prowlarr's has none"
        );
    }

    #[tokio::test]
    async fn the_request_goes_upstream_as_sonarr_sent_it_and_nowhere_else() {
        let world = World::start("feed-upstream", Opts::default()).await;
        world
            .items(
                "t=tvsearch&tvdbid=81189&season=0&ep=2&cat=5000,5040&offset=10&limit=25&extended=1",
            )
            .await;
        let seen = world
            .indexer
            .requests()
            .into_iter()
            .rev()
            .find(|seen| seen.kind == SeenKind::Search(Function::TvSearch))
            .unwrap();
        for (name, value) in [
            ("tvdbid", "81189"),
            ("season", "00"),
            ("ep", "2"),
            ("cat", "5000,5040"),
            ("offset", "10"),
            ("limit", "25"),
            ("extended", "1"),
            ("apikey", INDEXER_KEY),
        ] {
            assert_eq!(seen.param(name).as_deref(), Some(value), "{name}");
        }
        assert!(
            !seen.query.contains(&world.feed_key()),
            "fusenet's own key is not the indexer's"
        );
    }

    #[tokio::test]
    async fn an_id_the_indexers_caps_do_not_list_is_not_sent() {
        let mut caps = full_caps();
        caps.searching.tv.params = vec![SearchParam::Q, SearchParam::Season, SearchParam::Ep];
        let world = World::start(
            "feed-ids",
            Opts {
                caps: Some(caps),
                ..Opts::default()
            },
        )
        .await;
        world
            .items("t=tvsearch&tvdbid=81189&rid=5&season=1&ep=1")
            .await;
        let seen = world
            .indexer
            .requests()
            .into_iter()
            .find(|seen| seen.kind == SeenKind::Search(Function::TvSearch))
            .unwrap();
        assert_eq!(seen.param("tvdbid"), None);
        assert_eq!(seen.param("rid"), None);
        assert_eq!(seen.param("season").as_deref(), Some("1"));
    }

    #[tokio::test]
    async fn an_id_less_movie_search_goes_out_as_a_plain_search() {
        let world = World::start("feed-movie", Opts::default()).await;
        world.items("t=movie&cat=2000").await;
        let searches: Vec<_> = world
            .indexer
            .requests()
            .into_iter()
            .filter_map(|seen| match seen.kind {
                SeenKind::Search(function) => Some((function, seen.param("cat"))),
                _ => None,
            })
            .collect();
        assert_eq!(searches, [(Function::Search, Some("2000".to_owned()))]);
    }

    #[tokio::test]
    async fn the_same_rss_request_twice_costs_the_indexer_one_search() {
        let world = World::start("feed-cache", Opts::default()).await;
        let query = "t=tvsearch&cat=5000&extended=1&offset=0&limit=100";
        let first = world.feed(query).await;
        let second = world.feed(query).await;
        assert_eq!(
            first.body, second.body,
            "a release's link is the same all day"
        );
        assert_eq!(world.searches_seen(), 1);
        world
            .feed("t=tvsearch&cat=5000&extended=1&offset=0&limit=50")
            .await;
        assert_eq!(world.searches_seen(), 2, "another page is another request");
    }
}

mod links {
    use super::*;

    #[tokio::test]
    async fn every_link_is_fusenets_download_link_with_the_feed_key_and_a_token() {
        let world = World::start("feed-links", Opts::default()).await;
        let feed = world.items("t=tvsearch&cat=5000").await;
        let origin = format!("http://{}", world.stack.serve.addr);
        for item in &feed.items {
            let link = &item.download_url;
            assert!(link.starts_with(&format!("{origin}/3/download?")), "{link}");
            assert_eq!(World::link_param(link, "apikey"), world.feed_key());
            assert_eq!(World::link_param(link, "link").len(), 38, "{link}");
            assert!(World::link_param(link, "file").starts_with("Show.S01E0"));
            assert!(!link.contains(INDEXER_KEY));
            assert!(!link.contains(&world.full_key()), "never the full key");
        }
        let tokens: std::collections::BTreeSet<_> = feed
            .items
            .iter()
            .map(|item| World::link_param(&item.download_url, "link"))
            .collect();
        assert_eq!(tokens.len(), feed.items.len(), "one token for each release");
    }

    #[tokio::test]
    async fn links_follow_the_host_the_app_used_and_the_base_it_sent() {
        let world = World::start("feed-host", Opts::default()).await;
        let path = format!("/3/api?t=tvsearch&cat=5000&apikey={}", world.feed_key());
        let response = world
            .stack
            .serve
            .send(&Req::get(&path).host("fusenet.lan:7272"))
            .await;
        let feed = read_feed(&response.body).unwrap();
        assert!(
            feed.items[0]
                .download_url
                .starts_with("http://fusenet.lan:7272/3/download?apikey="),
            "{}",
            feed.items[0].download_url
        );
    }

    #[tokio::test]
    async fn the_key_in_an_indexers_own_links_is_in_no_answer_and_no_file() {
        for style in [LinkKey::ApiKey, LinkKey::RParam, LinkKey::FetchPath] {
            let world = World::start(
                "feed-key-links",
                Opts {
                    faults: IndexerFaults {
                        link_key: style,
                        key_in_extras: true,
                        ..faults()
                    },
                    ..Opts::default()
                },
            )
            .await;
            let response = world.feed("t=tvsearch&cat=5000").await;
            let text = response.everything();
            assert!(!text.contains(INDEXER_KEY), "{style:?}: {text}");
            assert!(text.contains("/3/download?apikey="), "{style:?}");
            let feed = read_feed(&response.body).unwrap();
            for item in &feed.items {
                assert_eq!(
                    item.comments, None,
                    "{style:?}: a page link with the key is dropped"
                );
                assert!(
                    item.attrs
                        .iter()
                        .all(|(_, value)| !value.contains("coverurl") && !value.contains("jpg")),
                    "{style:?}: {:?}",
                    item.attrs
                );
            }
            let stored = world.everything_stored();
            assert!(
                !stored.contains(INDEXER_KEY),
                "{style:?}: the key reached the log or the database"
            );
            let urls: Vec<String> = world
                .db()
                .prepare("SELECT upstream_url FROM release")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(urls.len(), 5);
            for url in urls {
                assert!(url.contains("{{indexer_key}}"), "{style:?}: {url}");
                assert!(!url.contains(INDEXER_KEY));
            }
        }
    }

    #[tokio::test]
    async fn releases_are_kept_once_for_each_guid_however_often_they_are_served() {
        let world = World::start("feed-releases", Opts::default()).await;
        world.items("t=tvsearch&cat=5000").await;
        world.items("t=tvsearch&cat=5040").await;
        assert_eq!(world.rows("release"), 5);
        let (title, size, category, posted): (String, i64, i64, i64) = world
            .db()
            .query_row(
                "SELECT title, size, category, posted FROM release WHERE guid = 'tvdb81189s1e1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(title, "Show.S01E01.1080p.WEB.h264-FUSE");
        assert_eq!((size, category, posted), (1_500_000_000, 5000, NEWEST));
        assert_eq!(world.rows("indexer_event"), 3, "caps and two searches");
    }

    #[tokio::test]
    async fn hostile_titles_stay_text() {
        let world = World::start(
            "feed-hostile",
            Opts {
                faults: IndexerFaults {
                    hostile_strings: true,
                    ..faults()
                },
                ..Opts::default()
            },
        )
        .await;
        let response = world.feed("t=tvsearch&cat=5000").await;
        let text = response.text();
        assert!(!text.contains("<img"), "{text}");
        assert!(read_feed(&response.body).unwrap().items.len() >= 5);
        let info: Vec<Option<String>> = world
            .db()
            .prepare("SELECT info_url FROM release")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            info.iter()
                .flatten()
                .all(|url| url.starts_with("http://") || url.starts_with("https://")),
            "{info:?}"
        );
    }
}

mod who_may_ask {
    use super::*;

    #[tokio::test]
    async fn the_feed_key_and_the_full_key_open_a_feed_and_nothing_else_does() {
        let world = World::start("feed-auth", Opts::default()).await;
        let serve = &world.stack.serve;
        let ask = |request: Req| async move { serve.send(&request).await };
        let query = "/3/api?t=tvsearch&cat=5000";
        assert_eq!(ask(Req::get(query)).await.status, 401);
        let refused = ask(Req::get(query)).await;
        assert_eq!(error_code(&refused.text()), "100");
        assert_eq!(
            ask(Req::get(&format!("{query}&apikey=nope"))).await.status,
            401
        );
        let nzb = serve.key("nzb_key");
        assert_eq!(
            ask(Req::get(&format!("{query}&apikey={nzb}"))).await.status,
            401
        );
        for key in [world.feed_key(), world.full_key()] {
            assert_eq!(
                ask(Req::get(&format!("{query}&apikey={key}"))).await.status,
                200
            );
        }
        let by_header = Req::get(query).header("X-Api-Key", &world.feed_key());
        assert_eq!(
            ask(by_header).await.status,
            200,
            "the arrs may send it as a header"
        );
        assert_eq!(
            world.searches_seen(),
            1,
            "only an allowed request reached the indexer"
        );
    }

    #[tokio::test]
    async fn an_indexer_that_is_not_there_or_is_off_is_no_feed() {
        let world = World::start(
            "feed-off",
            Opts {
                indexer_config: "enabled = false".into(),
                ..Opts::default()
            },
        )
        .await;
        let disabled = world.feed("t=tvsearch&cat=5000").await;
        assert_eq!(disabled.status, 503, "{}", disabled.text());
        assert_eq!(
            world.get("/7/api?t=caps").await.status,
            404,
            "no indexer has the id 7"
        );
        assert_eq!(world.searches_seen(), 0);
    }

    #[tokio::test]
    async fn a_request_the_indexer_would_refuse_is_an_error_document_with_status_200() {
        let world = World::start("feed-bad", Opts::default()).await;
        for (query, code) in [
            ("t=nothing", "202"),
            ("q=x", "200"),
            ("t=tvsearch&season=x", "201"),
        ] {
            let response = world.feed(query).await;
            assert_eq!(response.status, 200, "{query}");
            assert_eq!(error_code(&response.text()), code, "{query}");
        }
        assert_eq!(
            world.searches_seen(),
            0,
            "refused before the indexer was asked"
        );
    }
}

mod bad_answers {
    use super::*;

    #[tokio::test]
    async fn an_indexer_that_sends_a_block_page_is_a_502_and_is_left_alone_for_a_while() {
        let world = World::start(
            "feed-html",
            Opts {
                faults: IndexerFaults {
                    malformed: Some(Malformed::Html),
                    ..faults()
                },
                ..Opts::default()
            },
        )
        .await;
        let first = world.feed("t=tvsearch&cat=5000").await;
        assert_eq!(first.status, 502, "{}", first.text());
        let seen = world.indexer.requests().len();
        let second = world.feed("t=tvsearch&cat=5000").await;
        assert_eq!(second.status, 429, "backed off, so Sonarr waits");
        assert!(
            second
                .header("retry-after")
                .unwrap()
                .parse::<u64>()
                .unwrap()
                > 60
        );
        assert_eq!(
            world.indexer.requests().len(),
            seen,
            "no second request upstream"
        );
    }

    #[tokio::test]
    async fn a_page_with_broken_items_serves_the_items_that_are_whole() {
        let world = World::start(
            "feed-items",
            Opts {
                faults: IndexerFaults {
                    malformed: Some(Malformed::Items),
                    ..faults()
                },
                releases: 8,
                ..Opts::default()
            },
        )
        .await;
        let feed = world.items("t=tvsearch&cat=5000").await;
        assert_eq!(
            feed.items.len(),
            5,
            "three of the eight have no title, no link or a broken tag"
        );
        assert!(feed.items.iter().all(|item| !item.download_url.is_empty()));
        assert_eq!(
            feed.items.iter().filter(|item| item.size.is_none()).count(),
            1
        );
    }
}
