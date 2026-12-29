//! Notifications: what is written down with the commit that made it happen, what it becomes for
//! which destination, and what a crash leaves (`docs/features/plan.md`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::add::Wanted;
use fusenet_server::domain::notice::Event;
use fusenet_server::domain::{EpisodeState, FailKind, NzoId, SeriesId, Timestamp};
use fusenet_server::store::{ClaimedMessage, Store};
use fusenet_testserver::FakeShow;

use crate::common::{self, TempDir};
use crate::notify_kit::{Phone, SITE, TOKEN, USER, destination, said};
use crate::series_kit::OFFICE;
use crate::series_watch_kit::{DAY, Spec, pack};

const TVDB: u32 = 73_244;

/// Three destinations: one that wants what is on by default, one that is told of finished
/// downloads alone, and one that is off.
fn destinations() -> String {
    [
        destination("Phone", ""),
        destination("Log", "events = [\"finished\"]\ndevice = \"log\""),
        destination(
            "Off",
            "enabled = false\nevents = [\"episode\", \"finished\"]",
        ),
    ]
    .concat()
}

const PACK: &str = "The.Office.S01.1080p.WEB.h264-GRP";

fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}

fn job(n: u32) -> NzoId {
    common::nzo(n)
}

fn finished(n: u32) -> Event {
    Event::download_finished(&job(n), &format!("Job {n}"))
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn wait(_tries: u32) -> i64 {
    60
}

/// Every event that waits is made a message to each of `to`, joined.
async fn route(store: &Store, to: &[&str], now: i64) {
    for topic in store.notice_topics().await.unwrap() {
        let ids = topic.waiting.iter().map(|event| event.id).collect();
        let events = topic.waiting.into_iter().map(|waiting| waiting.event);
        let told = events.reduce(Event::join);
        assert!(
            store
                .route_notices(ids, told, names(to), at(now))
                .await
                .unwrap()
        );
    }
}

async fn claim(store: &Store, to: &[&str], now: i64) -> Option<ClaimedMessage> {
    store
        .claim_message(names(to), at(now), 3, wait)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_season_pack_is_one_message_to_each_destination_that_wants_episodes() {
    let files = [
        ("The.Office.S01E01.1080p.WEB.h264-GRP.mkv", 60_000),
        ("The.Office.S01E02.1080p.WEB.h264-GRP.mkv", 70_000),
    ];
    let receiver = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let routes = format!(
        r#"{}
[[notify]]
name = "TV library"
kind = "plex"
server_url = "{}"
section = 4
plex_token = "private-token"
events = ["episode"]
"#,
        destinations(),
        receiver.url()
    );
    let mut phone = Phone::start(Spec::new(&files), &routes).await;
    let w = &mut phone.world;
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .tvdb(TVDB)
        .episode(1, 1, "Pilot", Some(w.now() - 30 * DAY))
        .episode(1, 2, "Diversity Day", Some(w.now() - 23 * DAY));
    w.tvmaze.set_shows(vec![show]);
    w.indexer
        .set_releases(vec![pack(PACK, Some(TVDB), 1, w.nzb_all())]);
    let id = w.add_all(OFFICE).await;
    w.step().await;
    let grab = w.live_grabs().await.remove(0).nzo_id;
    w.completed(&grab).await;
    w.step().await;
    assert!(matches!(w.state(id, 1, 1).await, EpisodeState::Have(_)));

    let topics = w.store.notice_topics().await.unwrap();
    assert_eq!(topics.len(), 1, "the job of a show is no finished download");
    let told = topics[0].waiting[0].event.told();
    assert_eq!(
        (told.title.as_str(), told.body.as_str()),
        ("The Office", "2 episodes of season 1 are ready")
    );

    let landed = w.now();
    phone.step().await;
    assert_eq!(phone.asked(), 0, "the next episode may be seconds away");
    phone.told().await;
    phone.step().await;
    let refreshes = receiver.calls();
    assert_eq!(refreshes.len(), 1, "one refresh for both filed episodes");
    assert_eq!(refreshes[0].path, "/library/sections/4/refresh");
    let messages = phone.messages();
    assert_eq!(messages.len(), 1, "one message, to the one that wants it");
    assert_eq!(
        said(&messages[0]),
        ("The Office", "2 episodes of season 1 are ready")
    );
    let link = format!("{SITE}/series/{}", id.get());
    let field = |name| messages[0].field(name);
    assert_eq!(field("url"), Some(link.as_str()));
    assert_eq!(field("timestamp"), Some(landed.to_string().as_str()));
    assert_eq!((field("user"), field("token")), (Some(USER), Some(TOKEN)));
    assert_eq!((field("device"), field("sound")), (None, None));
    assert_eq!(
        phone.pushover.requests(),
        ["/1/messages.json"],
        "no key is in the address"
    );
    let topics = phone.world.store.notice_topics().await.unwrap();
    let mut left = topics.iter().flat_map(|topic| &topic.waiting);
    assert!(left.all(|waiting| matches!(waiting.event, Event::Works { .. })));
    assert_eq!((phone.waiting().await, phone.trouble().await), (0, vec![]));
}

#[tokio::test]
async fn a_download_nobody_watches_for_is_told_of_when_it_finishes_and_when_it_fails() {
    let files = [("Some.Film.2020.1080p.WEB.h264-GRP.mkv", 60_000)];
    let mut phone = Phone::start(Spec::new(&files), &destinations()).await;
    let w = &phone.world;
    let snap = w.app.snapshot();
    let add = |name: &'static str| {
        let snap = &snap;
        async move {
            let upload = w.dir.path().join(format!("{name}.nzb"));
            std::fs::write(&upload, w.nzb_all()).unwrap();
            let file_name = format!("{name}.nzb");
            let wanted = Wanted::default();
            let added = w.app.adder().file(snap, &upload, &file_name, &wanted);
            added.await.unwrap()
        }
    };
    let good = add("Good").await;
    w.completed(&good).await;
    w.lose(0);
    let bad = add("Bad").await;
    w.failed(&bad).await;
    let topics = w.store.notice_topics().await.unwrap();
    let events: Vec<Event> = topics
        .iter()
        .flat_map(|topic| topic.waiting.iter().map(|waiting| waiting.event.clone()))
        .collect();
    assert_eq!(
        events,
        [
            Event::download_finished(&good, "Good"),
            Event::download_failed(&bad, "Bad", FailKind::Incomplete),
        ]
    );
    phone.told().await;
    let messages = phone.messages();
    let to_log = |device| {
        let to = messages.iter().filter(move |m| m.field("device") == device);
        to.map(said).collect::<Vec<_>>()
    };
    assert_eq!(to_log(Some("log")), [("A download finished", "Good")]);
    assert_eq!(
        to_log(None),
        [("A download failed", "Bad: Missing articles")]
    );
    assert_eq!(messages.len(), 2);
}

#[tokio::test]
async fn an_event_is_routed_once_and_the_last_one_told_is_remembered() {
    let dir = TempDir::new("notices-once");
    let store = Store::open(common::lock(dir.path())).unwrap();
    store.add_notice(finished(1), at(100)).await.unwrap();
    store.add_notice(finished(2), at(110)).await.unwrap();
    let topics = store.notice_topics().await.unwrap();
    assert_eq!(topics.len(), 1);
    assert_eq!(topics[0].waiting.len(), 2);
    assert_eq!(topics[0].told, None);
    let ids: Vec<i64> = topics[0].waiting.iter().map(|event| event.id).collect();
    let both = finished(1).join(finished(2));
    let route =
        || store.route_notices(ids.clone(), Some(both.clone()), names(&["A", "B"]), at(150));
    assert!(route().await.unwrap());
    assert!(
        !route().await.unwrap(),
        "a step that runs again makes no second message"
    );
    let waiting = store.waiting_messages().await.unwrap();
    assert_eq!((waiting["A"], waiting["B"]), (1, 1));
    store.add_notice(finished(3), at(200)).await.unwrap();
    let again = store.notice_topics().await.unwrap();
    assert_eq!(again[0].waiting.len(), 1);
    assert_eq!(again[0].told, Some((at(150), both)));
}

#[tokio::test]
async fn a_try_is_counted_before_it_is_made_so_a_crash_sends_a_message_only_so_often() {
    let dir = TempDir::new("notices-tries");
    let store = Store::open(common::lock(dir.path())).unwrap();
    store.add_notice(finished(1), at(100)).await.unwrap();
    route(&store, &["A"], 150).await;
    let first = claim(&store, &["A"], 150).await.unwrap();
    assert_eq!((first.tries, first.destination.as_str()), (1, "A"));
    assert_eq!((first.event, first.at), (finished(1), at(100)));
    // The process stops here, and what became of the send is not known.
    store.shutdown().await.unwrap();
    drop(store);
    let store = Store::open(common::lock(dir.path())).unwrap();
    assert_eq!(
        claim(&store, &["A"], 209).await,
        None,
        "not before its time"
    );
    for tries in 2..=3 {
        let now = 150 + 60 * i64::from(tries - 1);
        assert_eq!(claim(&store, &["A"], now).await.unwrap().tries, tries);
    }
    assert_eq!(claim(&store, &["A"], 10_000).await, None, "three tries");
    assert!(store.waiting_messages().await.unwrap().is_empty());
    let unreached = store
        .unreached_destinations(names(&["A", "B"]))
        .await
        .unwrap();
    assert_eq!(unreached["A"], "fusenet stopped while it was sent.");
}

#[tokio::test]
async fn a_destination_is_in_trouble_from_a_message_given_up_until_the_next_that_arrives() {
    let dir = TempDir::new("notices-trouble");
    let store = Store::open(common::lock(dir.path())).unwrap();
    for n in 1..=2 {
        store.add_notice(finished(n), at(100)).await.unwrap();
        route(&store, &["A", "B"], 150).await;
    }
    let one = claim(&store, &["A"], 150).await.unwrap();
    assert_eq!(one.destination, "A", "B is not reached now");
    let why = Some("The user key is not valid.".to_owned());
    store.end_message(one.id, at(151), why).await.unwrap();
    let unreached = store
        .unreached_destinations(names(&["A", "B"]))
        .await
        .unwrap();
    assert_eq!(unreached.len(), 1);
    assert_eq!(unreached["A"], "The user key is not valid.");
    let two = claim(&store, &["A"], 152).await.unwrap();
    store.end_message(two.id, at(153), None).await.unwrap();
    assert!(
        store
            .unreached_destinations(names(&["A", "B"]))
            .await
            .unwrap()
            .is_empty()
    );
    store.forget_messages(names(&["A"]), at(0)).await.unwrap();
    assert!(
        store.waiting_messages().await.unwrap().is_empty(),
        "B was removed"
    );
}

#[tokio::test]
async fn trouble_is_forgotten_for_the_destination_that_was_mended_and_no_other() {
    let dir = TempDir::new("notices-mended");
    let store = Store::open(common::lock(dir.path())).unwrap();
    store.add_notice(finished(1), at(100)).await.unwrap();
    route(&store, &["A", "B"], 150).await;
    for _ in 0..2 {
        let message = claim(&store, &["A", "B"], 150).await.unwrap();
        let why = Some("No.".to_owned());
        store.end_message(message.id, at(151), why).await.unwrap();
    }
    store.forget_trouble("A".to_owned()).await.unwrap();
    let unreached = store
        .unreached_destinations(names(&["A", "B"]))
        .await
        .unwrap();
    assert_eq!(unreached.into_keys().collect::<Vec<_>>(), ["B"]);
}

#[tokio::test]
async fn what_was_dealt_with_a_month_ago_goes_and_the_last_told_of_a_topic_stays() {
    let dir = TempDir::new("notices-prune");
    let store = Store::open(common::lock(dir.path())).unwrap();
    let ready = |n: i64| {
        Event::episodes_ready(
            SeriesId::new(1),
            "Show",
            [(
                fusenet_server::domain::EpisodeId::new(n),
                1,
                1,
                "One".to_owned(),
            )],
        )
    };
    for n in 1..=2 {
        store.add_notice(ready(n), at(100)).await.unwrap();
        route(&store, &["A"], 150).await;
        let message = claim(&store, &["A"], 150).await.unwrap();
        store.end_message(message.id, at(160), None).await.unwrap();
    }
    store.prune_notices(at(160 + 31 * DAY)).await.unwrap();
    store.add_notice(ready(3), at(200)).await.unwrap();
    let topics = store.notice_topics().await.unwrap();
    assert_eq!(topics[0].told, Some((at(150), ready(2))));
    let db = rusqlite::Connection::open(dir.path().join("fusenet.db")).unwrap();
    let count = |table: &str| -> i64 {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    assert_eq!((count("notice_event"), count("notice_message")), (2, 0));
}

#[tokio::test]
async fn providers_route_their_own_payload_and_only_new_media_refreshes_a_library() {
    use fusenet_server::domain::MovieId;
    use fusenet_testserver::NotificationServer;
    let server = NotificationServer::start().await.unwrap();
    let url = server.url();
    let destinations = format!(
        r#"
[[notify]]
name = "Hook"
kind = "webhook"
endpoint = "{url}/webhook/secret"
allow_private = true
events = ["movie","finished"]
[[notify]]
name = "Discord"
kind = "discord"
endpoint = "{url}/discord/hook"
allow_private = true
events = ["movie"]
[[notify]]
name = "Bot"
kind = "telegram"
api_url = "{url}"
bot_token = "11:test-bot"
chat_id = "-111222"
events = ["movie"]
[[notify]]
name = "Plex"
kind = "plex"
server_url = "{url}"
section = 7
plex_token = "secret-token"
events = ["movie"]
"#
    );
    let mut phone = Phone::start(Spec::new(&[("test.mkv", 1000)]), &destinations).await;
    phone
        .happens(Event::movie_ready(MovieId::new(7), "@everyone", Some(2020)))
        .await;
    phone.finishes(3).await;
    phone.told().await;
    let calls = server.calls();
    assert_eq!(calls.len(), 5, "{calls:?}");
    let call = |path: &str| calls.iter().find(|call| call.path == path).unwrap();
    let hook = calls
        .iter()
        .find(|call| call.json["kind"] == "movie")
        .unwrap();
    assert_eq!(hook.path, "/webhook/secret");
    assert_eq!(hook.json["link"], format!("{SITE}/movies/7"));
    assert_eq!(hook.json["action"], "Open movie");
    assert_eq!(hook.method, "POST");
    assert!(calls.iter().any(|call| call.json["kind"] == "finished"));
    let discord = call("/discord/hook");
    assert_eq!(
        discord.json["allowed_mentions"]["parse"],
        serde_json::json!([])
    );
    assert!(
        discord.json["content"]
            .as_str()
            .unwrap()
            .contains("@everyone")
    );
    let bot = call("/bot11:test-bot/sendMessage");
    assert_eq!(bot.json["chat_id"], "-111222");
    for text in [&bot.json["text"], &discord.json["content"]] {
        assert!(
            text.as_str()
                .unwrap()
                .ends_with(&format!("Open movie · {SITE}/movies/7"))
        );
    }
    let plex = call("/library/sections/7/refresh");
    assert_eq!(plex.method, "GET");
    assert_eq!(plex.token.as_deref(), Some("secret-token"));
    assert_eq!(phone.waiting().await, 0);
    assert!(phone.trouble().await.is_empty());
}

#[tokio::test]
async fn a_hook_retries_a_rate_limit_but_never_follows_a_redirect_or_quotes_a_key() {
    use fusenet_testserver::{HttpFaults, NotificationServer};
    let server = NotificationServer::start().await.unwrap();
    let url = server.url();
    let destination = |path: &str| {
        format!(
            "[[notify]]\nname = \"Hook\"\nkind = \"webhook\"\nevents = [\"finished\"]\nendpoint = \"{url}/{path}\"\nallow_private = true\n"
        )
    };
    let mut phone = Phone::start(Spec::new(&[("test.mkv", 1000)]), &destination("key")).await;
    server.set_faults(HttpFaults {
        too_many: 1,
        ..Default::default()
    });
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 1);
    phone.world.advance(600);
    phone.step().await;
    assert_eq!(server.calls().len(), 1);
    phone.tell(&destination("redirect")).await;
    phone.finishes(2).await;
    phone.told().await;
    assert_eq!(server.calls().len(), 2);
    assert_eq!(phone.waiting().await, 0);
    let trouble = phone.trouble().await;
    assert_eq!(trouble.len(), 1);
    assert!(!trouble[0].1.contains(&url));
}

async fn failed_download(phone: &Phone, file: usize, name: &str) -> (NzoId, i64) {
    let w = &phone.world;
    w.lose(file);
    let upload = w.dir.path().join(format!("{name}.nzb"));
    std::fs::write(&upload, w.nzb(file)).unwrap();
    let id = w
        .app
        .adder()
        .file(
            &w.app.snapshot(),
            &upload,
            &format!("{name}.nzb"),
            &Wanted::default(),
        )
        .await
        .unwrap();
    let finished = w.failed(&id).await.finished().unwrap().secs();
    (id, finished)
}

#[tokio::test]
async fn unresolved_alerts_group_failures_and_recheck_after_a_restart() {
    let files = [
        ("One.mkv", 60_000),
        ("Two.mkv", 60_000),
        ("Three.mkv", 60_000),
    ];
    let destinations = [
        destination("Log", "events = [\"failed\"]\ndevice = \"log\""),
        destination("Phone", "events = [\"failed\"]\nunresolved_only = true"),
    ]
    .concat();
    let mut phone = Phone::start(Spec::new(&files), &destinations).await;
    let (id, at) = failed_download(&phone, 0, "One").await;
    failed_download(&phone, 1, "Two").await;
    failed_download(&phone, 2, "Three").await;
    phone.told().await;
    assert_eq!(phone.asked(), 1);
    assert_eq!(phone.messages()[0].field("device"), Some("log"));
    assert_eq!(said(&phone.messages()[0]).0, "3 downloads failed");
    assert!(phone.world.store.dismiss_failure(&id, at).await.unwrap());
    phone.notify = fusenet_server::notify::Notify::new(phone.world.app.clone());
    phone.world.advance(299);
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    phone.world.advance(1);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
    let messages = phone.messages();
    let (title, body) = said(&messages[1]);
    assert_eq!(title, "2 downloads failed");
    assert!(
        body.contains("Two") && body.contains("Three") && !body.contains("One"),
        "{body}"
    );
    assert_eq!(
        body.matches("Missing articles").count(),
        1,
        "one reason for the group"
    );
    assert_eq!(
        messages[1].field("url"),
        Some("https://fusenet.example/system/status#health")
    );
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn unresolved_alerts_drop_a_dismissed_failure_before_a_transport_retry() {
    let files = [("One.mkv", 60_000)];
    let mut phone = Phone::start(
        Spec::new(&files),
        &destination("Phone", "unresolved_only = true"),
    )
    .await;
    let (id, at) = failed_download(&phone, 0, "One").await;
    phone.told().await;
    assert_eq!(phone.asked(), 0);
    phone.faults(fusenet_testserver::HttpFaults {
        error: true,
        ..Default::default()
    });
    phone.world.advance(300);
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    assert_eq!(phone.waiting().await, 1);
    assert!(phone.world.store.dismiss_failure(&id, at).await.unwrap());
    phone.faults(Default::default());
    phone.world.advance(60);
    phone.step().await;
    assert_eq!(phone.asked(), 1, "nothing left to send");
    assert_eq!(phone.waiting().await, 0);
    assert!(phone.trouble().await.is_empty());
}

#[tokio::test]
async fn opting_out_of_failures_during_the_grace_period_cancels_the_queued_alert() {
    let files = [("One.mkv", 60_000)];
    let mut phone = Phone::start(
        Spec::new(&files),
        &destination("Phone", "unresolved_only = true"),
    )
    .await;
    failed_download(&phone, 0, "One").await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 1);
    phone
        .tell(&destination("Phone", "events = [\"movie\"]"))
        .await;
    phone.world.advance(300);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    assert_eq!(phone.waiting().await, 0);
    assert!(phone.trouble().await.is_empty());
}

#[tokio::test]
async fn resolved_failures_leave_the_other_updates_in_the_digest() {
    let mut phone = Phone::start(
        Spec::new(&[("Lost.mkv", 60_000)]),
        &destination(
            "Phone",
            "events = [\"finished\",\"failed\"]\nunresolved_only = true\ndigest_at = \"00:00\"",
        ),
    )
    .await;
    phone
        .world
        .advance(DAY - phone.world.now().rem_euclid(DAY) + 60);
    let (lost, at) = failed_download(&phone, 0, "Lost").await;
    phone.finishes(9).await;
    phone.told().await;
    assert_eq!(
        phone.world.store.waiting_messages().await.unwrap()["Phone"],
        2
    );
    phone.world.advance(300);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    assert!(phone.world.store.dismiss_failure(&lost, at).await.unwrap());
    phone.world.advance(DAY - phone.world.now().rem_euclid(DAY));
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(said(&sent[0]), ("A download finished", "Job 9"));
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_message_with_only_a_destination_name_cannot_be_forwarded_to_its_current_owner() {
    let mut phone = Phone::start(
        Spec::new(&[]),
        &destination("Phone", "events = [\"finished\"]"),
    )
    .await;
    phone.finishes(1).await;
    route(&phone.world.store, &["Phone"], phone.world.now()).await;
    assert_eq!(phone.waiting().await, 1);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    assert_eq!(phone.waiting().await, 0);
}
