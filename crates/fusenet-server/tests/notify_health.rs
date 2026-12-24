//! What the health watcher of the notifications tells of, against a real news server, a real fake
//! indexer and a fake Pushover: a stop that lasts, a stop that is over at once, a service that
//! flaps, and what waits for a person.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::domain::notice::{Event, Service};
use fusenet_server::notify::Notify;
use fusenet_server::server_status::{self, Probe};
use fusenet_testserver::{ErrorReply, FakeShow, Faults, IndexerFaults};

use crate::notify_kit::{Phone, SITE, destination, eventually, said};
use crate::series_kit::OFFICE;
use crate::series_watch_kit::{DAY, Spec};

const STOPPED: &str = "events = [\"stopped\"]";
const ATTENTION: &str = "events = [\"attention\"]";

/// Half a minute passes, and the watcher looks.
async fn look(phone: &mut Phone) {
    phone.world.advance(30);
    phone.step().await;
}

/// The news server goes down, or comes back, and a job finds out.
async fn news(phone: &Phone, up: bool) {
    phone.world.news.set_faults(Faults {
        close_new_sessions: !up,
        ..Faults::default()
    });
}

fn is_up(phone: &Phone) -> bool {
    let seen = phone.world.app.server_status().get("news");
    matches!(seen, Some(seen) if matches!(seen.probe, Probe::Ok { .. }))
}

async fn a_job_finds_out(phone: &Phone) {
    let status = phone.world.app.server_status();
    let server = status.servers().remove(0);
    let found = server_status::probe(&server.target()).await;
    status.record(&server.name, server.login, found);
}

/// A phone that is told of services, whose news server works.
async fn working() -> Phone {
    let mut phone = Phone::start(Spec::new(&[]), &destination("Phone", STOPPED)).await;
    a_job_finds_out(&phone).await;
    assert!(is_up(&phone));
    for _ in 0..6 {
        look(&mut phone).await;
    }
    assert_eq!(phone.asked(), 0, "that it works is no news");
    phone
}

fn titles(phone: &Phone) -> Vec<String> {
    let messages = phone.messages();
    messages.iter().map(|m| said(m).0.to_owned()).collect()
}

/// Down until it was told of, then up until that was.
async fn a_stop_and_its_end(phone: &mut Phone) {
    news(phone, false).await;
    a_job_finds_out(phone).await;
    for _ in 0..6 {
        look(phone).await;
    }
    news(phone, true).await;
    a_job_finds_out(phone).await;
    for _ in 0..6 {
        look(phone).await;
    }
}

#[tokio::test]
async fn a_server_that_stops_for_a_minute_is_no_message() {
    let mut phone = working().await;
    news(&phone, false).await;
    a_job_finds_out(&phone).await;
    let status = phone.world.app.server_status().clone();
    let before = status.mark();
    look(&mut phone).await;
    // A look asks a server nothing while the question of the look before is still on its way.
    eventually("the server is found to be down again", || {
        status.mark() != before
    })
    .await;
    news(&phone, true).await;
    look(&mut phone).await;
    // The watcher itself had the server asked again: no job runs, and the check of every failing
    // server is two minutes away.
    eventually("the server is known to be back", || is_up(&phone)).await;
    for _ in 0..12 {
        look(&mut phone).await;
    }
    assert_eq!(phone.asked(), 0);
}

#[tokio::test]
async fn a_server_that_stops_for_three_minutes_is_one_message_and_one_when_it_works_again() {
    let mut phone = working().await;
    news(&phone, false).await;
    a_job_finds_out(&phone).await;
    for _ in 0..6 {
        look(&mut phone).await;
    }
    let messages = phone.messages();
    assert_eq!(messages.len(), 1);
    let (title, body) = said(&messages[0]);
    assert_eq!(title, "news stopped working");
    assert!(body.starts_with("Could not reach 127.0.0.1:"), "{body}");
    let link = format!("{SITE}/settings/servers");
    assert_eq!(messages[0].field("url"), Some(link.as_str()));

    // A restart in the middle says nothing a second time.
    phone.notify = Notify::new(phone.world.app.clone());
    for _ in 0..20 {
        look(&mut phone).await;
    }
    assert_eq!(phone.asked(), 1);

    news(&phone, true).await;
    a_job_finds_out(&phone).await;
    for _ in 0..6 {
        look(&mut phone).await;
    }
    assert_eq!(titles(&phone), ["news stopped working", "news works again"]);
    assert_eq!(said(&phone.messages()[1]).1, "News server");
}

#[tokio::test]
async fn a_server_that_came_back_while_fusenet_was_down_is_said_to_work() {
    let mut phone = working().await;
    news(&phone, false).await;
    a_job_finds_out(&phone).await;
    for _ in 0..6 {
        look(&mut phone).await;
    }
    news(&phone, true).await;
    a_job_finds_out(&phone).await;
    phone.notify = Notify::new(phone.world.app.clone());
    for _ in 0..6 {
        look(&mut phone).await;
    }
    assert_eq!(titles(&phone), ["news stopped working", "news works again"]);
}

#[tokio::test]
async fn a_server_that_flaps_is_told_of_once_in_the_hour() {
    let mut phone = working().await;
    a_stop_and_its_end(&mut phone).await;
    assert_eq!(phone.asked(), 2);
    for _ in 0..4 {
        a_stop_and_its_end(&mut phone).await;
    }
    assert_eq!(phone.asked(), 2, "{:?}", titles(&phone));
}

/// Forty minutes down and forty up, for a month. What a phone is told gets less and less, and a stop
/// that lasts is told of all the same.
#[tokio::test]
async fn a_server_that_flaps_for_weeks_is_told_of_less_and_less_and_a_stop_that_lasts_is_not_missed()
 {
    let mut phone = Phone::start(Spec::new(&[]), &destination("Phone", STOPPED)).await;
    let service = Service::NewsServer("elsewhere".into());
    let stopped = || Event::Stopped {
        service: service.clone(),
        why: "No answer.".into(),
    };
    let mut days = Vec::new();
    for _ in 0..30 {
        let before = phone.asked();
        for half in 0..36 {
            phone
                .happens(if half % 2 == 0 {
                    stopped()
                } else {
                    Event::Works {
                        service: service.clone(),
                    }
                })
                .await;
            for _ in 0..8 {
                phone.world.advance(300);
                phone.step().await;
            }
        }
        days.push(phone.asked() - before);
    }
    assert!(days[0] <= 10, "{days:?}");
    assert!(days[7..].iter().all(|day| *day <= 2), "{days:?}");
    assert_eq!(
        phone.asked() % 2,
        0,
        "each stop that was told of has its end"
    );

    let before = phone.asked();
    phone.happens(stopped()).await;
    for _ in 0..(7 * 12) {
        phone.world.advance(300);
        phone.step().await;
    }
    assert_eq!(phone.asked(), before + 1, "it is down for seven hours");
}

#[tokio::test]
async fn an_indexer_that_refuses_the_key_is_a_message_and_one_that_fails_once_is_none() {
    let mut phone = Phone::start(Spec::new(&[]), &destination("Phone", STOPPED)).await;
    let refuses = |status, code, description: &str| IndexerFaults {
        error: Some(ErrorReply {
            status,
            code,
            description: description.to_owned(),
        }),
        ..IndexerFaults::default()
    };
    let show = FakeShow::new(OFFICE, "The Office", Some("2005-03-24")).episode(
        1,
        1,
        "Pilot",
        Some(phone.world.now() - 30 * DAY),
    );
    phone.world.tvmaze.set_shows(vec![show]);
    phone.world.indexer.set_faults(refuses(503, 900, "down"));
    phone.world.add_all(OFFICE).await;
    phone.world.step().await;
    for _ in 0..8 {
        look(&mut phone).await;
    }
    assert_eq!(phone.asked(), 0, "it was asked once and failed once");

    phone
        .world
        .indexer
        .set_faults(refuses(200, 100, "Incorrect user credentials"));
    phone.world.advance(3_600);
    phone.world.step().await;
    for _ in 0..8 {
        look(&mut phone).await;
    }
    let messages = phone.messages();
    assert_eq!(titles(&phone), ["Fake stopped working"]);
    assert_eq!(said(&messages[0]).1, "The API key was refused.");
}

#[tokio::test]
async fn a_disk_with_no_room_and_an_app_out_of_step_are_told_of_once() {
    let app = "\n[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://127.0.0.1:1\"\n\
               api_key = \"k\"\nfusenet_url = \"http://127.0.0.1:2\"\ncategory = \"gone\"\n";
    let to = format!("{}{app}", destination("Phone", ATTENTION));
    let spec = Spec {
        downloads: "download_free = \"5G\"\n",
        ..Spec::new(&[])
    };
    let mut phone = Phone::start(spec, &to).await;
    phone.world.store.set_disk_pause(true).await.unwrap();
    for _ in 0..20 {
        look(&mut phone).await;
    }
    let messages = phone.messages();
    let mut told: Vec<_> = messages.iter().map(said).collect();
    told.sort_unstable();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(
        told[0],
        ("Downloads are paused", "Less than 4.7 GB is free.")
    );
    assert_eq!(told[1].0, "Sonarr is out of step");
    assert!(told[1].1.contains("the category gone"), "{told:?}");

    // It fills up again within six hours: the same matter.
    phone.world.store.set_disk_pause(false).await.unwrap();
    look(&mut phone).await;
    phone.world.store.set_disk_pause(true).await.unwrap();
    for _ in 0..4 {
        look(&mut phone).await;
    }
    assert_eq!(phone.asked(), 2);
}

/// Every server is turned off, which the downloader that runs cannot take: it goes on with those it
/// had, and that waits for a person.
#[tokio::test]
async fn servers_the_downloader_refuses_are_told_of_once() {
    let to = destination("Phone", ATTENTION);
    let mut phone = Phone::start(Spec::new(&[]), &to).await;
    look(&mut phone).await;
    let turn = |on: bool| {
        let writer = phone.world.app.writer().clone();
        async move {
            let edit = writer.edit(move |document| {
                document["server"][0]["enabled"] = on.into();
            });
            edit.await.unwrap();
        }
    };
    turn(false).await;
    let why = phone.world.live.engine_error().unwrap();
    for _ in 0..6 {
        look(&mut phone).await;
    }
    let messages = phone.messages();
    assert_eq!(messages.len(), 1);
    let (title, body) = said(&messages[0]);
    assert_eq!((title, body), ("Downloads cannot start", why.as_str()));
}

#[tokio::test]
async fn a_service_still_down_is_reported_each_week_even_across_a_restart() {
    let mut phone = working().await;
    news(&phone, false).await;
    a_job_finds_out(&phone).await;
    for _ in 0..5 {
        look(&mut phone).await;
    }
    assert_eq!(titles(&phone), ["news stopped working"]);
    let mut last = phone.world.now();
    for week in 1..=2 {
        if week == 2 {
            phone.world.advance(3 * DAY);
            phone.notify = Notify::new(phone.world.app.clone());
            for _ in 0..5 {
                look(&mut phone).await;
            }
        }
        let before = last + 7 * DAY - 30;
        phone.world.advance(before - phone.world.now());
        phone.step().await;
        assert_eq!(phone.asked(), week, "no early reminder");
        for _ in 0..5 {
            look(&mut phone).await;
        }
        assert_eq!(phone.asked(), week + 1, "week {week}");
        last = phone.world.now();
    }
    news(&phone, true).await;
    a_job_finds_out(&phone).await;
    for _ in 0..5 {
        look(&mut phone).await;
    }
    phone.world.advance(8 * DAY);
    for _ in 0..5 {
        look(&mut phone).await;
    }
    assert_eq!(
        titles(&phone),
        [
            "news stopped working",
            "news stopped working",
            "news stopped working",
            "news works again"
        ]
    );
}

#[test]
fn stops_recorded_by_a_clock_that_was_ahead_do_not_delay_a_new_alert() {
    use fusenet_server::domain::Timestamp;
    use fusenet_server::notify::window::{Verdict, judge};
    use fusenet_server::store::{NoticeTopic, WaitingEvent};

    let at = Timestamp::from_secs;
    let service = Service::NewsServer("news".into());
    let stopped = Event::Stopped {
        service: service.clone(),
        why: "No answer.".into(),
    };
    let topic = NoticeTopic {
        told: Some((at(0), Event::Works { service })),
        stops: vec![at(-600), at(DAY), at(2 * DAY)],
        waiting: vec![WaitingEvent {
            id: 1,
            at: at(600),
            event: stopped.clone(),
        }],
    };
    assert_eq!(judge(&topic, at(3600)), Verdict::Tell(stopped));
}
