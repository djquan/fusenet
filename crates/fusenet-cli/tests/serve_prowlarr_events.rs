//! What Prowlarr's Tier 2 tells of the requests that reached the indexers, against the running
//! binary with fake indexers behind it: `GET /api/v1/indexerstats` (what Homepage sums) and
//! `GET /api/v1/history`. Both read `indexer_event`, which the indexer client writes for each
//! caps fetch, search and download that went out. Each answer is held to
//! `fusenet-server/tests/shapes/prowlarr-v1.toml`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet_testserver::{ErrorReply, IndexerFaults};
use serde_json::{Value, json};
use support::fleet::{Fleet, Spec};
use support::prowlarr::{assert_reads_need_the_full_key, epoch, get, json_of, read};
use support::serve::Req;

/// Two indexers, of which the first has the release a grab takes.
fn two() -> Vec<Spec> {
    vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)]
}

/// A request to a feed of the aggregate, as `agent` sends it.
async fn feed_as(fleet: &Fleet, agent: &str, query: &str) {
    let path = format!("/newznab/api?{query}&apikey={}", fleet.feed_key());
    let response = fleet
        .stack
        .serve
        .send(&Req::get(&path).header("User-Agent", agent))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
}

/// A grab of one release, as `agent` sends it.
async fn grab_as(fleet: &Fleet, agent: &str, indexer: u16, guid: &str) {
    let body = json!({"guid": guid, "indexerId": indexer}).to_string();
    let response = fleet
        .stack
        .serve
        .send(
            &Req::post("/api/v1/search")
                .header("X-Api-Key", &fleet.full_key())
                .header("Content-Type", "application/json")
                .header("User-Agent", agent)
                .body(body.into_bytes()),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
}

/// What each indexer has seen: a caps fetch and an RSS sync (Sonarr), a search by title (Radarr),
/// and, of the first only, a download (Organizr).
async fn busy(name: &str) -> Fleet {
    busy_with(name, two()).await
}

async fn busy_with(name: &str, specs: Vec<Spec>) -> Fleet {
    let fleet = Fleet::start(name, specs).await;
    feed_as(&fleet, "Sonarr/4.0.9", "t=tvsearch&cat=5000&limit=100").await;
    feed_as(&fleet, "Radarr/5.2", "t=search&q=beta").await;
    grab_as(&fleet, "Organizr/2.1", 1, &fleet.spec(1).guid(1)).await;
    fleet
}

fn down() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 503,
            code: 900,
            description: "down".into(),
        }),
        ..IndexerFaults::default()
    }
}

fn entry_of(stats: &Value, indexer: u64) -> &Value {
    stats["indexers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["indexerId"] == indexer)
        .unwrap_or_else(|| panic!("no entry for indexer {indexer} in {stats}"))
}

fn counts(entry: &Value) -> Vec<(String, u64)> {
    [
        "numberOfQueries",
        "numberOfRssQueries",
        "numberOfAuthQueries",
        "numberOfGrabs",
        "numberOfFailedQueries",
        "numberOfFailedRssQueries",
        "numberOfFailedAuthQueries",
        "numberOfFailedGrabs",
    ]
    .iter()
    .map(|name| ((*name).to_owned(), entry[*name].as_u64().unwrap()))
    .collect()
}

mod stats {
    use super::*;

    #[tokio::test]
    async fn are_empty_before_anything_was_asked_of_an_indexer() {
        let fleet = Fleet::start("prowlarr-stats-empty", two()).await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        assert_eq!(
            stats,
            json!({"id": 0, "indexers": [], "userAgents": [], "hosts": []})
        );
    }

    #[tokio::test]
    async fn count_each_indexers_requests_by_kind_as_prowlarr_does() {
        let fleet = busy("prowlarr-stats-counts").await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        let ids: Vec<u64> = stats["indexers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["indexerId"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, [1, 2]);
        let first = entry_of(&stats, 1);
        assert_eq!(first["indexerName"], "Fake 1");
        assert_eq!(
            counts(first),
            [
                ("numberOfQueries", 1),
                ("numberOfRssQueries", 1),
                ("numberOfAuthQueries", 1),
                ("numberOfGrabs", 1),
                ("numberOfFailedQueries", 0),
                ("numberOfFailedRssQueries", 0),
                ("numberOfFailedAuthQueries", 0),
                ("numberOfFailedGrabs", 0),
            ]
            .map(|(name, count)| (name.to_owned(), count))
        );
        let second = entry_of(&stats, 2);
        assert_eq!(second["indexerName"], "Fake 2");
        assert_eq!(second["numberOfGrabs"], 0);
        assert_eq!(second["numberOfQueries"], 1);
        assert_eq!(second["numberOfRssQueries"], 1);
    }

    #[tokio::test]
    async fn count_a_failed_request_as_a_request_and_as_a_failure() {
        let fleet = Fleet::start("prowlarr-stats-failed", two()).await;
        feed_as(&fleet, "Sonarr/4.0.9", "t=tvsearch&cat=5000&limit=100").await;
        fleet.indexer(2).set_faults(down());
        feed_as(&fleet, "Radarr/5.2", "t=search&q=beta").await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        let second = entry_of(&stats, 2);
        assert_eq!(second["numberOfQueries"], 1);
        assert_eq!(second["numberOfFailedQueries"], 1);
        assert_eq!(second["numberOfRssQueries"], 1);
        assert_eq!(second["numberOfFailedRssQueries"], 0);
        let first = entry_of(&stats, 1);
        assert_eq!(first["numberOfFailedQueries"], 0);
    }

    #[tokio::test]
    async fn count_by_user_agent_what_the_apps_asked_and_not_the_caps_fetch() {
        let fleet = busy("prowlarr-stats-agents").await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        assert_eq!(
            stats["userAgents"],
            json!([
                {"userAgent": "Organizr/2.1", "numberOfQueries": 0, "numberOfGrabs": 1},
                {"userAgent": "Radarr/5.2", "numberOfQueries": 2, "numberOfGrabs": 0},
                {"userAgent": "Sonarr/4.0.9", "numberOfQueries": 2, "numberOfGrabs": 0},
            ])
        );
    }

    #[tokio::test]
    async fn leave_out_an_app_that_only_asked_for_the_caps() {
        let fleet = Fleet::start("prowlarr-stats-caps-only", two()).await;
        feed_as(&fleet, "Probe/1", "t=caps").await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        assert_eq!(entry_of(&stats, 1)["numberOfAuthQueries"], 1);
        assert_eq!(entry_of(&stats, 2)["numberOfAuthQueries"], 1);
        assert_eq!(stats["userAgents"], json!([]), "a caps check is no query");
        assert_eq!(stats["hosts"], json!([]));
    }

    #[tokio::test]
    async fn count_by_the_address_the_apps_came_from() {
        let fleet = busy("prowlarr-stats-hosts").await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        assert_eq!(
            stats["hosts"],
            json!([{"host": "127.0.0.1", "numberOfQueries": 4, "numberOfGrabs": 1}])
        );
    }

    #[tokio::test]
    async fn average_the_time_the_indexer_took_for_searches_and_for_downloads_apart() {
        let slow = IndexerFaults {
            api_delay: Some(Duration::from_millis(120)),
            download_delay: Some(Duration::from_millis(250)),
            ..IndexerFaults::default()
        };
        let fleet = busy_with(
            "prowlarr-stats-times",
            vec![
                Spec::new(1, "Alpha", 1001).faults(slow),
                Spec::new(2, "Beta", 1002),
            ],
        )
        .await;
        let stats = read(&fleet.stack.serve, "/api/v1/indexerstats").await;
        let first = entry_of(&stats, 1);
        let search = first["averageResponseTime"].as_u64().unwrap();
        let download = first["averageGrabResponseTime"].as_u64().unwrap();
        assert!((120..1500).contains(&search), "searches took {search} ms");
        assert!(
            (250..2500).contains(&download),
            "the download took {download} ms"
        );
        let quick = entry_of(&stats, 2);
        assert_eq!(
            quick["averageGrabResponseTime"], 0,
            "no download: no average"
        );
        assert!(quick["averageResponseTime"].as_u64().unwrap() < 120);
    }

    #[tokio::test]
    async fn stay_within_the_dates_asked_for() {
        let fleet = busy("prowlarr-stats-dates").await;
        let serve = &fleet.stack.serve;
        let all = read(serve, "/api/v1/indexerstats").await;
        let wide = read(
            serve,
            "/api/v1/indexerstats?startDate=2000-01-01T00:00:00.000Z&endDate=2999-01-01",
        )
        .await;
        assert_eq!(wide, all);
        let before = read(serve, "/api/v1/indexerstats?endDate=2000-01-01T00:00:00Z").await;
        assert_eq!(before["indexers"], json!([]));
        assert_eq!(before["userAgents"], json!([]));
        assert_eq!(before["hosts"], json!([]));
        let after = read(serve, "/api/v1/indexerstats?startDate=2999-01-01").await;
        assert_eq!(after["indexers"], json!([]));
    }

    #[tokio::test]
    async fn narrow_to_the_indexers_protocols_and_tags_asked_for() {
        let fleet = busy("prowlarr-stats-filters").await;
        let serve = &fleet.stack.serve;
        let one = read(serve, "/api/v1/indexerstats?indexers=2").await;
        assert_eq!(one["indexers"].as_array().unwrap().len(), 1);
        assert_eq!(one["indexers"][0]["indexerId"], 2);
        assert_eq!(
            one["userAgents"],
            json!([
                {"userAgent": "Radarr/5.2", "numberOfQueries": 1, "numberOfGrabs": 0},
                {"userAgent": "Sonarr/4.0.9", "numberOfQueries": 1, "numberOfGrabs": 0},
            ]),
            "the user agents of the other indexers' requests are left out too"
        );
        let both = read(serve, "/api/v1/indexerstats?indexers=1,2,99").await;
        assert_eq!(both["indexers"].as_array().unwrap().len(), 2);
        for protocols in ["usenet", "Usenet", "torrent,usenet"] {
            let stats = read(
                serve,
                &format!("/api/v1/indexerstats?protocols={protocols}"),
            )
            .await;
            assert_eq!(
                stats["indexers"].as_array().unwrap().len(),
                2,
                "{protocols}"
            );
        }
        for filter in [
            "protocols=torrent",
            "protocols=unknown",
            "tags=a",
            "indexers=99",
        ] {
            let stats = read(serve, &format!("/api/v1/indexerstats?{filter}")).await;
            assert_eq!(stats["indexers"], json!([]), "{filter}");
            assert_eq!(stats["userAgents"], json!([]), "{filter}");
            assert_eq!(stats["hosts"], json!([]), "{filter}");
        }
    }

    #[tokio::test]
    async fn refuse_what_is_not_a_date_or_a_list_of_numbers() {
        let fleet = busy("prowlarr-stats-bad").await;
        for query in [
            "startDate=yesterday",
            "endDate=2023-13-45",
            "indexers=a",
            "indexers=1,,x",
        ] {
            let response = get(&fleet.stack.serve, &format!("/api/v1/indexerstats?{query}")).await;
            assert_eq!(response.status, 400, "{query}: {}", response.text());
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert!(
                body["message"].as_str().is_some_and(|m| !m.is_empty()),
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn answer_the_full_key_alone_and_take_a_get_alone() {
        let fleet = busy("prowlarr-stats-access").await;
        assert_reads_need_the_full_key(
            &fleet.stack.serve,
            &["/api/v1/indexerstats", "/api/v1/history"],
        )
        .await;
    }
}

mod history {
    use super::*;

    fn records(page: &Value) -> &Vec<Value> {
        page["records"].as_array().unwrap()
    }

    fn kinds(page: &Value) -> Vec<String> {
        records(page)
            .iter()
            .map(|record| record["eventType"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn is_an_empty_first_page_before_anything_was_asked() {
        let fleet = Fleet::start("prowlarr-history-empty", two()).await;
        let page = read(&fleet.stack.serve, "/api/v1/history").await;
        assert_eq!(
            page,
            json!({
                "page": 1,
                "pageSize": 10,
                "sortKey": "date",
                "sortDirection": "descending",
                "totalRecords": 0,
                "records": [],
            })
        );
    }

    #[tokio::test]
    async fn has_a_record_for_each_request_that_reached_an_indexer_newest_first() {
        let fleet = busy("prowlarr-history-all").await;
        let page = read(&fleet.stack.serve, "/api/v1/history?pageSize=100").await;
        assert_eq!(page["totalRecords"], 7);
        assert_eq!(page["pageSize"], 100);
        let mut counted = kinds(&page);
        counted.sort();
        assert_eq!(
            counted,
            [
                "indexerAuth",
                "indexerAuth",
                "indexerQuery",
                "indexerQuery",
                "indexerRss",
                "indexerRss",
                "releaseGrabbed"
            ]
        );
        let ids: Vec<u64> = records(&page)
            .iter()
            .map(|r| r["id"].as_u64().unwrap())
            .collect();
        let mut newest_first = ids.clone();
        newest_first.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(ids, newest_first, "the record that came last is first");
        let dates: Vec<i64> = records(&page)
            .iter()
            .map(|record| epoch(record["date"].as_str().unwrap()))
            .collect();
        assert!(dates.windows(2).all(|pair| pair[0] >= pair[1]), "{dates:?}");
        assert_eq!(kinds(&page)[0], "releaseGrabbed");
    }

    #[tokio::test]
    async fn say_who_asked_how_long_it_took_and_that_nothing_was_cached() {
        let fleet = busy("prowlarr-history-data").await;
        let page = read(&fleet.stack.serve, "/api/v1/history?eventType=1").await;
        assert_eq!(records(&page).len(), 1);
        let grab = &records(&page)[0];
        assert_eq!(grab["indexerId"], 1);
        assert_eq!(grab["successful"], true);
        assert_eq!(grab["downloadId"], Value::Null);
        assert_eq!(grab["data"]["source"], "Organizr/2.1");
        assert_eq!(grab["data"]["host"], "127.0.0.1");
        assert_eq!(grab["data"]["cached"], "0");
        let elapsed = grab["data"]["elapsedTime"].as_str().unwrap();
        assert!(elapsed.parse::<u64>().is_ok(), "{elapsed}");
        assert!(grab["data"].get("error").is_none());
    }

    #[tokio::test]
    async fn pages_have_the_size_asked_for_and_the_total_of_all() {
        let fleet = busy("prowlarr-history-paging").await;
        let serve = &fleet.stack.serve;
        let all = read(serve, "/api/v1/history?pageSize=100").await;
        let mut seen = Vec::new();
        for (number, want) in [(1, 3), (2, 3), (3, 1), (4, 0)] {
            let page = read(serve, &format!("/api/v1/history?page={number}&pageSize=3")).await;
            assert_eq!(page["page"], number);
            assert_eq!(page["pageSize"], 3);
            assert_eq!(page["totalRecords"], 7);
            assert_eq!(records(&page).len(), want, "page {number}");
            seen.extend(records(&page).iter().cloned());
        }
        assert_eq!(&seen, records(&all), "the pages are the list, cut");
    }

    #[tokio::test]
    async fn can_be_read_oldest_first() {
        let fleet = busy("prowlarr-history-ascending").await;
        let serve = &fleet.stack.serve;
        let newest = read(serve, "/api/v1/history?pageSize=100").await;
        let oldest = read(
            serve,
            "/api/v1/history?pageSize=100&sortDirection=ascending",
        )
        .await;
        assert_eq!(oldest["sortDirection"], "ascending");
        let mut reversed = records(&newest).clone();
        reversed.reverse();
        assert_eq!(records(&oldest), &reversed);
        let by_default = read(serve, "/api/v1/history?pageSize=100&sortDirection=default").await;
        assert_eq!(by_default["sortDirection"], "descending");
        let other_key = read(serve, "/api/v1/history?pageSize=100&sortKey=indexerId").await;
        assert_eq!(other_key["sortKey"], "date", "only the date is sorted by");
        assert_eq!(records(&other_key), records(&newest));
    }

    #[tokio::test]
    async fn can_be_narrowed_by_kind_by_indexer_and_by_whether_it_worked() {
        let fleet = busy("prowlarr-history-filters").await;
        let serve = &fleet.stack.serve;
        let queries = read(serve, "/api/v1/history?eventType=2&eventType=3").await;
        let mut found = kinds(&queries);
        found.sort();
        assert_eq!(
            found,
            ["indexerQuery", "indexerQuery", "indexerRss", "indexerRss"]
        );
        assert_eq!(queries["totalRecords"], 4);
        let listed = read(serve, "/api/v1/history?eventType=4,1").await;
        assert_eq!(listed["totalRecords"], 3, "a comma list is read too");
        let none = read(serve, "/api/v1/history?eventType=0&eventType=5").await;
        assert_eq!(
            none["totalRecords"], 0,
            "unknown and info are never written"
        );
        let second = read(serve, "/api/v1/history?indexerIds=2&pageSize=100").await;
        assert_eq!(second["totalRecords"], 3);
        assert!(records(&second).iter().all(|r| r["indexerId"] == 2));
        let both = read(serve, "/api/v1/history?indexerIds=1&indexerIds=2").await;
        assert_eq!(both["totalRecords"], 7);
        let unknown = read(serve, "/api/v1/history?indexerIds=99").await;
        assert_eq!(unknown["totalRecords"], 0);
        let worked = read(serve, "/api/v1/history?successful=true&pageSize=100").await;
        assert_eq!(worked["totalRecords"], 7);
        let failed = read(serve, "/api/v1/history?successful=false").await;
        assert_eq!(failed["totalRecords"], 0);
        let by_download = read(serve, "/api/v1/history?downloadId=abc").await;
        assert_eq!(
            by_download["totalRecords"], 0,
            "fusenet has no download ids"
        );
    }

    #[tokio::test]
    async fn a_request_that_failed_is_unsuccessful_and_says_what_went_wrong() {
        let fleet = Fleet::start("prowlarr-history-failed", two()).await;
        feed_as(&fleet, "Sonarr/4.0.9", "t=tvsearch&cat=5000&limit=100").await;
        fleet.indexer(2).set_faults(down());
        feed_as(&fleet, "Radarr/5.2", "t=search&q=beta").await;
        let serve = &fleet.stack.serve;
        let failed = read(serve, "/api/v1/history?successful=false").await;
        assert_eq!(failed["totalRecords"], 1);
        let record = &records(&failed)[0];
        assert_eq!(record["indexerId"], 2);
        assert_eq!(record["eventType"], "indexerQuery");
        assert_eq!(record["successful"], false);
        assert_eq!(record["data"]["source"], "Radarr/5.2");
        assert!(record["data"]["error"].as_str().unwrap().contains("down"));
        let worked = read(serve, "/api/v1/history?successful=true&pageSize=100").await;
        assert_eq!(worked["totalRecords"], 5);
    }

    #[tokio::test]
    async fn is_clamped_to_a_page_and_refuses_what_it_cannot_read() {
        let fleet = busy("prowlarr-history-bad").await;
        let serve = &fleet.stack.serve;
        let low = read(serve, "/api/v1/history?page=0&pageSize=0").await;
        assert_eq!(
            (low["page"].as_u64(), low["pageSize"].as_u64()),
            (Some(1), Some(10))
        );
        let high = read(serve, "/api/v1/history?pageSize=100000").await;
        assert_eq!(high["pageSize"], 1000);
        for query in [
            "page=x",
            "pageSize=1.5",
            "eventType=x",
            "successful=maybe",
            "sortDirection=sideways",
            "indexerIds=a",
        ] {
            let response = get(serve, &format!("/api/v1/history?{query}")).await;
            assert_eq!(response.status, 400, "{query}: {}", response.text());
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert!(
                body["message"].as_str().is_some_and(|m| !m.is_empty()),
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn a_hostile_user_agent_is_text_in_the_record_and_nothing_else() {
        let fleet = Fleet::start("prowlarr-history-hostile", two()).await;
        let agent = "<script>alert(1)</script>\"quoted\"";
        feed_as(&fleet, agent, "t=tvsearch&cat=5000&limit=100").await;
        let response = get(&fleet.stack.serve, "/api/v1/history?eventType=3").await;
        let page = json_of(&response);
        assert_eq!(records(&page)[0]["data"]["source"], agent);
        assert_eq!(
            response
                .header("content-type")
                .map(|kind| kind.starts_with("application/json")),
            Some(true)
        );
    }
}

#[tokio::test]
async fn no_key_of_an_indexer_or_of_the_server_is_in_what_the_stats_and_history_say() {
    let fleet = busy("prowlarr-events-secrets").await;
    fleet.indexer(2).set_faults(down());
    feed_as(&fleet, "Radarr/5.2", "t=search&q=gamma").await;
    let serve = &fleet.stack.serve;
    for path in ["/api/v1/indexerstats", "/api/v1/history?pageSize=100"] {
        let response = get(serve, path).await;
        assert_eq!(response.status, 200, "{path}");
        let everything = response.everything();
        for spec in &fleet.specs {
            assert!(!everything.contains(&spec.key()), "{path}: an indexer key");
        }
        for name in ["api_key", "feed_key", "nzb_key"] {
            assert!(!everything.contains(&serve.key(name)), "{path}: {name}");
        }
    }
}
