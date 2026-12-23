//! Outages, a full disk and a power loss through the running binary: HP20's two outage shapes (a
//! server that refuses the login, one that logs in and drops every body, and one that closes
//! every session), a refused login that neither a job nor a probe tries again, that a save or a
//! Test of the server ends, also while the probe that judges a job's end is out,
//! HP17's disk hold and its release, and HP2's power-loss rule. The library-level
//! versions are `fusenet-server/tests/dispatch_holds.rs` and `dispatch_restart.rs`; these go
//! through the router, the SABnzbd API and a real process that is killed and started again.
//!
//! They need the binary built with `--features crash-points`, for the fake boot id and the quick
//! clocks (`FUSENET_BOOT_ID`, `FUSENET_TEST_TUNING=quick`): a probe of the held servers comes a
//! second after the hold, not 30 s. Without the feature this file is empty.
//!
//! Run with `cargo test -p fusenet-cli --features crash-points --test cli serve_holds::`.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fusenet_testserver::{DiskFiller, Faults, ServerConfig, TestServer};
use rusqlite::Connection;
use support::sab::nzb as bogus_nzb;
use support::serve::Req;
use support::stack::{Make, Stack, server_table};
use support::tree_hashes;
use support::ui::{Visit, set_password};
use support::{PASSWORD, USER};

const FILES: [(&str, usize); 3] = [("a.bin", 200_000), ("b.bin", 200_000), ("c.bin", 200_000)];
const NAMES: [&str; 3] = ["Held.One", "Held.Two", "Held.Three"];

fn quick() -> Vec<(String, String)> {
    vec![("FUSENET_TEST_TUNING".into(), "quick".into())]
}

fn make(faults: Faults) -> Make {
    Make {
        files: FILES.to_vec(),
        part_size: 50_000,
        faults,
        env: quick(),
        ..Make::default()
    }
}

fn all_ids(stack: &Stack) -> Vec<String> {
    (0..stack.source.file_count())
        .flat_map(|file| (1..=stack.source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| stack.source.message_id(file, part))
        .collect()
}

fn delivered(stack: &Stack, name: &str, file: usize) {
    let bytes = std::fs::read(stack.folder(name).join(FILES[file].0)).unwrap();
    let hash: [u8; 32] = sha2::Sha256::digest(&bytes).into();
    assert_eq!(hash, stack.source.expected_sha256(file).unwrap(), "{name}");
}

use sha2::Digest;

/// Three jobs queued behind a fault that stops the servers: all stay in the queue under their ids
/// and say why, nothing reaches history, the servers are probed again, and when the fault clears
/// all three complete. A first job whose download ends with its articles lost, and whose
/// post-processing then fails for the servers, has left its download first: the engine may have
/// the second job by then (M13), which is held in turn. Nothing is submitted behind a held job.
async fn the_queue_survives(name: &str, faults: impl FnOnce(&Stack) -> Faults) {
    let stack = Stack::start(name, make(Faults::default())).await;
    stack.news.set_faults(faults(&stack));
    let mut ids = Vec::new();
    for (file, name) in NAMES.iter().enumerate() {
        ids.push(stack.add_nzb(name, &stack.nzb_of(file), "").await);
    }
    let first = stack
        .until(&ids[0], "held", |list, slot| {
            list == "queue" && Stack::labels(slot).iter().any(|l| l.starts_with("HELD:"))
        })
        .await;
    assert_eq!(first.get("status").str(), "Queued", "{first:?}");
    assert!(
        Stack::labels(&first)
            .iter()
            .any(|label| label == "HELD: no news server delivers articles"),
        "{first:?}"
    );
    for id in &ids[1..] {
        let (list, _) = stack.find(id).await.unwrap();
        assert_eq!(list, "queue");
    }
    let (_, third) = stack.find(&ids[2]).await.unwrap();
    assert_eq!(
        third.get("status").str(),
        "Queued",
        "nothing is submitted behind a held job"
    );
    let queue = stack.call("mode=queue").await;
    assert!(
        !queue.get("queue").get("paused").bool(),
        "a held queue is not the user's pause, so no app marks its jobs paused"
    );
    let attempts = stack.news.stats().connections_opened;
    support::eventually("a probe of the held servers", || {
        stack.news.stats().connections_opened > attempts
    })
    .await;
    let history = stack.call("mode=history&limit=0").await;
    assert!(
        history.get("history").get("slots").arr().is_empty(),
        "a held queue writes no failed row: {history:?}"
    );
    // It is written after the hold that the job shows.
    support::eventually("System says the servers are down", || {
        stack.warnings().iter().any(|(kind, _)| kind == "servers")
    })
    .await;

    stack.news.set_faults(Faults::default());
    for (file, (id, name)) in ids.iter().zip(NAMES).enumerate() {
        let slot = stack.completed(id).await;
        assert_eq!(
            slot.get("nzo_id").str(),
            id.as_str(),
            "the same id throughout"
        );
        delivered(&stack, name, file);
    }
    let log = stack.serve.log();
    let first: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(&format!("job={}", ids[0])))
        .collect();
    let position = |event: &str| {
        first
            .iter()
            .position(|line| line.contains(event))
            .unwrap_or_else(|| panic!("no {event:?} in {first:#?}"))
    };
    assert!(
        position("job held") < position("job released"),
        "held, then released: {first:#?}"
    );
    assert!(
        first[position("job held")].contains("cause=servers"),
        "{first:#?}"
    );
}

/// A stack whose news server, `news`, refuses every login, beside a second, `drops`, that logs in
/// and drops every body: the held queue's probes keep asking `drops`, and its `BODY` requests
/// count them, since a check of a login (Servers, System) asks for no article.
async fn beside_a_server_that_drops_every_body(name: &str) -> (Stack, TestServer) {
    let stack = Stack::start(
        name,
        make(Faults {
            auth_fail: true,
            ..Faults::default()
        }),
    )
    .await;
    set_password(&stack);
    let drops = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            disconnect_mid_body: all_ids(&stack).into_iter().collect(),
            ..Faults::default()
        },
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let table = server_table(drops.addr().port()).replace("\"news\"", "\"drops\"");
    std::fs::write(&stack.serve.config, format!("{text}\n{table}")).unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    (stack, drops)
}

/// Adds a job of each file, waits until the first is held and none is in the engine, so that a
/// `BODY` `drops` is asked for is a probe's, and then for two probes: the first may log in to
/// `news`, and the second begins only once the first has ended.
async fn held_and_probed(stack: &Stack, drops: &TestServer) -> Vec<String> {
    let mut ids = Vec::new();
    for (file, name) in NAMES.iter().enumerate() {
        ids.push(stack.add_nzb(name, &stack.nzb_of(file), "").await);
    }
    stack
        .until(&ids[0], "held", |list, slot| {
            list == "queue" && Stack::labels(slot).iter().any(|l| l.starts_with("HELD:"))
        })
        .await;
    for id in &ids {
        stack
            .until(id, "out of the engine", |list, slot| {
                list == "queue" && slot.get("status").str() == "Queued"
            })
            .await;
    }
    let asked = drops.stats().bodies_read;
    support::eventually("two probes of the held servers", || {
        drops.stats().bodies_read >= asked + 2
    })
    .await;
    ids
}

/// Waits for two more probes of the held servers, and says that `news` saw no login meanwhile.
async fn probed_twice_with_no_login(stack: &Stack, drops: &TestServer) {
    let logins = stack.news.stats().auth_attempts;
    let asked = drops.stats().bodies_read;
    support::eventually("two more probes of the held servers", || {
        drops.stats().bodies_read >= asked + 2
    })
    .await;
    assert_eq!(
        stack.news.stats().auth_attempts,
        logins,
        "the server that refused the login was asked to log in again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_refused_the_login_is_not_probed_again_while_one_that_drops_every_body_is() {
    // Some providers lock an account after repeated bad logins.
    let (stack, drops) = beside_a_server_that_drops_every_body("hold-auth-schedule").await;
    let ids = held_and_probed(&stack, &drops).await;
    probed_twice_with_no_login(&stack, &drops).await;
    probed_twice_with_no_login(&stack, &drops).await;
    for id in &ids {
        let (list, _) = stack.find(id).await.unwrap();
        assert_eq!(list, "queue", "a held queue writes no failed row");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_logins_hold_every_queued_job_until_a_test_of_the_server_passes() {
    let (stack, drops) = beside_a_server_that_drops_every_body("hold-auth").await;
    let ids = held_and_probed(&stack, &drops).await;
    probed_twice_with_no_login(&stack, &drops).await;

    // The login works again, and nothing tries it: the jobs wait for the operator.
    stack.news.set_faults(Faults::default());
    probed_twice_with_no_login(&stack, &drops).await;
    let (list, first) = stack.find(&ids[0]).await.unwrap();
    assert_eq!(list, "queue");
    assert!(
        Stack::labels(&first)
            .iter()
            .any(|label| label == "HELD: no news server delivers articles"),
        "{first:?}"
    );

    let visit = Visit::of(&stack).await;
    let tested = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/settings/servers/0/test")
                .form(&[("where", "row")]),
        )
        .await;
    assert_eq!(tested.status, 200);
    assert!(
        tested.text().contains("Connected and logged in ("),
        "{}",
        tested.text()
    );
    for (file, (id, name)) in ids.iter().zip(NAMES).enumerate() {
        let slot = stack.completed(id).await;
        assert_eq!(slot.get("nzo_id").str(), id.as_str());
        delivered(&stack, name, file);
    }
}

/// Writes a wrong password for `news` into the file and reloads it: the probe of the changed
/// server meets the refused login.
async fn wrong_password(stack: &Stack) {
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let right = format!("password = \"{PASSWORD}\"");
    assert!(text.contains(&right), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replacen(&right, "password = \"not-the-password\"", 1),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
}

/// Saves `news`, the first server, with the right password, through its form on the Servers page.
async fn save_the_right_password(stack: &Stack, visit: &Visit) {
    let port = stack.news.addr().port().to_string();
    let saved = stack
        .serve
        .send(
            &Req::post("/settings/servers/0/save")
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[
                    ("csrf", visit.token.as_str()),
                    ("was", "news"),
                    ("name", "news"),
                    ("host", "127.0.0.1"),
                    ("port", &port),
                    ("username", USER),
                    ("password", PASSWORD),
                    ("connections", "4"),
                    ("priority", "0"),
                    ("enabled", "on"),
                ]),
        )
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
}

fn held(list: &str, slot: &support::json::Json) -> bool {
    list == "queue"
        && Stack::labels(slot)
            .iter()
            .any(|label| label.starts_with("HELD:"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_of_the_right_password_releases_the_jobs_a_refused_login_held_and_the_queue_says_so()
{
    let stack = Stack::start("hold-auth-save", make(Faults::default())).await;
    set_password(&stack);
    wrong_password(&stack).await;
    let names = ["Held.One", "Held.Two"];
    let mut ids = Vec::new();
    for (file, name) in names.iter().enumerate() {
        ids.push(stack.add_nzb(name, &stack.nzb_of(file), "").await);
    }
    stack.until(&ids[0], "held", held).await;

    // The Queue and System say that the login was refused, and lead to the server's form.
    let visit = Visit::of(&stack).await;
    let refused = "news cannot log in. Wrong user name or password.";
    let queue = stack.serve.send(&visit.get("/queue")).await.text();
    let after = queue
        .split(refused)
        .nth(1)
        .unwrap_or_else(|| panic!("{queue}"));
    assert!(
        after
            .trim_start()
            .starts_with("<a class=\"btn\" href=\"/settings/servers#server-0\">Edit server</a>"),
        "{queue}"
    );
    let system = stack.serve.send(&visit.get("/system/status")).await.text();
    assert!(system.contains(refused), "{system}");

    save_the_right_password(&stack, &visit).await;
    for (file, (id, name)) in ids.iter().zip(names).enumerate() {
        let slot = stack.completed(id).await;
        assert_eq!(slot.get("nzo_id").str(), id.as_str());
        delivered(&stack, name, file);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn while_every_server_refuses_the_login_a_job_is_held_with_no_login_and_nothing_is_probed() {
    // Some providers lock an account after repeated bad logins: once the one server has refused
    // the login, a job added is held for the servers without being given to the engine, and no
    // probe of the held queue logs in.
    let stack = Stack::start("hold-auth-every", make(Faults::default())).await;
    wrong_password(&stack).await;
    stack.refused("news").await;
    let (logins, opened) = (
        stack.news.stats().auth_attempts,
        stack.news.stats().connections_opened,
    );
    let first = stack.add_nzb(NAMES[0], &stack.nzb_of(0), "").await;
    let second = stack.add_nzb(NAMES[1], &stack.nzb_of(1), "").await;
    stack.until(&first, "held", held).await;
    stack
        .until(&second, "waiting behind it", |list, slot| {
            list == "queue" && slot.get("status").str() == "Queued"
        })
        .await;
    assert_eq!(
        stack.news.stats().auth_attempts,
        logins,
        "a job logged in to the server that refused the login"
    );

    // Under the quick clocks a probe of the held servers is due a second after the hold, and the
    // dispatcher looks every 200 ms: this is three times that, so a probe that were scheduled
    // would have connected. A slow machine only delays such a probe past the wait, which can make
    // this check pass when it should not, never fail when it should pass.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        (
            stack.news.stats().auth_attempts,
            stack.news.stats().connections_opened
        ),
        (logins, opened),
        "a probe connected to the server that refused the login"
    );
    let (list, slot) = stack.find(&first).await.unwrap();
    assert!(held(list, &slot), "{slot:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_of_another_server_costs_the_server_that_refused_the_login_no_login() {
    // The save changes `drops`, and nothing of `news`: the probe it brings at once asks `drops`
    // alone.
    let (stack, drops) = beside_a_server_that_drops_every_body("hold-auth-other-save").await;
    held_and_probed(&stack, &drops).await;
    let logins = stack.news.stats().auth_attempts;
    let asked = drops.stats().bodies_read;
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let at = text.find("name = \"drops\"").unwrap();
    let (before, after) = text.split_at(at);
    let edited = format!(
        "{before}{}",
        after.replacen("connections = 4", "connections = 3", 1)
    );
    assert_ne!(edited, text);
    std::fs::write(&stack.serve.config, edited).unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    support::eventually("the probe the save brings, and the next", || {
        drops.stats().bodies_read >= asked + 2
    })
    .await;
    assert_eq!(
        stack.news.stats().auth_attempts,
        logins,
        "a save of another server logged in to the one that refused the login"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_of_the_right_password_while_the_judging_probe_is_out_lets_the_queue_go_on() {
    // `news` refused the login before the job, so the probe that judges the job's end asks
    // `drops` alone, and is held there while the right password for `news` is saved. When the
    // probe comes back with nothing, the job is held, and the save, which came while no row was
    // held, has the held queue asked at once: `news` answers, and nothing says it refuses. The
    // engine's own clocks, not the quick ones: a held answer outlasts their 400 ms read timeout
    // only under the 30 s one. Nothing here waits for a probe's timer, whose first is 30 s away.
    // A refusal the probe meets under the old password is dropped: dispatch_holds'
    // a_refusal_the_judging_probe_meets_under_a_login_saved_over_meanwhile_is_dropped_and_the_queue_is_probed_at_once
    // holds that, on clocks it can set apart.
    let stack = Stack::start(
        "hold-auth-race",
        Make {
            files: vec![("big.bin", 60_000), ("small.bin", 20_000)],
            part_size: 60_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let (big, small) = (stack.source.message_id(0, 1), stack.source.message_id(1, 1));
    let drops = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            hold: [small.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let table = server_table(drops.addr().port()).replace("\"news\"", "\"drops\"");
    std::fs::write(&stack.serve.config, format!("{text}\n{table}")).unwrap();
    wrong_password(&stack).await;
    stack.refused("news").await;

    // `drops` delivers the probe's article, the first of the largest file, to the job and holds
    // the other, so the job cannot end yet. Then it drops the other and holds the probe's: the job
    // ends for its servers, and the probe that judges its end waits on the hold.
    let id = stack.add("Judged").await;
    support::eventually(
        "the job fetched the probe's article and waits on the other",
        || {
            let stats = drops.stats();
            stats.body_count(&big) >= 1 && stats.body_count(&small) >= 1
        },
    )
    .await;
    drops.set_faults(Faults {
        hold: [big.clone()].into(),
        disconnect_mid_body: [small.clone()].into(),
        ..Faults::default()
    });
    support::eventually("the probe that judges the job's end asked for it", || {
        drops.stats().body_count(&big) >= 2
    })
    .await;

    let visit = Visit::of(&stack).await;
    save_the_right_password(&stack, &visit).await;
    drops.set_faults(Faults {
        disconnect_mid_body: [big, small].into(),
        ..Faults::default()
    });
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
    let refused = "news cannot log in";
    let queue = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(!queue.contains(refused), "{queue}");
    let system = stack.serve.send(&visit.get("/system/status")).await.text();
    assert!(!system.contains(refused), "{system}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_logs_in_and_drops_every_body_holds_every_queued_job_until_it_delivers() {
    the_queue_survives("hold-bodies", |stack| Faults {
        disconnect_mid_body: all_ids(stack).into_iter().collect(),
        ..Faults::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_closes_every_session_holds_the_queue_and_the_jobs_complete_when_it_answers()
{
    the_queue_survives("hold-sessions", |_| Faults {
        close_new_sessions: true,
        ..Faults::default()
    })
    .await;
}

/// An NZB that lists `bytes` in articles that no server has.
fn listing(bytes: u64, domain: &str) -> Vec<u8> {
    let largest = fusenet::nzb::MAX_SEGMENT_BYTES;
    let mut nzb = String::from(
        "<?xml version=\"1.0\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n\
         <file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">\n\
         <groups><group>alt.binaries.test</group></groups>\n<segments>\n",
    );
    let (mut left, mut number) = (bytes, 1);
    while left > 0 {
        let size = left.min(largest);
        nzb.push_str(&format!(
            "<segment bytes=\"{size}\" number=\"{number}\">{number}@{domain}</segment>\n"
        ));
        left -= size;
        number += 1;
    }
    nzb.push_str("</segments>\n</file>\n</nzb>\n");
    nzb.into_bytes()
}

/// The filesystem the disk test fills: the memory disk when there is one, so that the space it
/// takes costs a disk nothing. Every filler on the machine takes its lock here.
fn shared_disk() -> PathBuf {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir() {
        shm.to_owned()
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    }
}

/// A directory of the test's own on the shared disk.
fn scratch_disk(name: &str) -> PathBuf {
    let dir = shared_disk().join(format!("fusenet-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_the_disk_cannot_hold_is_held_while_a_job_that_fits_runs_and_goes_on_when_room_returns()
 {
    let root = scratch_disk("disk-hold");
    let _cleanup = Cleanup(root.clone());
    let stack = Stack::start(
        "hold-disk",
        Make {
            files: vec![("small.bin", 40_000)],
            part_size: 20_000,
            env: quick(),
            root: Some(root.clone()),
            ..Make::default()
        },
    )
    .await;
    let filler = {
        let (shared, root) = (shared_disk(), root.clone());
        tokio::task::spawn_blocking(move || DiskFiller::fill(&shared, &root))
            .await
            .unwrap()
            .unwrap()
    };
    let claim = filler.claim();
    let big = stack
        .add_nzb("Too.Big", &listing(claim, "disk.test"), "")
        .await;
    let small = stack.add_nzb("Small.One", &stack.nzb_of(0), "").await;
    let held = stack
        .until(&big, "held", |list, slot| {
            list == "queue"
                && Stack::labels(slot)
                    .iter()
                    .any(|label| label == "HELD: not enough free disk space")
        })
        .await;
    assert_eq!(held.get("status").str(), "Queued", "{held:?}");
    let bodies = |stack: &Stack| {
        stack
            .news
            .stats()
            .bodies
            .keys()
            .filter(|id| id.ends_with("@disk.test"))
            .count()
    };
    assert_eq!(bodies(&stack), 0, "a refused job fetches nothing");
    stack.completed(&small).await;
    let (list, slot) = stack.find(&big).await.unwrap();
    assert_eq!(list, "queue");
    assert!(
        Stack::labels(&slot)
            .iter()
            .any(|label| label == "HELD: not enough free disk space"),
        "it stays held while the disk is short: {slot:?}"
    );
    assert!(
        stack.warnings().iter().any(|(kind, _)| kind == "disk"),
        "{:?}",
        stack.warnings()
    );
    filler.release().unwrap();
    let started = Instant::now();
    while bodies(&stack) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the job was never submitted again"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // None of its articles exists, so by now it may have failed and be in history, which has no
    // labels: that is a job that is not held, and the same one.
    let (list, slot) = stack.find(&big).await.unwrap();
    assert!(
        list == "history" || !Stack::labels(&slot).iter().any(|l| l.starts_with("HELD:")),
        "{slot:?}"
    );
    assert_eq!(slot.get("nzo_id").str(), big, "under the same id");
}

fn untrusted(stack: &Stack, id: &str) -> bool {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row(
        "SELECT journal_untrusted FROM job WHERE nzo_id = ?1",
        [id],
        |row| row.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

/// The requests the server has seen for the articles of file `file`.
fn asked(stack: &Stack, file: usize) -> u64 {
    let prefix = format!("{file}.");
    stack
        .news
        .stats()
        .bodies
        .iter()
        .filter(|(id, _)| id.starts_with(&prefix))
        .map(|(_, count)| count)
        .sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_power_loss_a_job_is_fetched_again_from_its_first_article_and_a_failed_job_keeps_its_files()
 {
    let mut stack = Stack::start(
        "power-loss",
        Make {
            files: vec![("big.bin", 400_000), ("paused.bin", 200_000)],
            part_size: 10_000,
            // The default tuning: the quick one would give up on a held article after 400 ms.
            env: vec![("FUSENET_BOOT_ID".into(), "boot-1".into())],
            ..Make::default()
        },
    )
    .await;
    let articles = 40;
    // The news server holds the last article of each file, so neither job can finish before the
    // test pauses one of them and kills `fusenet serve` under the other.
    stack.news.set_faults(Faults {
        hold: [(0, 40), (1, 20)]
            .map(|(file, part)| stack.source.message_id(file, part))
            .into(),
        ..Faults::default()
    });

    // A job that failed with its files in the engine's work directory: no server has its
    // articles. A retry could resume from them, so a power loss must mark its journal.
    let failed = stack
        .add_nzb("Gone.Articles", &bogus_nzb("gone", None), "")
        .await;
    let slot = stack.failed(&failed).await;
    let work = PathBuf::from(slot.get("storage").str());
    assert!(work.starts_with(&stack.work), "{work:?}");
    assert!(!untrusted(&stack, &failed));

    // A job its user paused after it fetched part of its articles: suspended, waiting, with its
    // journal and its files in a work directory of its own (V8).
    let paused_nzb = stack.nzb_of(1);
    let paused = stack.add_nzb("Power.Loss.Paused", &paused_nzb, "").await;
    stack
        .until(&paused, "downloading", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.7 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    stack
        .call(&format!("mode=queue&name=pause&value={paused}"))
        .await;
    stack
        .until(&paused, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    let paused_work = stack
        .work
        .join(fusenet::JobId::from_nzb_bytes(&paused_nzb).to_string());
    assert!(
        paused_work.is_dir(),
        "the suspend kept the files of {paused}: {:?}",
        std::fs::read_dir(&stack.work)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    );
    let paused_before = asked(&stack, 1);
    assert!(paused_before > 0, "{paused_before}");

    let id = stack.add_nzb("Power.Loss.Job", &stack.nzb_of(0), "").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.7 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    // Long enough for the journal's flush window, so that a resume would keep what was fetched.
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    let before = stack.news.stats().total_bodies();
    assert!(before > 5, "{before}");
    stack.serve.kill().await;

    stack.news.set_faults(Faults::default());
    stack.serve.set_env("FUSENET_BOOT_ID", "boot-2");
    stack.serve.restart().await;
    assert!(
        stack
            .serve
            .stderr_text()
            .contains("the machine rebooted after the last run stopped without finishing"),
        "{}",
        stack.serve.stderr_text()
    );
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
    let after = stack.news.stats().total_bodies();
    assert!(
        after - before >= articles,
        "every article was fetched again, those the first run had made included: \
         {before} before the kill, {after} after the end, {articles} articles"
    );
    let folder = stack.folder("Power.Loss.Job");
    let hashes = tree_hashes(&folder);
    let expected = sha2::Sha256::digest(
        stack
            .source
            .read(0, 0..400_000)
            .expect("the source has the file"),
    );
    assert_eq!(
        hashes.get("big.bin").map(String::as_str),
        Some(support::hex(&expected).as_str())
    );

    assert!(work.exists(), "a failed job keeps its files");
    assert!(untrusted(&stack, &failed), "and its journal is not trusted");
    let (list, slot) = stack.find(&failed).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("history", "Failed"));

    let (list, slot) = stack.find(&paused).await.unwrap();
    assert_eq!(
        (list, slot.get("status").str()),
        ("queue", "Paused"),
        "the user's pause outlives the restart"
    );
    assert!(
        !paused_work.exists(),
        "the files of a suspended job were discarded like any other unfinished job's"
    );
    assert_eq!(
        asked(&stack, 1),
        paused_before,
        "and nothing of it was fetched"
    );
    stack
        .call(&format!("mode=queue&name=resume&value={paused}"))
        .await;
    stack.completed(&paused).await;
    let again = asked(&stack, 1) - paused_before;
    assert!(
        again >= 20,
        "all 20 articles of the resumed job were fetched again: {again}"
    );
    let hashes = tree_hashes(&stack.folder("Power.Loss.Paused"));
    let expected = sha2::Sha256::digest(
        stack
            .source
            .read(1, 0..200_000)
            .expect("the source has the file"),
    );
    assert_eq!(
        hashes.get("paused.bin").map(String::as_str),
        Some(support::hex(&expected).as_str())
    );
}
