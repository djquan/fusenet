//! What the news servers sent, counted by the running binary and read back through the SABnzbd
//! API (M5): `server_stats` per server and per UTC day, and the sizes in the header of `history`
//! (`total_size`, `month_size`, `week_size`, `day_size`). The test server's own byte count is the
//! reference: the sums are what it wrote on the wire, across a job that was suspended and
//! resumed, a job that failed, two servers, and a restart.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_stats::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use fusenet_server::domain::Timestamp;
use fusenet_server::domain::stats::Calendar;
use fusenet_server::http::sab::format::units;
use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::json::Json;
use support::sab::{added, api, upload, urlencode};
use support::serve::{Opts, Req, Serve};
use support::stack::{Make, Stack};
use support::{PASSWORD, PATIENCE, USER, files_source};

fn today() -> String {
    Calendar::of(Timestamp::now()).today
}

async fn stats(stack: &Stack) -> Json {
    stack.call("mode=server_stats").await
}

async fn header(stack: &Stack, field: &str) -> String {
    stack
        .call("mode=history&limit=1")
        .await
        .get("history")
        .get(field)
        .str()
        .to_owned()
}

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(30_000),
        ..Faults::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_counts_the_bytes_and_articles_each_server_sent_by_server_and_day() {
    let stack = Stack::start(
        "stats-one",
        Make {
            files: vec![("a.bin", 300_000)],
            part_size: 50_000,
            ..Make::default()
        },
    )
    .await;
    let quiet = stats(&stack).await;
    let news = quiet.get("servers").get("news");
    assert_eq!(quiet.get("total").num(), 0.0);
    assert_eq!(
        news.get("daily").get(&today()).num(),
        0.0,
        "a server with no traffic has today, at zero, as SABnzbd shows it"
    );
    assert_eq!(header(&stack, "total_size").await, "0");

    let id = stack.add("Counted.Job").await;
    stack.completed(&id).await;
    let sent = stack.news.stats().body_bytes;
    let bodies = stack.news.stats().total_bodies();
    let answer = stats(&stack).await;
    for sums in [&answer, answer.get("servers").get("news")] {
        for key in ["total", "month", "week", "day"] {
            assert_eq!(sums.get(key).num() as u64, sent, "{key}");
        }
    }
    let news = answer.get("servers").get("news");
    assert_eq!(news.get("daily").get(&today()).num() as u64, sent);
    assert_eq!(
        news.get("articles_tried").get(&today()).num() as u64,
        bodies
    );
    assert_eq!(
        news.get("articles_success").get(&today()).num() as u64,
        bodies
    );

    let size = units(sent);
    for field in ["total_size", "month_size", "week_size", "day_size"] {
        assert_eq!(header(&stack, field).await, size, "{field}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_paused_midway_and_resumed_counts_both_runs_and_a_restart_keeps_the_count() {
    let mut stack = Stack::start(
        "stats-resume",
        Make {
            files: vec![("a.bin", 400_000)],
            part_size: 20_000,
            faults: slow(),
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Resumed.Job").await;
    stack
        .until(&id, "fetching", |_, _| {
            stack.news.stats().body_bytes > 60_000
        })
        .await;
    // The queue's pause holds the job in place and its articles in flight land, so that nothing is
    // on the wire when the job's own pause ends the run: the server's count is then the engine's.
    let held = stack.call("mode=pause").await;
    assert!(held.get("status").bool(), "{held:?}");
    let started = Instant::now();
    let first = loop {
        let total = stats(&stack).await.get("total").num() as u64;
        let news = stack.news.stats();
        if news.bodies_read == news.bodies_finished && total == news.body_bytes {
            break total;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "the paused queue's articles never all landed and were counted: {total} of {news:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(first > 0);
    let paused = stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    assert!(paused.get("status").bool(), "{paused:?}");
    stack
        .until(&id, "paused", |_, slot| {
            slot.get("status").str() == "Paused"
        })
        .await;
    assert_eq!(stats(&stack).await.get("total").num() as u64, first);
    assert_eq!(first, stack.news.stats().body_bytes);
    let released = stack.call("mode=resume").await;
    assert!(released.get("status").bool(), "{released:?}");

    let resumed = stack
        .call(&format!("mode=queue&name=resume&value={id}"))
        .await;
    assert!(resumed.get("status").bool(), "{resumed:?}");
    stack.completed(&id).await;
    let sent = stack.news.stats().body_bytes;
    let total = stats(&stack).await.get("total").num() as u64;
    assert!(total > first, "{first} then {total}");
    assert_eq!(total, sent, "the runs' sums, not the larger of them");

    stack.serve.stop().await;
    stack.serve.restart().await;
    assert_eq!(stats(&stack).await.get("total").num() as u64, sent);
    assert_eq!(header(&stack, "total_size").await, units(sent));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_distinguishes_an_article_miss_from_a_refused_backup_login() {
    let post = files_source(&[("a.bin", 10_000)], 50_000);
    let backup = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            auth_fail: true,
            ..Faults::default()
        },
        ..ServerConfig::new(post)
    })
    .await
    .unwrap();
    let backup_config = support::stack::server_table(backup.addr().port())
        .replace("name = \"news\"", "name = \"backup\"");
    let stack = Stack::start(
        "stats-no-copy",
        Make {
            files: vec![("a.bin", 10_000)],
            part_size: 50_000,
            downloads: format!("\n{backup_config}priority = 1\n"),
            ..Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let visit = support::ui::Visit::of(&stack).await;
    stack.news.set_faults(Faults {
        missing: HashSet::from([stack.source.message_id(0, 1)]),
        ..Faults::default()
    });
    let id = stack.add("No.Copy").await;
    stack.failed(&id).await;
    assert_eq!(stack.news.stats().total_bodies(), 1);
    assert!(backup.stats().auth_attempts > 0);
    assert_eq!(backup.stats().total_bodies(), 0);

    let page = stack.serve.send(&visit.get("/system/status")).await.text();
    let delivery = page.split_once("id=\"delivery\"").unwrap().1;
    for (name, completion, missing) in [("news", "0 of 1 asked (0%)", 1), ("backup", "—", 0)] {
        let row = delivery
            .split_once(&format!("scope=\"row\">{name}</th>"))
            .unwrap_or_else(|| panic!("missing {name} in delivery"))
            .1
            .split("</tr>")
            .next()
            .unwrap();
        assert!(
            row.contains(&format!("data-label=\"Completion\">{completion}<")),
            "{row}"
        );
        assert!(
            row.contains(&format!("data-label=\"Missing or damaged\">{missing}<")),
            "{row}"
        );
        for label in [
            "Segments supplied",
            "After another server failed",
            "Jobs as backup",
        ] {
            assert!(row.contains(&format!("data-label=\"{label}\">0<")), "{row}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_two_servers_is_counted_under_its_own_name_and_the_article_counts_split_between_them()
 {
    let post = files_source(&[("a.bin", 300_000)], 50_000);
    let nzb = post.nzb("news.test");
    let lacking: HashSet<String> = (1..=6)
        .filter(|part| part % 2 == 1)
        .map(|part| post.message_id(0, part))
        .collect();
    let start = |faults| {
        let post = post.clone();
        async move {
            TestServer::start(ServerConfig {
                credentials: Some((USER.into(), PASSWORD.into())),
                faults,
                ..ServerConfig::new(post)
            })
            .await
            .unwrap()
        }
    };
    let primary = start(Faults {
        missing: lacking,
        ..Faults::default()
    })
    .await;
    let backup = start(Faults::default()).await;
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = \"primary\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 2\npriority = 0\n\n\
         [[server]]\nname = \"backup\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 2\npriority = 1\n",
        primary.addr().port(),
        backup.addr().port()
    );
    let mut serve = Serve::start(
        "stats-two",
        Opts {
            password: Some(support::ui::PASSWORD),
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let id = added(
        &upload(
            &serve,
            &format!("mode=addfile&nzbname={}", urlencode("Two.Servers")),
            &key,
            &[("name", "Two.Servers.nzb", nzb.as_bytes())],
        )
        .await,
    );
    let started = std::time::Instant::now();
    loop {
        let history = api(&serve, "mode=history&limit=0", &key).await;
        if history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .any(|slot| slot.get("nzo_id").str() == id && slot.get("status").str() == "Completed")
        {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "{history:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let answer = api(&serve, "mode=server_stats", &key).await;
    let sent = |server: &TestServer| server.stats().body_bytes;
    let counted = |name: &str| answer.get("servers").get(name).get("total").num() as u64;
    assert_eq!(counted("primary"), sent(&primary));
    assert_eq!(counted("backup"), sent(&backup));
    assert!(
        counted("backup") > 0,
        "the backup served what the primary lacked"
    );
    assert_eq!(
        answer.get("total").num() as u64,
        sent(&primary) + sent(&backup)
    );
    let articles =
        |name: &str, key: &str| answer.get("servers").get(name).get(key).get(&today()).num() as u64;
    assert_eq!(
        articles("primary", "articles_tried"),
        primary.stats().total_bodies()
    );
    assert_eq!(
        articles("primary", "articles_success") + articles("backup", "articles_success"),
        6,
        "six articles, each from one server"
    );

    serve.stop().await;
    serve.restart().await;
    let login = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", support::ui::PASSWORD)]);
    let session = serve.send(&login).await.session_cookie().unwrap();
    let html = serve
        .send(&Req::get("/system/status").cookie(&session))
        .await
        .text();
    let delivery = html
        .split_once("id=\"delivery\"")
        .expect("article delivery")
        .1;
    let row = |server: &str| {
        delivery
            .split_once(&format!("scope=\"row\">{server}</th>"))
            .unwrap()
            .1
            .split("</tr>")
            .next()
            .unwrap()
    };
    let primary = row("primary");
    let backup = row("backup");
    assert!(primary.contains("3 of 6 asked (50%)"), "{primary}");
    assert!(
        primary.contains("data-label=\"Missing or damaged\">3<"),
        "{primary}"
    );
    assert!(backup.contains("3 of 3 asked (100%)"), "{backup}");
    for (label, value) in [
        ("Segments supplied", 3),
        ("After another server failed", 3),
        ("Jobs as backup", 1),
    ] {
        assert!(
            backup.contains(&format!("data-label=\"{label}\">{value}<")),
            "{backup}"
        );
    }
    assert!(
        primary.contains("data-label=\"After another server failed\">0<"),
        "{primary}"
    );
    assert!(
        primary.contains("data-label=\"Jobs as backup\">0<"),
        "{primary}"
    );
    let history = api(&serve, "mode=history&limit=0", &key).await;
    assert!(format!("{history:?}").contains("3 rescued"), "{history:?}");
}
