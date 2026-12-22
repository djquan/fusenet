//! What the indexer client does as time passes: the backoff, the limits' windows, the 24 hour
//! cache of NZBs, the life of a link, and the hourly prune (HP7, HP11 and V7 of
//! `docs/web-server/plan.md`). The server's time is a manual clock the test moves, so a day takes
//! no time; everything else is real: the store on a real disk, the HTTP client, and a fake
//! indexer on a real socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::sync::Arc;

use common::TempDir;
use fusenet::JobId;
use fusenet_config::{ConfigFile, Env};
use fusenet_newznab::read_feed;
use fusenet_server::domain::{Timestamp, Timestamp as T};
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::indexers::token::{LinkSecret, sign};
use fusenet_server::indexers::{
    Answer, CachedBytes, Clock, DownloadCall, FeedCall, Indexers, Links, Who,
};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{MetaKey, Store};
use fusenet_testserver::{
    ArticleSource, ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, Malformed,
    dated_episodes,
};

const KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

struct Rig {
    dir: TempDir,
    store: Store,
    live: Arc<Live>,
    indexers: Indexers,
    indexer: IndexerServer,
    clock: Clock,
    feed_key: String,
    nzb: Vec<u8>,
}

async fn rig(indexer_config: &str) -> Rig {
    rig_of(indexer_config, 5).await
}

async fn rig_of(indexer_config: &str, releases: usize) -> Rig {
    let dir = TempDir::new("indexers-clock");
    let source = ArticleSource::Files {
        files: vec![("a.bin".to_owned(), vec![5; 3000])],
        part_size: 1000,
    };
    let nzb = source.nzb("news.test").into_bytes();
    let indexer = IndexerServer::start(IndexerConfig::new(
        KEY,
        dated_episodes("Show", 81189, releases, 1_700_000_000, 3600, &nzb),
    ))
    .await
    .unwrap();
    let text = format!(
        "[web]\nlisten = \"127.0.0.1:7272\"\n\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\n\
         api_key = \"{KEY}\"\nallow_private = true\n{indexer_config}\n",
        indexer.url()
    );
    let env = Env::fixed(Some(dir.path().to_owned()), None, None);
    let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
    file.ensure_keys().unwrap();
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
    let clock = Clock::manual();
    let indexers = Indexers::open(store.clone(), Arc::clone(&live), clock.clone())
        .await
        .unwrap();
    let feed_key = live.snapshot().keys.feed_key().to_owned();
    Rig {
        dir,
        store,
        live,
        indexers,
        indexer,
        clock,
        feed_key,
        nzb,
    }
}

impl Rig {
    async fn feed(&self, query: &[(&str, &str)]) -> Answer {
        let snap = self.live.snapshot();
        let links = Links {
            base: "http://fusenet.test".into(),
            feed_key: self.feed_key.clone(),
        };
        self.indexers
            .feed(FeedCall {
                snap: &snap,
                id: 3,
                params: query.to_vec(),
                links: &links,
                who: Who::default(),
            })
            .await
    }

    async fn download(&self, token: &str) -> Answer {
        let snap = self.live.snapshot();
        self.indexers
            .download(DownloadCall {
                snap: &snap,
                id: 3,
                link: Some(token),
                presented: Presented::Key(KeyLevel::Feed),
                who: Who::default(),
            })
            .await
    }

    /// The tokens of the links in `/3/api?t=tvsearch&cat=5000`, newest release first.
    async fn tokens(&self) -> Vec<String> {
        let answer = self.feed(&[("t", "tvsearch"), ("cat", "5000")]).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        read_feed(&answer.body)
            .unwrap()
            .items
            .iter()
            .map(|item| {
                let (_, query) = item.download_url.split_once("link=").unwrap();
                query.split('&').next().unwrap().to_owned()
            })
            .collect()
    }

    fn downloads_seen(&self) -> usize {
        self.indexer
            .requests()
            .iter()
            .filter(|seen| matches!(seen.kind, fusenet_testserver::SeenKind::Download { .. }))
            .count()
    }

    fn requests_seen(&self) -> usize {
        self.indexer.requests().len()
    }

    fn nzb_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.path().join("nzb"))
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".nzb"))
            .collect();
        names.sort();
        names
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open_with_flags(
            self.dir.path().join("fusenet.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn retry_after(answer: &Answer) -> i64 {
        answer.header("retry-after").unwrap().parse().unwrap()
    }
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

mod backoff {
    use super::*;

    #[tokio::test]
    async fn an_indexer_that_does_not_answer_is_left_alone_for_5_15_30_60_and_180_minutes() {
        let rig = rig("").await;
        rig.indexer.set_faults(down());
        let mut waits = Vec::new();
        for step in 0..7 {
            let tried = rig.requests_seen();
            let answer = rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await;
            assert_eq!(answer.status, 502, "step {step}: {}", answer.text());
            assert_eq!(
                rig.requests_seen(),
                tried + 1,
                "step {step} asked the indexer"
            );
            let held = rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await;
            assert_eq!(held.status, 429, "step {step}");
            assert_eq!(
                rig.requests_seen(),
                tried + 1,
                "step {step}: held, so not asked"
            );
            let wait = Rig::retry_after(&held);
            waits.push(wait / 60);
            rig.clock.advance(wait - 1);
            assert_eq!(
                rig.feed(&[("t", "tvsearch")]).await.status,
                429,
                "a second early"
            );
            rig.clock.advance(1);
        }
        assert_eq!(waits, [5, 15, 30, 60, 180, 180, 180]);
    }

    #[tokio::test]
    async fn requests_that_fail_together_are_one_failure_of_the_backoff() {
        let rig = rig("").await;
        rig.indexer.set_faults(IndexerFaults {
            hold_api: true,
            ..down()
        });
        let lift = async {
            tokio::time::timeout(std::time::Duration::from_secs(90), async {
                while rig.requests_seen() < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("three requests reached the indexer");
            rig.indexer.set_faults(down());
        };
        let (a, b, c, ()) = tokio::join!(
            rig.feed(&[("t", "search"), ("q", "a")]),
            rig.feed(&[("t", "search"), ("q", "b")]),
            rig.feed(&[("t", "search"), ("q", "c")]),
            lift,
        );
        assert_eq!([a.status, b.status, c.status], [502, 502, 502]);
        let held = rig.feed(&[("t", "search"), ("q", "d")]).await;
        assert_eq!(held.status, 429);
        assert_eq!(Rig::retry_after(&held), 5 * 60, "one outage, one step");
        assert_eq!(
            rig.count("SELECT failures FROM indexer_state WHERE indexer_id = 3"),
            1
        );
    }

    #[tokio::test]
    async fn the_first_good_answer_ends_the_backoff() {
        let rig = rig("").await;
        rig.indexer.set_faults(down());
        rig.feed(&[("t", "tvsearch")]).await;
        rig.indexer.set_faults(IndexerFaults::default());
        assert_eq!(rig.feed(&[("t", "tvsearch")]).await.status, 429);
        rig.clock.advance(5 * 60);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            200
        );
        let failures: i64 = rig.count("SELECT failures FROM indexer_state WHERE indexer_id = 3");
        assert_eq!(failures, 0);
        let until: Option<i64> = rig
            .db()
            .query_row("SELECT disabled_until FROM indexer_state", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(until, None);
    }

    /// Cloudflare sends a page with a 403 where the indexer would answer. The key is not what was
    /// refused, so the indexer is asked again in a while, without an edit.
    #[tokio::test]
    async fn a_firewalls_page_backs_the_indexer_off_and_is_no_refused_key() {
        let rig = rig("").await;
        rig.tokens().await;
        rig.indexer.set_faults(IndexerFaults {
            malformed: Some(Malformed::Blocked),
            ..IndexerFaults::default()
        });
        let blocked = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!(blocked.status, 502, "{}", blocked.text());
        rig.indexer.set_faults(IndexerFaults::default());
        let held = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!((held.status, Rig::retry_after(&held)), (429, 5 * 60));
        rig.clock.advance(5 * 60);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await.status,
            200
        );
    }

    #[tokio::test]
    async fn a_limit_the_indexer_states_holds_until_its_retry_after() {
        let rig = rig("").await;
        rig.tokens().await;
        rig.indexer.set_faults(IndexerFaults {
            rate_limit: Some(600),
            ..IndexerFaults::default()
        });
        let limited = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!((limited.status, Rig::retry_after(&limited)), (429, 600));
        rig.indexer.set_faults(IndexerFaults::default());
        rig.clock.advance(599);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await.status,
            429
        );
        rig.clock.advance(1);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await.status,
            200
        );
    }
}

mod hold_causes {
    use super::*;

    use fusenet_server::indexers::health::Hold;

    /// The client of a server started again on the same store and settings.
    async fn restarted(rig: &Rig) -> Indexers {
        Indexers::open(rig.store.clone(), Arc::clone(&rig.live), rig.clock.clone())
            .await
            .unwrap()
    }

    /// What `indexers` shows of indexer 3: its hold, its last error, and its chip and line on
    /// the Indexers page.
    async fn shown(rig: &Rig, indexers: &Indexers) -> (Option<Hold>, String, &'static str, String) {
        let snap = rig.live.snapshot();
        let overview = indexers.overview(&snap).await.remove(0);
        let standing = overview.standing(&snap.settings.indexers[0], rig.clock.now().secs());
        (
            overview.hold,
            overview.last_error.unwrap_or_default(),
            standing.chip,
            standing.error,
        )
    }

    #[tokio::test]
    async fn a_backoff_keeps_its_cause_and_its_words_across_a_restart() {
        let rig = rig("").await;
        rig.indexer.set_faults(down());
        let now = rig.clock.now().secs();
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            502
        );
        let words = "The indexer answered with an error: down.";
        let before = shown(&rig, &rig.indexers).await;
        assert_eq!(
            before,
            (
                Some(Hold::Backoff { until: now + 300 }),
                words.to_owned(),
                "Failing",
                format!("{words} fusenet asks it again in 5 minutes."),
            )
        );
        rig.clock.advance(60);
        let again = restarted(&rig).await;
        let after = shown(&rig, &again).await;
        assert_eq!(after.0, before.0, "the same hold after a restart");
        assert_eq!(after.1, words);
        assert_eq!(after.2, "Failing");
        assert_eq!(
            after.3,
            format!("{words} fusenet asks it again in 4 minutes.")
        );
    }

    #[tokio::test]
    async fn the_indexers_own_limit_is_kept_as_a_limit_and_not_a_failure_across_a_restart() {
        let rig = rig("").await;
        rig.indexer.set_faults(IndexerFaults {
            rate_limit: Some(600),
            ..IndexerFaults::default()
        });
        let now = rig.clock.now().secs();
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            429
        );
        let again = restarted(&rig).await;
        let (hold, error, chip, line) = shown(&rig, &again).await;
        assert_eq!(hold, Some(Hold::Limit { until: now + 600 }));
        assert_eq!(error, "The indexer says its request limit is reached.");
        assert_eq!(chip, "Limit reached");
        assert_eq!(
            line,
            "The indexer says its request limit is reached. fusenet asks it again in 10 minutes."
        );
        let failures: i64 = rig.count("SELECT failures FROM indexer_state WHERE indexer_id = 3");
        assert_eq!(failures, 0, "a limit is no failure");
    }

    #[tokio::test]
    async fn a_refused_key_is_lifted_by_a_restart_and_says_why_until_then() {
        let rig = rig("").await;
        rig.indexer.set_faults(IndexerFaults {
            error: Some(ErrorReply {
                status: 200,
                code: 100,
                description: "Incorrect user credentials".into(),
            }),
            ..IndexerFaults::default()
        });
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            403
        );
        let (hold, error, chip, _) = shown(&rig, &rig.indexers).await;
        assert_eq!(hold, Some(Hold::Auth));
        assert_eq!(error, "The API key was refused.");
        assert_eq!(chip, "Key refused");
        let kind: String = rig
            .db()
            .query_row(
                "SELECT hold_kind FROM indexer_state WHERE indexer_id = 3",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "auth");
        let again = restarted(&rig).await;
        assert_eq!(
            shown(&rig, &again).await.0,
            None,
            "a restart cannot tell whether the key was changed meanwhile"
        );
    }

    #[tokio::test]
    async fn a_backoff_an_edit_lifted_stays_lifted_across_a_restart() {
        let rig = rig("").await;
        rig.indexer.set_faults(down());
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            502
        );
        let mut file = ConfigFile::open(
            rig.dir.path().join("config.toml"),
            Env::fixed(Some(rig.dir.path().to_owned()), None, None),
        )
        .unwrap();
        file.edit(|document| {
            document["indexer"][0]["additional_parameters"] =
                fusenet_config::toml_edit::value("&edited=1");
        })
        .unwrap();
        rig.live.apply(&file).unwrap();
        rig.indexer.set_faults(IndexerFaults::default());
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            200,
            "the edit lifted the backoff"
        );
        let again = restarted(&rig).await;
        assert_eq!(shown(&rig, &again).await.0, None, "the lift was kept");
        assert_eq!(
            rig.count("SELECT failures FROM indexer_state WHERE indexer_id = 3"),
            0
        );
    }
}

mod limits {
    use super::*;

    #[tokio::test]
    async fn a_query_limit_per_hour_refuses_the_next_request_until_the_first_leaves_the_window() {
        let rig = rig("query_limit = 2\nlimits_unit = \"hour\"").await;
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            200
        );
        rig.clock.advance(100);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5010")]).await.status,
            200
        );
        let refused = rig.feed(&[("t", "tvsearch"), ("cat", "5020")]).await;
        assert_eq!(refused.status, 429, "{}", refused.text());
        assert!(refused.text().contains("Request limit reached"));
        assert_eq!(Rig::retry_after(&refused), HOUR - 100);
        let seen = rig.requests_seen();
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            200,
            "a cache hit costs the indexer nothing, so the limit does not apply"
        );
        assert_eq!(rig.requests_seen(), seen);
        rig.clock.advance(HOUR - 100);
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5020")]).await.status,
            200
        );
    }

    #[tokio::test]
    async fn a_grab_limit_counts_each_download_from_the_indexer_and_no_repeat() {
        let rig = rig("grab_limit = 1\nlimits_unit = \"day\"").await;
        let tokens = rig.tokens().await;
        assert_eq!(rig.download(&tokens[0]).await.status, 200);
        assert_eq!(
            rig.download(&tokens[0]).await.status,
            200,
            "a repeat is free"
        );
        let refused = rig.download(&tokens[1]).await;
        assert_eq!(refused.status, 429, "{}", refused.text());
        assert!(Rig::retry_after(&refused) > DAY - 60);
        assert_eq!(rig.downloads_seen(), 1);
        rig.clock.advance(DAY);
        assert_eq!(rig.download(&tokens[1]).await.status, 200);
        assert_eq!(rig.downloads_seen(), 2);
    }

    #[tokio::test]
    async fn the_counts_survive_a_restart_of_the_client() {
        let rig = rig("query_limit = 1").await;
        assert_eq!(
            rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await.status,
            200
        );
        let again = Indexers::open(rig.store.clone(), Arc::clone(&rig.live), rig.clock.clone())
            .await
            .unwrap();
        let snap = rig.live.snapshot();
        let links = Links {
            base: "http://fusenet.test".into(),
            feed_key: rig.feed_key.clone(),
        };
        let answer = again
            .feed(FeedCall {
                snap: &snap,
                id: 3,
                params: vec![("t", "tvsearch"), ("cat", "5010")],
                links: &links,
                who: Who::default(),
            })
            .await;
        assert_eq!(answer.status, 429, "{}", answer.text());
    }
}

mod cache_and_links {
    use super::*;

    #[tokio::test]
    async fn a_download_is_kept_for_24_hours_and_fetched_again_after() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        let first = rig.download(&tokens[0]).await;
        assert_eq!(first.status, 200);
        assert_eq!(first.body, rig.nzb);
        rig.clock.advance(DAY - 60);
        assert_eq!(rig.download(&tokens[0]).await.body, rig.nzb);
        assert_eq!(
            rig.downloads_seen(),
            1,
            "23 hours 59 minutes on, still the first copy"
        );
        rig.clock.advance(120);
        assert_eq!(rig.download(&tokens[0]).await.status, 200);
        assert_eq!(
            rig.downloads_seen(),
            2,
            "a day on, the indexer is asked again"
        );
        let from_cache: Vec<i64> = rig
            .db()
            .prepare("SELECT from_cache FROM grab ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(from_cache, [0, 1, 0]);
    }

    #[tokio::test]
    async fn a_link_is_good_for_30_days_and_then_410() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        rig.clock.advance(29 * DAY);
        assert_eq!(rig.download(&tokens[0]).await.status, 200, "29 days on");
        rig.clock.advance(2 * DAY);
        let expired = rig.download(&tokens[0]).await;
        assert_eq!(expired.status, 410, "{}", expired.text());
        assert!(expired.text().contains("code=\"300\""));
        let renewed = rig.tokens().await;
        assert_eq!(
            rig.download(&renewed[0]).await.status,
            200,
            "a new feed has new links"
        );
    }

    #[tokio::test]
    async fn a_release_that_is_gone_is_410_even_for_a_token_that_verifies() {
        let rig = rig("").await;
        rig.tokens().await;
        let secret = rig.store.meta(MetaKey::LinkSecret).await.unwrap().unwrap();
        let secret = LinkSecret::from_bytes(&secret).unwrap();
        let issued = u32::try_from(T::now().secs()).unwrap();
        let forged_for_nothing = sign(&secret, 3, 99_999, issued);
        assert_eq!(rig.download(&forged_for_nothing).await.status, 410);
        let for_another_indexer = sign(&secret, 4, 1, issued);
        assert_eq!(rig.download(&for_another_indexer).await.status, 404);
    }

    #[tokio::test]
    async fn the_caps_are_asked_for_again_after_a_day() {
        let rig = rig("").await;
        rig.feed(&[("t", "caps")]).await;
        rig.clock.advance(DAY - 1);
        rig.feed(&[("t", "caps")]).await;
        let asked = |rig: &Rig| {
            rig.indexer
                .requests()
                .iter()
                .filter(|seen| seen.kind == fusenet_testserver::SeenKind::Caps)
                .count()
        };
        assert_eq!(asked(&rig), 1);
        rig.clock.advance(2);
        rig.feed(&[("t", "caps")]).await;
        assert_eq!(asked(&rig), 2);
        rig.indexer.set_faults(down());
        rig.clock.advance(DAY + 1);
        let served = rig.feed(&[("t", "caps")]).await;
        assert_eq!(served.status, 200, "old caps are better than none");
    }
}

mod prune {
    use super::*;

    #[tokio::test]
    async fn an_nzb_that_was_grabbed_and_never_added_is_gone_a_day_later() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        assert_eq!(rig.download(&tokens[0]).await.status, 200);
        let content = JobId::from_nzb_bytes(&rig.nzb).to_string();
        assert_eq!(rig.nzb_files(), [format!("{content}.nzb")]);
        rig.indexers.prune().await.unwrap();
        assert_eq!(rig.nzb_files().len(), 1, "the grab is minutes old");
        rig.clock.advance(DAY - 60);
        rig.indexers.prune().await.unwrap();
        assert_eq!(rig.nzb_files().len(), 1, "23 hours 59 minutes on");
        rig.clock.advance(120);
        let pruned = rig.indexers.prune().await.unwrap();
        assert_eq!(pruned.nzb_files, 1);
        assert_eq!(
            rig.nzb_files(),
            Vec::<String>::new(),
            "a day on, the file is gone"
        );
        let again = rig.download(&tokens[0]).await;
        assert_eq!(
            (again.status, again.body),
            (200, rig.nzb.clone()),
            "and a link still fetches it"
        );
    }

    #[tokio::test]
    async fn an_nzb_a_job_needs_stays_however_old() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        let nzb = rig.download(&tokens[0]).await.body;
        let queued = add_job(&rig, &nzb).await;
        rig.clock.advance(5 * DAY);
        rig.indexers.prune().await.unwrap();
        assert_eq!(rig.nzb_files().len(), 1, "a waiting job has it");
        rig.store.delete_queued(&[queued]).await.unwrap();
        rig.indexers.prune().await.unwrap();
        assert!(rig.nzb_files().is_empty(), "nothing needs it now");
    }

    #[tokio::test]
    async fn a_file_that_no_row_and_no_grab_knows_is_removed_and_a_stranger_is_left() {
        let rig = rig("").await;
        let staged = rig.store.stage(rig.nzb.clone()).await.unwrap();
        // A crash between the rename and the commit leaves a published file with no row.
        let leftover = rig.store.nzb_path(&staged.content());
        std::fs::rename(
            rig.dir
                .path()
                .join("nzb/tmp")
                .read_dir()
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
            &leftover,
        )
        .unwrap();
        std::mem::forget(staged);
        let stranger = rig.dir.path().join("nzb/notes.txt");
        std::fs::write(&stranger, "mine").unwrap();
        let pruned = rig.indexers.prune().await.unwrap();
        assert_eq!(pruned.nzb_files, 1);
        assert!(!leftover.exists());
        assert!(
            stranger.exists(),
            "only files named like an NZB's content are the prune's"
        );
    }

    #[tokio::test]
    async fn old_releases_events_and_warnings_go_and_the_ones_in_use_stay() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        let nzb = rig.download(&tokens[0]).await.body;
        let job = add_job(&rig, &nzb).await;
        let release = rig.count("SELECT id FROM release WHERE guid = 'tvdb81189s1e1'");
        rig.store
            .link_release(
                &job,
                fusenet_server::domain::ReleaseLink {
                    id: Some(release),
                    indexer: "Fake".into(),
                    title: "Show.S01E01".into(),
                },
            )
            .await
            .unwrap();
        for n in 0..1200 {
            rig.store
                .add_warning(T::from_secs(n), "test", "w")
                .await
                .unwrap();
        }
        rig.clock.advance(100 * DAY);
        let pruned = rig.indexers.prune().await.unwrap();
        assert_eq!(pruned.releases, 4, "five were served and one has a job");
        assert_eq!(rig.count("SELECT COUNT(*) FROM release"), 1);
        assert_eq!(
            rig.count("SELECT COUNT(*) FROM indexer_event"),
            0,
            "all older than 90 days"
        );
        assert_eq!(rig.count("SELECT COUNT(*) FROM warning"), 1000);
        assert_eq!(pruned.warnings, 200);
        assert_eq!(
            rig.count("SELECT COUNT(*) FROM grab"),
            0,
            "all older than 90 days"
        );
    }

    #[tokio::test]
    async fn the_prune_waits_for_the_adds_of_its_batch() {
        let rig = rig("").await;
        for n in 0..24u8 {
            let source = ArticleSource::Files {
                files: vec![(format!("a{n}.bin"), vec![n; 2000])],
                part_size: 1000,
            };
            let staged = rig
                .store
                .stage(source.nzb("news.test").into_bytes())
                .await
                .unwrap();
            // Both commands are sent before the writer wakes, so they share its next batch, the
            // prune first: the add's file is published by then and its row is not yet written.
            let (pruned, added) = tokio::join!(
                rig.store.prune(rig.clock.now()),
                new_job(&rig.store, staged)
            );
            pruned.unwrap();
            added.unwrap();
        }
        assert_eq!(
            rig.nzb_files().len(),
            24,
            "no add lost its file to a prune of the same batch"
        );
    }

    async fn add_job(rig: &Rig, nzb: &[u8]) -> fusenet_server::domain::NzoId {
        add_job_to(&rig.store, nzb).await
    }

    async fn add_job_to(store: &Store, nzb: &[u8]) -> fusenet_server::domain::NzoId {
        let staged = store.stage(nzb.to_vec()).await.unwrap();
        new_job(store, staged).await.unwrap()
    }

    async fn new_job(
        store: &Store,
        staged: fusenet_server::store::StagedNzb,
    ) -> Result<fusenet_server::domain::NzoId, fusenet_server::store::StoreError> {
        use fusenet_server::domain::{CategoryName, NzoId, Pp, Priority, Source, Target};
        use fusenet_server::store::NewJob;
        let id = NzoId::generate().unwrap();
        store
            .add_job(NewJob {
                nzo_id: id.clone(),
                name: "job".into(),
                category: CategoryName::new("*").unwrap(),
                priority: Priority::Normal,
                pp: Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                source: Source::Upload {
                    file_name: "a.nzb".into(),
                },
                target: Target {
                    output_dir: "/tmp/out".into(),
                    folder: format!("job-{id}"),
                },
                bytes_total: 3000,
                files_total: 1,
                added: Timestamp::from_secs(1),
                nzb: staged,
                dupes: fusenet_config::NoDupes::Off,
            })
            .await?;
        Ok(id)
    }
}

mod memory_and_ids {
    use super::*;

    #[tokio::test]
    async fn a_burst_of_distinct_searches_keeps_the_response_cache_under_8_mib() {
        let rig = rig_of("", 100).await;
        let mut peak = 0;
        for year in 1900..2100u32 {
            let year = year.to_string();
            let answer = rig
                .feed(&[("t", "tvsearch"), ("cat", "5000"), ("year", &year)])
                .await;
            assert_eq!(answer.status, 200, "{}", answer.text());
            peak = peak.max(rig.indexers.cached_bytes().responses);
        }
        assert!(peak > 1 << 20, "the pages were cached at all: {peak}");
        assert!(peak <= 8 << 20, "the cache held {peak} bytes");
        assert!(rig.requests_seen() > 150);
    }

    /// A page is no use once it is too old to be served, and a server that is asked nothing more
    /// would hold a burst's 16 MiB until it stops.
    #[tokio::test]
    async fn what_the_caches_may_serve_no_more_is_gone_with_the_next_answer_or_the_next_prune() {
        let rig = rig_of("", 100).await;
        let ask = async |year: &str| {
            let query = [("t", "tvsearch"), ("cat", "5000"), ("year", year)];
            assert_eq!(rig.feed(&query).await.status, 200);
            rig.indexers.cached_bytes().responses
        };
        let one = ask("1900").await;
        let mut held = 0;
        for year in 1901..1910u32 {
            held = ask(&year.to_string()).await;
        }
        assert!(held > 9 * one, "ten pages of {one} bytes are {held}");
        rig.clock.advance(300);
        let left = ask("1950").await;
        assert!(left < 2 * one, "one page of {one} bytes is {left}");
        rig.clock.advance(300);
        rig.indexers.prune().await.unwrap();
        assert_eq!(rig.indexers.cached_bytes(), CachedBytes::default());
    }

    #[tokio::test]
    async fn an_id_that_was_used_is_not_given_to_another_indexer_after_its_indexer_is_gone() {
        let dir = TempDir::new("indexers-ids");
        let table = |id: u16| {
            format!(
                "[[indexer]]\nid = {id}\nname = \"I{id}\"\nurl = \"http://127.0.0.1:9\"\napi_key = \"{KEY}\"\n"
            )
        };
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let both = format!(
            "[web]\nlisten = \"127.0.0.1:7272\"\n{}{}{}",
            table(1),
            table(2),
            table(3)
        );
        let mut file =
            ConfigFile::create(dir.path().join("config.toml"), env.clone(), &both).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(crate::common::lock(dir.path())).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let indexers = Indexers::open(store.clone(), Arc::clone(&live), Clock::system())
            .await
            .unwrap();
        let stored = store.meta(MetaKey::IndexerIdsUsed).await.unwrap().unwrap();
        assert_eq!(stored, b"[1,2,3]");
        assert_eq!(indexers.next_free_id().map(|id| id.get()), Some(4));

        let other = TempDir::new("indexers-ids-after");
        let mut after = ConfigFile::create(
            other.path().join("config.toml"),
            Env::fixed(Some(other.path().to_owned()), None, None),
            &format!("[web]\nlisten = \"127.0.0.1:7272\"\n{}", table(1)),
        )
        .unwrap();
        after.ensure_keys().unwrap();
        live.apply(&after).unwrap();
        indexers.remember_ids().await;
        assert_eq!(
            indexers.next_free_id().map(|id| id.get()),
            Some(4),
            "2 and 3 were deleted, and are not given out again"
        );
        let again = Indexers::open(store.clone(), Arc::clone(&live), Clock::system())
            .await
            .unwrap();
        assert_eq!(
            again.next_free_id().map(|id| id.get()),
            Some(4),
            "nor after a restart"
        );
        assert_eq!(
            store.meta(MetaKey::IndexerIdsUsed).await.unwrap().unwrap(),
            b"[1,2,3]"
        );
    }
}

mod hostile_answers {
    use super::*;
    use fusenet_server::indexers::aggregate::AggregateCall;

    fn every_release_on_each_page() -> IndexerFaults {
        IndexerFaults {
            ignore_limit: true,
            ..IndexerFaults::default()
        }
    }

    impl Rig {
        async fn aggregate(&self, query: &[(&str, &str)]) -> Answer {
            let snap = self.live.snapshot();
            let links = Links {
                base: "http://fusenet.test".into(),
                feed_key: self.feed_key.clone(),
            };
            self.indexers
                .aggregate(AggregateCall {
                    snap: &snap,
                    params: query.to_vec(),
                    links: &links,
                    who: Who::default(),
                })
                .await
        }
    }

    fn titles(answer: &Answer) -> Vec<String> {
        assert_eq!(answer.status, 200, "{}", answer.text());
        read_feed(&answer.body)
            .unwrap()
            .items
            .into_iter()
            .map(|item| item.title)
            .collect()
    }

    #[tokio::test]
    async fn a_page_longer_than_was_asked_for_is_cut_before_it_is_kept_or_served() {
        let rig = rig_of("", 500).await;
        rig.indexer.set_faults(every_release_on_each_page());
        let asked = rig
            .feed(&[("t", "tvsearch"), ("cat", "5000"), ("limit", "100")])
            .await;
        assert_eq!(titles(&asked).len(), 100);
        assert_eq!(rig.count("SELECT COUNT(*) FROM release"), 100);
        let defaulted = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!(titles(&defaulted).len(), 100, "the caps' default is 100");
        assert_eq!(rig.count("SELECT COUNT(*) FROM release"), 100);
    }

    #[tokio::test]
    async fn the_aggregate_keeps_one_page_of_an_indexer_that_sends_more_and_pages_on_from_it() {
        let rig = rig_of("", 500).await;
        rig.indexer.set_faults(every_release_on_each_page());
        let first = titles(
            &rig.aggregate(&[("t", "tvsearch"), ("cat", "5000"), ("limit", "100")])
                .await,
        );
        assert_eq!(first.len(), 100);
        assert_eq!(rig.count("SELECT COUNT(*) FROM release"), 100);
        let second = titles(
            &rig.aggregate(&[
                ("t", "tvsearch"),
                ("cat", "5000"),
                ("offset", "100"),
                ("limit", "100"),
            ])
            .await,
        );
        assert_eq!(second.len(), 100);
        assert!(
            second.iter().all(|title| !first.contains(title)),
            "the second page follows the first"
        );
        assert_eq!(rig.count("SELECT COUNT(*) FROM release"), 200);
    }
}

mod cache_keys {
    use super::*;
    use fusenet_server::indexers::aggregate::AggregateCall;

    #[tokio::test]
    async fn the_aggregate_cache_counts_the_keys_a_feed_key_holder_chooses() {
        let rig = rig("").await;
        let snap = rig.live.snapshot();
        let links = Links {
            base: "http://fusenet.test".into(),
            feed_key: rig.feed_key.clone(),
        };
        let genre = "!".repeat(60_000);
        for n in 0..100 {
            let genre = format!("{genre}{n}");
            let answer = rig
                .indexers
                .aggregate(AggregateCall {
                    snap: &snap,
                    params: vec![("t", "music"), ("tvdbid", "1"), ("genre", &genre)],
                    links: &links,
                    who: Who::default(),
                })
                .await;
            assert_eq!(answer.status, 200, "{}", answer.text());
        }
        let searched = rig
            .indexer
            .requests()
            .iter()
            .filter(|seen| matches!(seen.kind, fusenet_testserver::SeenKind::Search(_)))
            .count();
        assert_eq!(searched, 0, "no request was for the indexer");
        let held = rig.indexers.cached_bytes().searches;
        assert!(
            held >= 4 << 20,
            "100 keys of 180 kB fill the cache, which counts {held} bytes"
        );
        assert!(held <= 8 << 20, "the cache holds {held} bytes");
    }
}

mod reported_limits {
    use super::*;
    use fusenet_newznab::ApiLimits;

    #[tokio::test]
    async fn a_test_lifts_a_limit_the_indexer_reported() {
        let rig = rig("").await;
        rig.indexer.set_faults(IndexerFaults {
            api_limits: Some(ApiLimits {
                api_current: Some(1),
                api_max: Some(1),
                api_oldest: Some(253_402_214_400),
                ..ApiLimits::default()
            }),
            ..IndexerFaults::default()
        });
        let first = rig.feed(&[("t", "tvsearch"), ("cat", "5000")]).await;
        assert_eq!(first.status, 200, "{}", first.text());
        let held = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!(held.status, 429, "{}", held.text());
        rig.indexer.set_faults(IndexerFaults::default());
        let snap = rig.live.snapshot();
        rig.indexers.test(&snap, 3, &Who::default()).await.unwrap();
        let asked = rig.requests_seen();
        let after = rig.feed(&[("t", "tvsearch"), ("cat", "5040")]).await;
        assert_eq!(after.status, 200, "{}", after.text());
        assert_eq!(
            rig.requests_seen(),
            asked + 1,
            "the search reached the indexer"
        );
    }
}

mod one_fetch_per_release {
    use super::*;
    use crate::common::poll_once;
    use fusenet_server::domain::GrabOrigin;
    use fusenet_testserver::{SeenKind, Takedown};
    use std::time::Duration;

    #[tokio::test]
    async fn a_grab_of_a_release_being_fetched_waits_for_that_fetch_and_is_served_its_nzb() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        let release = rig
            .store
            .release_by_guid(3, "tvdb81189s1e1")
            .await
            .unwrap()
            .unwrap();
        rig.indexer.set_faults(IndexerFaults {
            hold_download: true,
            ..IndexerFaults::default()
        });
        let first = {
            let (indexers, live, token) = (
                rig.indexers.clone(),
                Arc::clone(&rig.live),
                tokens[0].clone(),
            );
            tokio::spawn(async move {
                let snap = live.snapshot();
                indexers
                    .download(DownloadCall {
                        snap: &snap,
                        id: 3,
                        link: Some(&token),
                        presented: Presented::Key(KeyLevel::Feed),
                        who: Who::default(),
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(90), async {
            while rig.downloads_seen() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the first grab reached the indexer");
        let snap = rig.live.snapshot();
        let who = Who::default();
        let mut second = Box::pin(rig.indexers.take(&snap, &release, &who, GrabOrigin::Ui));
        assert!(poll_once(&mut second).await.is_pending());
        rig.indexer.set_faults(IndexerFaults::default());
        let first = first.await.unwrap();
        assert_eq!(first.status, 200, "{}", first.text());
        let second = second.await.unwrap();
        assert_eq!(rig.downloads_seen(), 1, "one fetch for both grabs");
        assert_eq!(first.body, rig.nzb);
        assert_eq!(second.bytes, rig.nzb);
    }

    /// A grab waits its turn behind a fetch of the same release. Meanwhile the indexer moves to
    /// another address with another key, and a search there lists the same release, which moves
    /// its row. The waiting grab reads the row again: it must not send the old address's key to
    /// the new one.
    #[tokio::test]
    async fn a_grab_that_waited_while_its_indexer_moved_sends_its_key_to_no_other_address() {
        const NEW_KEY: &str = "newkey-fedcba9876543210fedcba9876543210";
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        let release = rig
            .store
            .release_by_guid(3, "tvdb81189s1e1")
            .await
            .unwrap()
            .unwrap();
        let moved_to = IndexerServer::start(IndexerConfig::new(
            NEW_KEY,
            dated_episodes("Show", 81189, 5, 1_700_000_000, 3600, &rig.nzb),
        ))
        .await
        .unwrap();
        rig.indexer.set_faults(IndexerFaults {
            hold_download: true,
            ..IndexerFaults::default()
        });
        let first = {
            let (indexers, live, token) = (
                rig.indexers.clone(),
                Arc::clone(&rig.live),
                tokens[0].clone(),
            );
            tokio::spawn(async move {
                let snap = live.snapshot();
                indexers
                    .download(DownloadCall {
                        snap: &snap,
                        id: 3,
                        link: Some(&token),
                        presented: Presented::Key(KeyLevel::Feed),
                        who: Who::default(),
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(90), async {
            while rig.downloads_seen() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the first grab reached the indexer");
        let before = rig.live.snapshot();
        let who = Who::default();
        let mut second = Box::pin(rig.indexers.take(&before, &release, &who, GrabOrigin::Ui));
        assert!(poll_once(&mut second).await.is_pending());

        let mut file = ConfigFile::open(
            rig.dir.path().join("config.toml"),
            Env::fixed(Some(rig.dir.path().to_owned()), None, None),
        )
        .unwrap();
        let url = moved_to.url();
        file.edit(|document| {
            let indexer = &mut document["indexer"][0];
            indexer["url"] = fusenet_config::toml_edit::value(url);
            indexer["api_key"] = fusenet_config::toml_edit::value(NEW_KEY);
        })
        .unwrap();
        rig.live.apply(&file).unwrap();
        let listed = rig
            .feed(&[("t", "tvsearch"), ("cat", "5000"), ("q", "Show")])
            .await;
        assert_eq!(listed.status, 200, "{}", listed.text());
        assert!(
            moved_to
                .requests()
                .iter()
                .any(|seen| matches!(seen.kind, SeenKind::Search(_))),
            "the search reached the new address"
        );
        let row = rig.store.release_by_id(release.id).await.unwrap().unwrap();
        assert!(
            row.upstream_url.starts_with(&moved_to.url()),
            "{}",
            row.upstream_url
        );

        rig.indexer.set_faults(IndexerFaults {
            takedowns: [("tvdb81189s1e1".to_owned(), Takedown::Gone)].into(),
            ..IndexerFaults::default()
        });
        let first = first.await.unwrap();
        assert_ne!(first.status, 200, "{}", first.text());
        let second = second.await;
        assert!(second.is_err(), "the waiting grab is refused");

        let downloads = |indexer: &IndexerServer| -> Vec<String> {
            indexer
                .requests()
                .into_iter()
                .filter(|seen| matches!(seen.kind, SeenKind::Download { .. }))
                .map(|seen| format!("{}?{}", seen.path, seen.query))
                .collect()
        };
        let old = downloads(&rig.indexer);
        assert_eq!(old.len(), 1, "{old:?}");
        assert!(old[0].contains(KEY) && !old[0].contains(NEW_KEY), "{old:?}");
        let new = downloads(&moved_to);
        assert!(new.is_empty(), "the new address got {new:?}");
        assert!(
            moved_to
                .requests()
                .iter()
                .all(|seen| !seen.path.contains(KEY) && !seen.query.contains(KEY)),
            "the old key reached the new address"
        );
    }
}

mod grab_rows {
    use super::*;

    #[tokio::test]
    async fn grabs_go_after_90_days_and_the_count_of_grabs_served_keeps_them() {
        let rig = rig("").await;
        let tokens = rig.tokens().await;
        for _ in 0..3 {
            let answer = rig.download(&tokens[0]).await;
            assert_eq!(answer.status, 200, "{}", answer.text());
        }
        rig.clock.advance(89 * DAY);
        let recent = rig.tokens().await;
        let answer = rig.download(&recent[1]).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        rig.clock.advance(2 * DAY);
        rig.indexers.prune().await.unwrap();
        assert_eq!(
            rig.count("SELECT COUNT(*) FROM grab"),
            1,
            "the three grabs of 91 days ago went, the one of 2 days ago stayed"
        );
        assert_eq!(rig.store.scrape().await.unwrap().grabs, [(3, 4)]);
    }
}
