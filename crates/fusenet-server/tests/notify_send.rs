//! How a message is sent through a fake Pushover: what it says, what is given up, what is tried
//! again, and what a person who turns a destination on is not sent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::domain::notice::Event;
use fusenet_server::domain::{FailKind, MovieId};
use fusenet_server::notify::Notify;
use fusenet_testserver::{HttpFaults, PushoverConfig};

use crate::common::nzo;
use crate::notify_kit::{Phone, TOKEN, USER, destination, destination_with, eventually, said};
use crate::series_watch_kit::{DAY, Spec};

const FINISHED: &str = "events = [\"finished\"]";

async fn phone(destinations: &str) -> Phone {
    Phone::start(Spec::new(&[]), destinations).await
}

fn failing() -> HttpFaults {
    HttpFaults {
        error: true,
        ..HttpFaults::default()
    }
}

/// More than the longest wait between two tries.
const LATER: i64 = 7_300;

#[tokio::test]
async fn a_refusal_is_given_up_at_once_and_says_why() {
    let wrong = "x".repeat(30);
    let known = || PushoverConfig::new(TOKEN, USER);
    let spent = PushoverConfig {
        remaining: 0,
        ..known()
    };
    for (user, token, config, why) in [
        (wrong.as_str(), TOKEN, known(), "The user key is not valid."),
        (
            USER,
            wrong.as_str(),
            known(),
            "The application token is not valid.",
        ),
        (
            USER,
            TOKEN,
            spent,
            "Pushover answered with an error: application is over its monthly message limit.",
        ),
    ] {
        let to = destination_with("Phone", user, token, FINISHED);
        let mut phone = Phone::on(Spec::new(&[]), &to, config).await;
        phone.finishes(1).await;
        phone.told().await;
        for _ in 0..5 {
            phone.world.advance(LATER);
            phone.step().await;
        }
        assert_eq!(phone.asked(), 1, "{why}");
        let trouble = phone.trouble().await;
        assert_eq!(trouble, [("Phone".to_owned(), why.to_owned())]);
        assert_eq!(phone.waiting().await, 0);
    }
}

/// The refusal is kept in the database and shown on Home and System.
#[tokio::test]
async fn a_key_that_the_service_quotes_is_in_no_refusal() {
    let config = PushoverConfig {
        quotes_keys: true,
        ..PushoverConfig::new(TOKEN, USER)
    };
    let to = destination("Phone", FINISHED);
    let mut phone = Phone::on(Spec::new(&[]), &to, config).await;
    phone.finishes(1).await;
    phone.told().await;
    let why = "Pushover answered with an error: no message by *** to ***.";
    assert_eq!(phone.trouble().await, [("Phone".into(), why.into())]);
}

#[tokio::test]
async fn a_5xx_is_tried_five_times_in_all_and_then_given_up() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.faults(failing());
    phone.finishes(1).await;
    phone.told().await;
    phone.step().await;
    assert_eq!(phone.asked(), 1, "the next try waits");
    assert!(phone.trouble().await.is_empty(), "it is not given up");
    for (wait, asked) in [(60, 2), (300, 3), (1_800, 4), (7_200, 5)] {
        phone.world.advance(wait - 1);
        phone.step().await;
        assert_eq!(phone.asked(), asked - 1, "not before {wait} s");
        phone.world.advance(1);
        phone.step().await;
        assert_eq!(phone.asked(), asked, "after {wait} s");
    }
    phone.world.advance(LATER);
    phone.step().await;
    assert_eq!(phone.asked(), 5);
    let why = "Pushover answered with an error (HTTP 500).";
    assert_eq!(phone.trouble().await, [("Phone".into(), why.into())]);

    phone.faults(HttpFaults::default());
    phone.finishes(2).await;
    phone.told().await;
    assert_eq!(said(&phone.messages()[0]), ("A download finished", "Job 2"));
    assert!(phone.trouble().await.is_empty(), "it is reached again");
}

#[tokio::test]
async fn an_answer_that_is_lost_is_asked_for_again() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.faults(HttpFaults {
        lose: 1,
        ..HttpFaults::default()
    });
    phone.finishes(1).await;
    phone.told().await;
    phone.world.advance(60);
    phone.step().await;
    phone.world.advance(LATER);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
    assert!(phone.trouble().await.is_empty());
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_stop_in_the_middle_of_a_send_costs_a_try_and_not_the_message() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.finishes(1).await;
    phone.world.advance(31);
    phone.faults(HttpFaults {
        hold: true,
        ..HttpFaults::default()
    });
    for asked in 1..=5 {
        let mut before = Notify::new(phone.world.app.clone());
        let sending = tokio::spawn(async move { before.step().await });
        let pushover = &phone.pushover;
        eventually("the send is at the service", || {
            pushover.requests().len() == asked
        })
        .await;
        sending.abort();
        let _ = sending.await;
        phone.notify = Notify::new(phone.world.app.clone());
        phone.step().await;
        assert_eq!(phone.asked(), asked, "a restart does not send it at once");
        phone.world.advance(LATER);
    }
    phone.faults(HttpFaults::default());
    phone.step().await;
    assert_eq!(phone.asked(), 5, "five tries, each a process that stopped");
    let why = "fusenet stopped while it was sent.";
    assert_eq!(phone.trouble().await, [("Phone".into(), why.into())]);
}

#[tokio::test]
async fn a_destination_that_does_not_answer_holds_up_no_other_and_spends_one_try_a_step() {
    let both = [
        destination("Down", "events = [\"finished\", \"movie\"]"),
        destination("Up", FINISHED),
    ];
    let mut phone = phone(&both.concat()).await;
    phone
        .happens(Event::movie_ready(MovieId::new(1), "Film", None))
        .await;
    phone.finishes(1).await;
    phone.faults(HttpFaults {
        lose: 1,
        ..HttpFaults::default()
    });
    phone.told().await;
    assert_eq!(phone.asked(), 2, "one to each");
    let waiting = phone.world.store.waiting_messages().await.unwrap();
    assert_eq!(waiting.get("Down"), Some(&2));
    assert_eq!(waiting.get("Up"), None);
    phone.step().await;
    assert_eq!(phone.asked(), 3, "its second message was not tried before");
}

#[tokio::test]
async fn a_destination_turned_on_after_a_week_is_not_sent_the_week() {
    let off = destination("Phone", "enabled = false\nevents = [\"finished\"]");
    let mut phone = phone(&off).await;
    for n in 0..7 {
        phone.finishes(n).await;
        phone.told().await;
        phone.world.advance(DAY);
    }
    phone.tell(&destination("Phone", FINISHED)).await;
    phone.told().await;
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    phone.finishes(8).await;
    phone.told().await;
    assert_eq!(said(&phone.messages()[0]), ("A download finished", "Job 8"));
    assert_eq!(phone.asked(), 1);
}

#[tokio::test]
async fn a_destination_turned_off_while_it_was_down_is_not_sent_what_waited() {
    let on = destination("Phone", FINISHED);
    let mut phone = phone(&on).await;
    phone.faults(failing());
    phone.finishes(1).await;
    phone.told().await;
    phone.tell(&destination("Phone", "enabled = false")).await;
    phone.step().await;
    phone.faults(HttpFaults::default());
    phone.tell(&on).await;
    phone.world.advance(LATER);
    phone.step().await;
    assert_eq!((phone.asked(), phone.messages().len()), (1, 0));
}

#[tokio::test]
async fn what_waited_while_fusenet_did_not_run_for_days_is_forgotten_without_a_trouble() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.faults(failing());
    phone.finishes(1).await;
    phone.told().await;
    phone.finishes(2).await;
    phone.world.advance(3 * DAY);
    phone.faults(HttpFaults::default());
    phone.notify = Notify::new(phone.world.app.clone());
    phone.step().await;
    phone.step().await;
    assert_eq!(phone.asked(), 1, "the one try before the stop");
    assert_eq!((phone.waiting().await, phone.trouble().await), (0, vec![]));
}

#[tokio::test]
async fn what_was_unsaid_before_a_stop_is_said_with_what_came_after() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.finishes(1).await;
    phone.world.advance(3 * DAY);
    phone.finishes(2).await;
    phone.told().await;
    let messages = phone.messages();
    assert_eq!(said(&messages[0]), ("2 downloads finished", "Job 1\nJob 2"));
}

#[tokio::test]
async fn a_hostile_name_reaches_the_phone_as_one_line_with_no_key_in_it() {
    let mut phone = phone(&destination("Phone", "")).await;
    let key = phone.world.app.snapshot();
    let api_key = key.keys.api_key();
    let name = format!(
        "A\r\nB\u{202e}\u{0} {TOKEN} {api_key} apikey=hunter2 {}",
        "名".repeat(9_000)
    );
    for n in 0..9 {
        let event = Event::download_failed(&nzo(n), &name, FailKind::Incomplete);
        phone.happens(event).await;
    }
    let show = Event::episodes_ready(
        fusenet_server::domain::SeriesId::new(1),
        &name,
        [(
            fusenet_server::domain::EpisodeId::new(1),
            1,
            1,
            name.clone(),
        )],
    );
    phone.happens(show).await;
    phone.told().await;
    let messages = phone.messages();
    assert_eq!(
        messages.len(),
        2,
        "the fake refuses a field that is too long"
    );
    for message in &messages {
        let (title, body) = said(message);
        let url = message.field("url").unwrap();
        for secret in [TOKEN, USER, api_key, "hunter2"] {
            assert!(
                !format!("{title}{body}{url}").contains(secret),
                "{title}\n{body}"
            );
        }
        assert!(!title.contains(char::is_control));
        assert!(!body.contains(['\r', '\0', '\u{202e}']), "{body}");
    }
    let (_, failures) = said(&messages[0]);
    assert_eq!(failures.lines().count(), 6, "{failures}");
    assert!(failures.ends_with("and 4 more"), "{failures}");
}

#[tokio::test]
async fn a_name_that_holds_form_syntax_adds_no_field() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    let name = "x&priority=2&retry=30&user=other&html=1";
    phone.happens(Event::download_finished(&nzo(1), name)).await;
    phone.told().await;
    let message = &phone.messages()[0];
    assert_eq!(said(message).1, name);
    for field in ["priority", "retry", "html"] {
        assert_eq!(message.field(field), None);
    }
}

#[tokio::test]
async fn a_device_and_a_sound_go_with_the_message() {
    let more = "events = [\"finished\"]\ndevice = \"phone\"\nsound = \"magic\"";
    let mut phone = phone(&destination("Phone", more)).await;
    phone.finishes(1).await;
    phone.told().await;
    let message = &phone.messages()[0];
    assert_eq!(message.field("device"), Some("phone"));
    assert_eq!(message.field("sound"), Some("magic"));
}

#[tokio::test]
async fn the_task_ends_when_the_store_closes() {
    let phone = phone(&destination("Phone", FINISHED)).await;
    let store = phone.world.store.clone();
    let task = Notify::new(phone.world.app.clone()).spawn();
    store.shutdown().await.unwrap();
    task.await.unwrap();
}

/// A machine whose clock was a year ahead: what waited then is sent once the clock is right, and what
/// happened then holds back nothing that happens now.
#[tokio::test]
async fn what_waits_since_a_clock_that_was_ahead_is_sent_once_it_is_set_right() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.world.advance(365 * 86_400);
    phone.faults(failing());
    phone.finishes(1).await;
    phone.told().await;
    assert!(phone.messages().is_empty());
    phone.finishes(2).await;
    phone.faults(HttpFaults::default());
    phone.world.advance(-365 * 86_400);
    phone.step().await;
    assert_eq!(phone.messages().len(), 2);
}

fn move_to(phone: &Phone, hour: i64, minute: i64) {
    let day = phone.world.now().rem_euclid(DAY);
    phone
        .world
        .advance(((hour * 60 + minute) * 60 - day).rem_euclid(DAY));
}

#[tokio::test]
async fn one_destination_waits_out_quiet_hours_while_another_gets_the_exact_job() {
    let night = destination(
        "Night",
        "events = [\"failed\"]\nquiet_start = \"22:00\"\nquiet_end = \"06:30\"",
    );
    let immediate = destination("Immediate", "events = [\"failed\"]\ndevice = \"tablet\"");
    let mut phone = phone(&[night, immediate].concat()).await;
    move_to(&phone, 22, 0);
    let id = nzo(8);
    phone
        .happens(Event::download_failed(&id, "One", FailKind::Incomplete))
        .await;
    phone.told().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].field("device"), Some("tablet"));
    assert_eq!(sent[0].field("url_title"), Some("Review download"));
    let expected = format!("https://fusenet.example/history?job={id}#job-{id}");
    assert_eq!(sent[0].field("url"), Some(expected.as_str()));
    assert_eq!(phone.waiting().await, 1);
    phone.notify = Notify::new(phone.world.app.clone());
    move_to(&phone, 6, 29);
    phone.world.advance(59);
    for _ in 0..6 {
        phone.step().await;
    }
    assert_eq!(phone.asked(), 1);
    phone.world.advance(1);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
    assert_eq!(phone.messages()[1].field("url"), Some(expected.as_str()));
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_daily_digest_survives_midnight_quiet_hours_and_a_retry() {
    let to = destination(
        "Day",
        "events = [\"movie\", \"finished\"]\ndigest_at = \"06:00\"\nquiet_start = \"21:00\"\nquiet_end = \"07:00\"",
    );
    let mut phone = phone(&to).await;
    move_to(&phone, 6, 15);
    phone.finishes(1).await;
    phone.told().await;
    move_to(&phone, 13, 15);
    phone
        .happens(Event::movie_ready(
            MovieId::new(7),
            &format!("Film {TOKEN}"),
            None,
        ))
        .await;
    phone
        .happens(Event::download_failed(
            &nzo(4),
            "Unticked",
            FailKind::Incomplete,
        ))
        .await;
    phone.told().await;
    assert_eq!(phone.asked(), 0);
    assert_eq!(
        phone.world.store.waiting_messages().await.unwrap()["Day"],
        2
    );
    phone.notify = Notify::new(phone.world.app.clone());
    move_to(&phone, 6, 0);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    // The latest event belongs to the following digest.
    phone.finishes(5).await;
    phone.told().await;
    move_to(&phone, 7, 0);
    phone.faults(failing());
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    phone.faults(Default::default());
    phone.notify = Notify::new(phone.world.app.clone());
    phone.world.advance(59);
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    phone.world.advance(1);
    phone.step().await;
    let messages = phone.messages();
    assert_eq!(messages.len(), 1);
    let (title, body) = said(&messages[0]);
    assert!(title.contains("Digest") && title.contains('2'), "{title}");
    assert!(body.contains("Job 1") && body.contains("Film"), "{body}");
    for unexpected in ["Unticked", "Job 5", TOKEN] {
        assert!(!body.contains(unexpected), "{body}");
    }
    assert_eq!(
        phone.world.store.waiting_messages().await.unwrap()["Day"],
        1
    );
    phone.world.advance(DAY);
    phone.step().await;
    assert_eq!(phone.messages().len(), 2);
    assert!(said(&phone.messages()[1]).1.contains("Job 5"));
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_snooze_never_spends_a_try_or_resurrects_a_deselected_event() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    let until = phone.world.now() + 3_600;
    let paused = |events: &str| destination("Phone", &format!("{events}\nsnooze_until = {until}"));
    phone.tell(&paused(FINISHED)).await;
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.asked(), 0);
    phone.tell(&paused("events = [\"failed\"]")).await;
    phone.step().await;
    assert_eq!(phone.waiting().await, 0);
    phone.tell(&paused(FINISHED)).await;
    phone.finishes(2).await;
    phone.told().await;
    phone.notify = Notify::new(phone.world.app.clone());
    phone.world.advance(until - phone.world.now() - 1);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    phone.world.advance(1);
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    assert_eq!(said(&phone.messages()[0]).1, "Job 2");
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_failed_release_does_not_put_an_archive_password_on_the_phone() {
    let mut phone = phone(&destination("Phone", "events = [\"failed\"]")).await;
    let failure = Event::download_failed(
        &nzo(7),
        "Release{{archive-passphrase}}",
        FailKind::Incomplete,
    );
    phone.happens(failure).await;
    let topics = phone.world.store.notice_topics().await.unwrap();
    assert!(!format!("{topics:?}").contains("archive-passphrase"));
    phone.told().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(said(&sent[0]).1, "Release: Missing articles");
}

#[tokio::test]
async fn resubscribing_between_two_checks_does_not_replay_an_old_delivery() {
    let to = destination("Night", &format!("{FINISHED}\ndigest_at = \"07:00\""));
    let mut phone = phone(&to).await;
    move_to(&phone, 6, 0);
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 1);
    phone
        .tell(&destination("Night", "events = [\"failed\"]"))
        .await;
    phone.tell(&to).await;
    phone.finishes(2).await;
    phone.told().await;
    move_to(&phone, 7, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(said(&sent[0]).1, "Job 2");
}

#[tokio::test]
async fn a_daily_digest_shows_the_failure_that_its_action_opens() {
    let to = destination(
        "News",
        "events = [\"movie\", \"failed\"]\ndigest_at = \"07:00\"",
    );
    let mut phone = phone(&to).await;
    move_to(&phone, 6, 0);
    for n in 1..=6 {
        phone
            .happens(Event::movie_ready(
                MovieId::new(n),
                &format!("Movie {n}"),
                None,
            ))
            .await;
    }
    phone.told().await;
    let id = nzo(12);
    phone
        .happens(Event::download_failed(&id, "Broken", FailKind::Incomplete))
        .await;
    phone.told().await;
    move_to(&phone, 7, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    let (_, body) = said(&sent[0]);
    assert!(body.lines().next().unwrap().contains("Broken"), "{body}");
    assert!(body.ends_with("and 2 more"), "{body}");
    let expected = format!("https://fusenet.example/history?job={id}#job-{id}");
    assert_eq!(sent[0].field("url"), Some(expected.as_str()));
}

#[tokio::test]
async fn a_queued_library_finding_is_silent_when_the_check_is_off() {
    let to = destination("Desk", "events = [\"attention\"]\ndigest_at = \"12:00\"");
    let mut phone = phone(&to).await;
    move_to(&phone, 11, 0);
    phone
        .happens(Event::Attention {
            about: fusenet_server::domain::notice::Matter::Library,
            text: "Old report".to_owned(),
        })
        .await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 1);
    move_to(&phone, 12, 0);
    phone.step().await;
    assert_eq!(phone.waiting().await, 0);
    assert_eq!(phone.asked(), 0);
}

#[tokio::test]
async fn a_held_outbox_leaves_the_sqlite_writer_idle_between_checks() {
    let to = [
        destination("Digest", &format!("{FINISHED}\ndigest_at = \"07:00\"")),
        destination(
            "Quiet",
            &format!("{FINISHED}\nquiet_start = \"21:00\"\nquiet_end = \"07:00\""),
        ),
    ]
    .concat();
    let mut phone = phone(&to).await;
    // Hold all other writers still while counting the sender's transactions.
    phone.world.dispatcher.stop().await;
    if let Some(engine) = phone.world.live.engine().get() {
        engine.shutdown().await;
    }
    phone.world.dispatcher.stopped().await;
    move_to(&phone, 6, 0);
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 2);
    let before = phone.world.store.stats();
    for _ in 0..5 {
        phone.world.advance(5);
        phone.step().await;
    }
    assert_eq!(phone.world.store.stats(), before);
    move_to(&phone, 7, 0);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
}

#[tokio::test]
async fn a_backlog_after_quiet_hours_gives_each_destination_a_turn() {
    let to = ["phone", "tablet"].map(|device| {
        destination(device, &format!("{FINISHED}\nquiet_start = \"21:00\"\nquiet_end = \"07:00\"\ndevice = \"{device}\""))
    }).concat();
    let mut phone = phone(&to).await;
    move_to(&phone, 6, 0);
    for n in 1..=3 {
        phone.finishes(n).await;
        phone.told().await;
    }
    move_to(&phone, 7, 0);
    phone.step().await;
    let messages = phone.messages();
    assert_eq!(messages.len(), 6);
    for [one, other] in messages.as_chunks::<2>().0 {
        assert_eq!(said(one), said(other));
        assert_ne!(one.field("device"), other.field("device"));
    }
}

#[tokio::test]
async fn a_large_digest_splits_at_the_batch_limit_without_losing_the_last_update() {
    let mut phone = phone(&destination(
        "Digest",
        "events = [\"movie\"]\ndigest_at = \"00:00\"",
    ))
    .await;
    move_to(&phone, 23, 0);
    for id in 1..=101 {
        phone
            .happens(Event::movie_ready(
                MovieId::new(id),
                &format!("Movie {id}"),
                None,
            ))
            .await;
    }
    phone.told().await;
    assert_eq!(
        phone.world.store.waiting_messages().await.unwrap()["Digest"],
        101
    );
    move_to(&phone, 0, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 2);
    let (title, body) = said(&sent[0]);
    assert_eq!(title, "Digest · 100 updates");
    assert!(body.ends_with("and 95 more"), "{body}");
    assert!(said(&sent[1]).0.starts_with("Movie "));
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn an_endpoint_file_changed_while_stopped_does_not_receive_the_previous_digest() {
    let receiver = fusenet_testserver::NotificationServer::start()
        .await
        .unwrap();
    let mut phone = phone("").await;
    let endpoint = phone.world.dir.path().join("hook-url");
    let address = |token: &str| format!("{}/webhook/{token}", receiver.url());
    std::fs::write(&endpoint, address("old-secret")).unwrap();
    let config = format!(
        r#"
[[notify]]
name = "Hook"
kind = "webhook"
endpoint_file = "{}"
allow_private = true
events = ["finished"]
digest_at = "07:00"
{}
"#,
        endpoint.display(),
        destination("Unchanged", &format!("{FINISHED}\ndigest_at = \"07:00\""))
    );
    phone.tell(&config).await;
    move_to(&phone, 6, 0);
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 2);
    drop(phone.notify);
    let stopped = phone.world.stop().await;
    std::fs::write(&endpoint, address("new-secret")).unwrap();
    let running = crate::series_watch_kit::Running::open(stopped.dir.path()).await;
    running
        .clock
        .advance(stopped.now + 3600 - running.clock.now().secs());
    let mut notify = Notify::new(running.app.clone());
    assert!(notify.step().await);
    assert_eq!(phone.pushover.messages().len(), 1);
    assert!(
        receiver.calls().is_empty(),
        "the replacement recipient must get no earlier job"
    );
    assert!(running.store.waiting_messages().await.unwrap().is_empty());
    drop(notify);
    running.stop().await;
}

#[tokio::test]
async fn changing_the_device_discards_held_updates_but_editing_the_schedule_keeps_them() {
    let scheduled = |device: &str, at: &str| {
        destination(
            "Phone",
            &format!("{FINISHED}\ndigest_at = \"{at}\"\ndevice = \"{device}\""),
        )
    };
    let mut phone = phone(&scheduled("phone", "07:00")).await;
    move_to(&phone, 6, 0);
    phone.finishes(1).await;
    phone.told().await;
    phone.tell(&scheduled("tablet", "07:00")).await;
    assert_eq!(phone.waiting().await, 0);
    phone.finishes(2).await;
    phone.told().await;
    phone.tell(&scheduled("tablet", "08:00")).await;
    assert_eq!(phone.waiting().await, 1);
    move_to(&phone, 8, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].field("device"), Some("tablet"));
    assert_eq!(said(&sent[0]).1, "Job 2");
}

#[tokio::test]
async fn a_sound_edit_preserves_retries_and_a_token_change_retires_them() {
    let mut phone = phone(&destination("Phone", FINISHED)).await;
    phone.faults(failing());
    phone.finishes(1).await;
    phone.told().await;
    assert_eq!(phone.asked(), 1);
    phone
        .tell(&destination(
            "Phone",
            &format!("{FINISHED}\nsound = \"siren\""),
        ))
        .await;
    phone.world.advance(59);
    phone.step().await;
    assert_eq!(phone.asked(), 1);
    phone.world.advance(1);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
    assert_eq!(phone.waiting().await, 1);
    phone
        .tell(&destination_with("Phone", USER, &"x".repeat(30), FINISHED))
        .await;
    assert_eq!(phone.waiting().await, 0);
    phone.world.advance(300);
    phone.step().await;
    assert_eq!(phone.asked(), 2);
    assert!(phone.trouble().await.is_empty());
}

#[tokio::test]
async fn a_mixed_batch_only_includes_each_recipients_own_events() {
    let route = |name: &str, device: &str, events: &str| {
        destination(name, &format!("device = \"{device}\"\n{events}"))
    };
    let retained = route("Unchanged", "same", FINISHED);
    let original = [
        retained.clone(),
        route("Moved", "old", FINISHED),
        route("Opted out", "brief", FINISHED),
        route("Expanded", "expanded", "events = [\"failed\"]"),
    ]
    .concat();
    let mut phone = phone(&original).await;
    phone.finishes(1).await;
    phone
        .happens(Event::download_failed(
            &nzo(3),
            "Earlier failure",
            FailKind::Incomplete,
        ))
        .await;
    let edited = [
        format!("{retained}sound = \"siren\"\n"),
        route("Moved", "new", FINISHED),
        route("Added", "added", FINISHED),
        route("Expanded", "expanded", "events = [\"failed\",\"finished\"]"),
    ]
    .concat();
    phone.tell(&edited).await;
    phone
        .tell(&format!(
            "{edited}{}",
            route("Opted out", "brief", FINISHED)
        ))
        .await;
    phone.finishes(2).await;
    phone.told().await;
    let messages = phone.messages();
    assert_eq!(messages.len(), 6);
    for device in ["same", "new", "added", "brief", "expanded"] {
        let (_, body) = messages
            .iter()
            .filter(|message| message.field("device") == Some(device))
            .map(said)
            .find(|(_, body)| body.contains("Job 2"))
            .unwrap();
        assert_eq!(body.contains("Job 1"), device == "same", "{device}: {body}");
    }
    assert!(
        messages
            .iter()
            .any(|message| message.field("device") == Some("expanded")
                && said(message).1.contains("Earlier failure"))
    );
}

#[tokio::test]
async fn the_batching_window_keeps_its_original_audience_across_a_restart() {
    let config = [
        destination("Original", &format!("{FINISHED}\ndevice = \"old\"")),
        destination("Unchanged", &format!("{FINISHED}\ndevice = \"same\"")),
    ]
    .concat();
    let phone = phone(&config).await;
    phone.finishes(1).await;
    drop(phone.notify);
    let stopped = phone.world.stop().await;
    let file = stopped.dir.path().join("config.toml");
    let changed = std::fs::read_to_string(&file)
        .unwrap()
        .replace("device = \"old\"", "device = \"new\"");
    std::fs::write(&file, changed).unwrap();
    let running = crate::series_watch_kit::Running::open(stopped.dir.path()).await;
    running
        .clock
        .advance(stopped.now + 31 - running.clock.now().secs());
    let mut notify = Notify::new(running.app.clone());
    assert!(notify.step().await);
    let messages = phone.pushover.messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].field("device"), Some("same"));
    drop(notify);
    running.stop().await;
}

#[tokio::test]
async fn an_event_before_any_subscription_is_never_sent_to_a_new_destination() {
    let mut phone = phone("").await;
    phone.finishes(1).await;
    phone.tell(&destination("New", FINISHED)).await;
    phone.told().await;
    assert_eq!(phone.asked(), 0);
    phone.finishes(2).await;
    phone.told().await;
    assert_eq!(phone.messages().len(), 1);
    assert_eq!(said(&phone.messages()[0]).1, "Job 2");
}

#[tokio::test]
async fn quiet_hours_do_not_resurrect_a_disk_warning_when_space_is_free_again() {
    let mut phone = phone(&destination(
        "Evening",
        "events = [\"attention\"]\nquiet_start = \"22:00\"\nquiet_end = \"07:00\"",
    ))
    .await;
    move_to(&phone, 23, 0);
    phone.world.store.set_disk_pause(true).await.unwrap();
    phone.step().await;
    phone.told().await;
    assert_eq!(phone.waiting().await, 1);
    phone.world.store.set_disk_pause(false).await.unwrap();
    move_to(&phone, 7, 0);
    phone.step().await;
    assert_eq!(phone.asked(), 0);
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn the_library_notifies_on_a_changed_summary_and_shows_it_once_in_the_digest() {
    let immediate = destination("Now", "events = [\"attention\"]");
    let daily = destination(
        "Daily",
        "events = [\"attention\"]\ndigest_at = \"07:00\"\ndevice = \"daily\"",
    );
    let mut phone = phone(&[immediate, daily].concat()).await;
    move_to(&phone, 6, 0);
    for (offline, count) in [(false, 1), (true, 2), (true, 2)] {
        let issues = usize::from(!offline);
        let schedule = serde_json::json!({
            "at":"02:00", "requested":false,
            "last": {"started": phone.world.now(), "roots": [{
                "source":"series","id":null,"path":phone.world.library,
                "checked":0,"issues":issues,"missing":issues,"duplicates":0,
                "imports":0,"partial":false,"unavailable":offline
            }]}
        });
        phone
            .world
            .store
            .set_meta(
                fusenet_server::store::MetaKey::LibraryCheck,
                schedule.to_string(),
            )
            .await
            .unwrap();
        phone.told().await;
        phone.told().await;
        assert_eq!(phone.asked(), count);
    }
    move_to(&phone, 7, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].field("device"), Some("daily"));
    assert_eq!(said(&sent[2]), ("Library check", "1 unavailable"));
    assert_eq!(phone.waiting().await, 0);
}

#[tokio::test]
async fn a_disconnected_settings_request_still_retires_both_stages_of_the_outbox() {
    let to = destination("Phone", &format!("{FINISHED}\ndigest_at = \"07:00\""));
    let mut phone = phone(&to).await;
    move_to(&phone, 6, 0);
    phone.finishes(1).await;
    phone.told().await;
    phone.finishes(2).await;
    let writer = phone.world.app.writer().clone();
    let (started, entered) = tokio::sync::oneshot::channel();
    let (resume, held) = std::sync::mpsc::channel();
    let request = tokio::spawn(async move {
        writer
            .run(move |file| {
                started.send(()).unwrap();
                held.recv().unwrap();
                file.edit(|doc| {
                    let notify = doc["notify"].as_array_of_tables_mut().unwrap();
                    notify.get_mut(0).unwrap()["enabled"] = fusenet_config::toml_edit::value(false);
                })
            })
            .await
    });
    tokio::time::timeout(crate::dispatch_kit::PATIENCE, entered)
        .await
        .unwrap()
        .unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    resume.send(()).unwrap();
    // Queue a read behind the edit instead of waiting for an HTTP reply.
    let enabled = phone
        .world
        .app
        .writer()
        .inspect(|file| file.settings().notify[0].enabled)
        .await
        .unwrap();
    assert!(!enabled);
    assert_eq!(phone.waiting().await, 0);
    phone.tell(&to).await;
    phone.finishes(3).await;
    phone.told().await;
    move_to(&phone, 7, 0);
    phone.step().await;
    let sent = phone.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(said(&sent[0]).1, "Job 3");
}
