//! What each dashboard that reads Prowlarr's API needs of the running binary, one test for each
//! family, from the client's source (`docs/web-server/research/prowlarr-api.md` 3.3; the files and
//! commits read are named in each test). Each test sends the request as the client does, the key
//! where it puts it, and reads the answer as the client does, with the types the client gives it:
//! a number that has to be one for a sum, a list that has to be a list for a `count`.
//!
//! nzb360 is closed source; its row is a guess, and `docs/web-server/plan.md` Q40 says what it
//! needs before fusenet claims it: a manual test against the finished server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use serde_json::{Value, json};
use support::fleet::{Fleet, Spec};
use support::prowlarr::{down, epoch, feed_as, get, grab_as, json_of};
use support::serve::{Req, Resp, Serve};

/// Two indexers that work, one that is switched off, and what apps have asked of them: a caps
/// fetch and an RSS sync (Sonarr), two searches by title (Radarr, the second while the second
/// indexer is down), and a grab from the first (Organizr).
async fn world(name: &str) -> Fleet {
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002),
            Spec::new(3, "Gamma", 1003).config("enabled = false"),
        ],
    )
    .await;
    feed_as(&fleet, "Sonarr/4.0.9", "t=tvsearch&cat=5000&limit=100").await;
    feed_as(&fleet, "Radarr/5.2", "t=search&q=beta").await;
    grab_as(&fleet, "Organizr/2.1", 1, &fleet.spec(1).guid(1)).await;
    fleet.indexer(2).set_faults(down());
    feed_as(&fleet, "Radarr/5.2", "t=search&q=gamma").await;
    fleet
}

fn key(serve: &Serve) -> String {
    serve.key("api_key")
}

fn body(response: &Resp) -> Value {
    json_of(response)
}

/// Gethomepage's widget (`gethomepage/homepage`, `src/widgets/prowlarr/widget.js` and
/// `component.jsx`): `GET {url}/api/v1/indexerstats?apikey={key}`, then JavaScript adds four
/// fields of each element of `indexers`. A field that is a string makes the sum a string, one that
/// is null or missing makes it NaN.
mod homepage {
    use super::*;

    #[tokio::test]
    async fn sums_four_numbers_over_the_indexers_with_the_key_in_the_query() {
        let fleet = world("prowlarr-homepage").await;
        let serve = &fleet.stack.serve;
        let stats = body(
            &serve
                .get(&format!("/api/v1/indexerstats?apikey={}", key(serve)))
                .await,
        );
        let mut sums = [0u64; 4];
        for element in stats["indexers"].as_array().unwrap() {
            for (sum, field) in sums.iter_mut().zip([
                "numberOfGrabs",
                "numberOfQueries",
                "numberOfFailedGrabs",
                "numberOfFailedQueries",
            ]) {
                *sum += element[field]
                    .as_u64()
                    .unwrap_or_else(|| panic!("{field} of {element} is not a number"));
            }
        }
        assert_eq!(
            sums,
            [1, 4, 0, 1],
            "one grab, four searches by title of which one failed, no failed grab"
        );
    }

    #[tokio::test]
    async fn has_a_list_of_indexers_before_anything_was_asked() {
        let fleet =
            Fleet::start("prowlarr-homepage-fresh", vec![Spec::new(1, "Alpha", 1001)]).await;
        let serve = &fleet.stack.serve;
        let stats = body(
            &serve
                .get(&format!("/api/v1/indexerstats?apikey={}", key(serve)))
                .await,
        );
        assert_eq!(stats["indexers"], json!([]), "the widget loops over it");
    }

    #[tokio::test]
    async fn maps_the_indexer_endpoint_too_with_the_key_in_the_query() {
        let fleet = world("prowlarr-homepage-indexer").await;
        let serve = &fleet.stack.serve;
        let list = body(
            &serve
                .get(&format!("/api/v1/indexer?apikey={}", key(serve)))
                .await,
        );
        assert_eq!(list.as_array().unwrap().len(), 3);
    }
}

/// Homarr (`homarr-labs/homarr`, `packages/integrations/src/prowlarr/prowlarr-integration.ts` and
/// `prowlarr-types.ts`): the key is `X-Api-Key`, the test is `GET /api` whose body must be a JSON
/// object, the list checks `id`, `indexerUrls`, `name` and `enable` of each indexer with zod and
/// asks which indexers fail, and a button posts `testall` and reads only the status.
mod homarr {
    use super::*;

    fn with_key(serve: &Serve, request: Req) -> Req {
        request.header("X-Api-Key", &key(serve))
    }

    #[tokio::test]
    async fn the_connection_test_is_a_json_object_for_the_key_and_a_refusal_for_none() {
        let fleet = world("prowlarr-homarr-test").await;
        let serve = &fleet.stack.serve;
        let response = serve.send(&with_key(serve, Req::get("/api"))).await;
        assert!(body(&response).is_object());
        for refused in [
            Req::get("/api"),
            Req::get("/api").header("X-Api-Key", "wrong"),
        ] {
            let response = serve.send(&refused).await;
            assert!(
                !(200..300).contains(&response.status),
                "{}",
                response.status
            );
        }
    }

    #[tokio::test]
    async fn the_indexers_have_the_four_fields_zod_checks_and_a_failing_one_is_in_the_status_list()
    {
        let fleet = world("prowlarr-homarr-list").await;
        let serve = &fleet.stack.serve;
        let list = body(
            &serve
                .send(&with_key(serve, Req::get("/api/v1/indexer")))
                .await,
        );
        let status = body(
            &serve
                .send(&with_key(serve, Req::get("/api/v1/indexerstatus")))
                .await,
        );

        let inactive: Vec<u64> = status
            .as_array()
            .expect("the status is an array")
            .iter()
            .map(|entry| entry["indexerId"].as_u64().expect("indexerId is a number"))
            .collect();
        let mut seen = Vec::new();
        for indexer in list.as_array().expect("the list is an array") {
            let id = indexer["id"].as_u64().expect("id is a number");
            let urls = indexer["indexerUrls"]
                .as_array()
                .expect("indexerUrls is an array");
            assert!(urls.iter().all(Value::is_string));
            let name = indexer["name"].as_str().expect("name is a string");
            let enabled = indexer["enable"].as_bool().expect("enable is a boolean");
            let url = urls.first().and_then(Value::as_str).unwrap_or("");
            seen.push((
                id,
                name.to_owned(),
                url.to_owned(),
                enabled,
                !inactive.contains(&id),
            ));
        }
        assert_eq!(
            seen,
            [
                (1, "Fake 1".to_owned(), fleet.indexer(1).url(), true, true),
                (2, "Fake 2".to_owned(), fleet.indexer(2).url(), true, false),
                (3, "Fake 3".to_owned(), fleet.indexer(3).url(), false, true),
            ]
        );
    }

    #[tokio::test]
    async fn testall_is_ok_when_every_indexer_works_and_not_when_one_does_not() {
        let fleet = world("prowlarr-homarr-testall").await;
        let serve = &fleet.stack.serve;
        let failing = serve
            .send(&with_key(serve, Req::post("/api/v1/indexer/testall")))
            .await;
        assert!(!(200..300).contains(&failing.status), "indexer 2 is down");
        fleet.indexer(2).set_faults(Default::default());
        let working = serve
            .send(&with_key(serve, Req::post("/api/v1/indexer/testall")))
            .await;
        assert!((200..300).contains(&working.status), "{}", working.text());
    }

    #[tokio::test]
    async fn the_version_is_a_string() {
        let fleet = world("prowlarr-homarr-version").await;
        let serve = &fleet.stack.serve;
        let status = body(
            &serve
                .send(&with_key(serve, Req::get("/api/v1/system/status")))
                .await,
        );
        assert_eq!(status["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
    }
}

/// Heimdall's enhanced app (`linuxserver/Heimdall-Apps`, `Prowlarr/Prowlarr.php`): every request
/// has `?apikey=`, the test is the status of `system/status`, and the live stats `json_decode` the
/// indexers and the failures, count them, and count the indexers whose `enable` is true.
mod heimdall {
    use super::*;

    #[tokio::test]
    async fn the_test_is_a_200_for_the_key_in_the_query() {
        let fleet = world("prowlarr-heimdall-test").await;
        let serve = &fleet.stack.serve;
        let ok = serve
            .get(&format!("/api/v1/system/status?apikey={}", key(serve)))
            .await;
        assert_eq!(ok.status, 200);
        let refused = serve.get("/api/v1/system/status?apikey=wrong").await;
        assert_eq!(refused.status, 401);
    }

    #[tokio::test]
    async fn counts_the_indexers_the_enabled_ones_and_the_failures() {
        let fleet = world("prowlarr-heimdall-stats").await;
        let serve = &fleet.stack.serve;
        let indexers = body(
            &serve
                .get(&format!("/api/v1/indexer?apikey={}", key(serve)))
                .await,
        );
        let failures = body(
            &serve
                .get(&format!("/api/v1/indexerstatus?apikey={}", key(serve)))
                .await,
        );
        let indexers = indexers.as_array().expect("PHP counts an array");
        let failures = failures.as_array().expect("PHP counts an array");
        let enabled = indexers
            .iter()
            .filter(|indexer| indexer["enable"] == json!(true))
            .count();
        assert_eq!((enabled, indexers.len(), failures.len()), (2, 3, 1));
    }

    #[tokio::test]
    async fn an_empty_failure_list_is_a_list_and_not_an_object() {
        let fleet =
            Fleet::start("prowlarr-heimdall-empty", vec![Spec::new(1, "Alpha", 1001)]).await;
        let serve = &fleet.stack.serve;
        let failures = serve
            .get(&format!("/api/v1/indexerstatus?apikey={}", key(serve)))
            .await;
        assert_eq!(failures.text().trim(), "[]");
    }
}

/// Organizr's homepage item (`causefx/Organizr`, `api/homepage/prowlarr.php`,
/// `api/v2/routes/homepage.php`): every request has `?apikey=`; the connection test is a search
/// for `this-is-just-a-test-for-organizr` that succeeds when the status is 2xx and decodes the
/// body; a grab posts `{guid, indexerId}` as JSON and takes any body as success. Its page script
/// (`js/functions.js`, `prowlarrDownload`) makes `indexerId` of `url.split(",")`, so it is a
/// string, and the PHP route hands it on as the string it is.
mod organizr {
    use super::*;

    #[tokio::test]
    async fn the_connection_test_is_a_search_that_may_find_nothing() {
        let fleet = world("prowlarr-organizr-test").await;
        let serve = &fleet.stack.serve;
        let response = serve
            .get(&format!(
                "/api/v1/search?apikey={}&query=this-is-just-a-test-for-organizr",
                key(serve)
            ))
            .await;
        assert_eq!(body(&response), json!([]));
        let refused = serve
            .get("/api/v1/search?apikey=wrong&query=this-is-just-a-test-for-organizr")
            .await;
        assert_eq!(refused.status, 401);
    }

    #[tokio::test]
    async fn a_search_lists_the_releases_with_what_a_grab_needs() {
        let fleet = world("prowlarr-organizr-search").await;
        let serve = &fleet.stack.serve;
        let found = body(
            &serve
                .get(&format!(
                    "/api/v1/search?apikey={}&query=s01e01",
                    key(serve)
                ))
                .await,
        );
        let found = found.as_array().unwrap();
        assert!(!found.is_empty());
        for release in found {
            assert!(
                release["guid"]
                    .as_str()
                    .is_some_and(|guid| !guid.is_empty())
            );
            assert!(release["indexerId"].is_u64());
            assert!(release["title"].is_string());
        }
    }

    fn grab(fleet: &Fleet, payload: &str) -> Req {
        Req::post(&format!(
            "/api/v1/search?apikey={}",
            key(&fleet.stack.serve)
        ))
        .header("Content-Type", "application/json")
        .body(payload.as_bytes().to_vec())
    }

    #[tokio::test]
    async fn a_grab_is_a_post_of_a_guid_and_an_indexer_id_with_the_key_in_the_query() {
        let fleet = world("prowlarr-organizr-grab").await;
        let serve = &fleet.stack.serve;
        let title = fleet.spec(1).title(2);
        let payload = json!({"guid": fleet.spec(1).guid(2), "indexerId": 1}).to_string();
        let response = serve.send(&grab(&fleet, &payload)).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert!(
            !response.body.is_empty(),
            "Organizr takes an empty body for a failure"
        );
        assert_eq!(fleet.jobs_named(&title).len(), 1);
    }

    #[tokio::test]
    async fn a_grab_with_the_indexer_id_as_a_string_is_the_same_grab() {
        let fleet = world("prowlarr-organizr-grab-string").await;
        let serve = &fleet.stack.serve;
        let title = fleet.spec(1).title(3);
        let payload = json!({"guid": fleet.spec(1).guid(3), "indexerId": "1"}).to_string();
        let response = serve.send(&grab(&fleet, &payload)).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(fleet.jobs_named(&title).len(), 1);
        let nonsense = json!({"guid": fleet.spec(1).guid(4), "indexerId": "one"}).to_string();
        assert_eq!(serve.send(&grab(&fleet, &nonsense)).await.status, 400);
        let negative = json!({"guid": fleet.spec(1).guid(4), "indexerId": "-1"}).to_string();
        assert_eq!(serve.send(&grab(&fleet, &negative)).await.status, 400);
        assert!(fleet.jobs_named(&fleet.spec(1).title(4)).is_empty());
    }
}

/// Notifiarr (`Notifiarr/notifiarr`, `pkg/apps/prowlarr.go`, and the `golift.io/starr` module it
/// reads Prowlarr with): `GET /api/v1/system/status` is decoded into a typed `SystemStatus`, whose
/// two times are Go `time.Time` (RFC 3339), whose `migrationVersion` is an int64 and whose flags
/// are booleans. It installs itself as a notification (`/api/v1/notification`) and downloads
/// backups (`/api/v1/system/backup`), which fusenet does not build: Q31 and Q1 say 404, and
/// Notifiarr reports them unsupported.
mod notifiarr {
    use super::*;

    const STRINGS: [&str; 18] = [
        "appData",
        "appName",
        "authentication",
        "branch",
        "databaseType",
        "databaseVersion",
        "instanceName",
        "mode",
        "osName",
        "osVersion",
        "packageAuthor",
        "packageUpdateMechanism",
        "packageVersion",
        "runtimeName",
        "runtimeVersion",
        "startupPath",
        "urlBase",
        "version",
    ];
    const BOOLS: [&str; 9] = [
        "isAdmin",
        "isDebug",
        "isDocker",
        "isLinux",
        "isNetCore",
        "isOsx",
        "isProduction",
        "isUserInteractive",
        "isWindows",
    ];

    #[tokio::test]
    async fn the_status_decodes_into_the_types_of_starrs_system_status() {
        let fleet = world("prowlarr-notifiarr-status").await;
        let serve = &fleet.stack.serve;
        let status = body(
            &serve
                .send(&Req::get("/api/v1/system/status").header("X-Api-Key", &key(serve)))
                .await,
        );
        for name in STRINGS {
            assert!(
                status[name].is_string() || status[name].is_null(),
                "{name}: {}",
                status[name]
            );
        }
        for name in BOOLS {
            assert!(status[name].is_boolean(), "{name}");
        }
        assert!(status["migrationVersion"].is_i64());
        for name in ["buildTime", "startTime"] {
            let time = status[name]
                .as_str()
                .unwrap_or_else(|| panic!("{name} is not a string"));
            epoch(time);
        }
        assert_eq!(status["appName"], "fusenet");
    }

    #[tokio::test]
    async fn what_fusenet_does_not_build_is_a_404_which_notifiarr_reports_as_unsupported() {
        let fleet = world("prowlarr-notifiarr-tier3").await;
        let serve = &fleet.stack.serve;
        for path in [
            "/api/v1/notification",
            "/api/v1/system/backup",
            "/api/v1/system/backup/1",
        ] {
            let response = serve
                .send(&Req::get(path).header("X-Api-Key", &key(serve)))
                .await;
            assert_eq!(response.status, 404, "{path}");
        }
        for request in [
            Req::post("/api/v1/notification"),
            Req::post("/api/v1/notification").method("PUT"),
        ] {
            let response = serve.send(&request.header("X-Api-Key", &key(serve))).await;
            assert_eq!(response.status, 404);
        }
    }
}

/// nzb360 is closed source, so this is a guess from its release notes (research 3.3): a Prowlarr
/// tab that searches with filters, grabs, and lists indexers and their stats, through the
/// endpoints below with the key as `X-Api-Key`. That they answer is not that nzb360 works: Q40
/// asks for a manual test first.
mod nzb360 {
    use super::*;

    #[tokio::test]
    async fn the_endpoints_it_is_thought_to_read_answer_a_list_or_an_object_for_the_key() {
        let fleet = world("prowlarr-nzb360").await;
        let serve = &fleet.stack.serve;
        for (path, list) in [
            ("/api/v1/system/status", false),
            ("/api/v1/indexer", true),
            ("/api/v1/indexerstats", false),
            ("/api/v1/indexerstatus", true),
            (
                "/api/v1/search?query=s01e01&type=search&limit=50&offset=0&indexerIds=-1",
                true,
            ),
            ("/api/v1/health", true),
            (
                "/api/v1/history?page=1&pageSize=20&sortKey=date&sortDirection=descending",
                false,
            ),
            ("/api/v1/tag", true),
        ] {
            let value = body(
                &serve
                    .send(&Req::get(path).header("X-Api-Key", &key(serve)))
                    .await,
            );
            assert_eq!(value.is_array(), list, "{path}");
            assert!(value.is_array() || value.is_object(), "{path}");
        }
        assert_eq!(get(serve, "/ping").await.status, 200);
    }
}
