//! What stops, works again and waits for a person, read as the System page reads it. The task
//! looks every [`LOOK_EVERY`] seconds and writes an event for what changed; whether that is news is
//! [`window::judge`](super::window::judge)'s to say.
//!
//! What was seen is not kept over a restart. The first look writes down what is wrong then, and
//! each service that works, which ends a stop that was told of before.

use std::collections::BTreeMap;

use super::window::{SETTLED_SECS, STILL_SECS};
use crate::app::AppState;
use crate::domain::PauseReason;
use crate::domain::Timestamp;
use crate::domain::notice::{Event, Matter, Service};
use crate::http::ui::fmt;
use crate::indexers::Overview;
use crate::indexers::health::Hold;
use crate::server_status::Probe;
use crate::settings::Snapshot;

/// How often the task looks, in seconds.
pub(super) const LOOK_EVERY: i64 = 30;

/// How a service is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Its last answer was good.
    Works,
    /// It does not work, for this reason.
    Stopped(String),
}

/// What one look saw. A service of which nothing is known, or not enough to say, is not in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// The news servers and the indexers that are on.
    pub services: BTreeMap<Service, State>,
    /// What waits for a person, in words.
    pub matters: BTreeMap<Matter, String>,
}

/// What happened between two looks.
pub fn changes(before: &Health, now: &Health) -> Vec<Event> {
    let services = now.services.iter().filter_map(|(service, state)| {
        let was = before.services.get(service);
        let service = service.clone();
        match (was, state) {
            (Some(State::Works), State::Works) | (Some(State::Stopped(_)), State::Stopped(_)) => {
                None
            }
            (_, State::Works) => Some(Event::Works { service }),
            (_, State::Stopped(why)) => Some(Event::Stopped {
                service,
                why: why.clone(),
            }),
        }
    });
    let new = |(about, text): &(&Matter, &String)| {
        before
            .matters
            .get(*about)
            .is_none_or(|was| **about == Matter::Library && was != *text)
    };
    let matters = now.matters.iter().filter(new);
    services
        .chain(matters.map(|(about, text)| Event::Attention {
            about: about.clone(),
            text: text.clone(),
        }))
        .collect()
}

/// What an indexer's record says of it. One request that failed is not a stop: indexers are asked
/// seldom, so the next answer may be a quarter of an hour away. Two failures that far apart are,
/// and so is a refused key. A hold that ran out says nothing until the indexer is asked again, and
/// neither does one that was never reached.
fn of_indexer(seen: &Overview) -> Option<State> {
    let why = || seen.last_error.clone().unwrap_or_default();
    match (seen.hold, seen.failures) {
        (Some(Hold::Auth), _) => Some(State::Stopped(why())),
        (Some(Hold::Backoff { .. }), Some(failed))
            if failed.last - failed.first >= SETTLED_SECS =>
        {
            Some(State::Stopped(why()))
        }
        (None, _) if seen.last_error.is_none() && seen.caps.is_some() => Some(State::Works),
        _ => None,
    }
}

/// The watcher: what it saw last, and since when each news server fails.
#[derive(Debug, Default)]
pub(super) struct Watcher {
    seen: Health,
    looked: Option<Timestamp>,
    failing: BTreeMap<String, Timestamp>,
    /// The last stop told of each service that is still down.
    stopped: BTreeMap<Service, Timestamp>,
}

impl Watcher {
    /// The last message on a topic, including a stop told of before a restart.
    pub(super) fn remember_stop(&mut self, service: Service, at: Timestamp) {
        self.stopped.insert(service, at);
    }

    /// What happened since the last look, when it is time for another.
    pub(super) async fn look(
        &mut self,
        app: &AppState,
        snap: &Snapshot,
        now: Timestamp,
    ) -> Vec<Event> {
        let due = |at: Timestamp| !(0..LOOK_EVERY).contains(&(now.secs() - at.secs()));
        if !self.looked.is_none_or(due) {
            return Vec::new();
        }
        self.looked = Some(now);
        let health = health(app, snap).await;
        self.ask_again(app, &health, now);
        let mut events = changes(&self.seen, &health);
        self.stopped.retain(|service, at| {
            let Some(State::Stopped(why)) = health.services.get(service) else {
                return false;
            };
            if (0..STILL_SECS).contains(&now.secs().saturating_sub(at.secs())) {
                return true;
            }
            // Wait for the reminder to be routed before setting another deadline.
            if matches!(self.seen.services.get(service), Some(State::Stopped(_))) {
                events.push(Event::Stopped {
                    service: service.clone(),
                    why: why.clone(),
                });
            }
            false
        });
        self.seen = health;
        events
    }

    /// Has a news server that began to fail probed again at each look until its window is over, so
    /// that one that is back within it is known to be. After that it is probed as often as every
    /// failing server is.
    fn ask_again(&mut self, app: &AppState, health: &Health, now: Timestamp) {
        let failing =
            health
                .services
                .iter()
                .filter_map(|(service, state)| match (service, state) {
                    (Service::NewsServer(name), State::Stopped(_)) => Some(name.clone()),
                    _ => None,
                });
        self.failing = failing
            .map(|name| {
                let since = self.failing.get(&name).copied().unwrap_or(now);
                (name, since)
            })
            .collect();
        let fresh = |since: &Timestamp| now.secs() - since.secs() < SETTLED_SECS;
        if self.failing.values().any(fresh) {
            app.server_status().recheck();
        }
    }
}

async fn health(app: &AppState, snap: &Snapshot) -> Health {
    let mut health = Health::default();
    for server in app.server_status().servers() {
        let state = match app.server_status().get(&server.name).map(|seen| seen.probe) {
            Some(Probe::Ok { .. }) => State::Works,
            Some(Probe::Failed(problem)) => State::Stopped(problem.text),
            None => continue,
        };
        health
            .services
            .insert(Service::NewsServer(server.name), state);
    }
    let overviews = app.indexers().overview(snap).await;
    for cfg in snap.settings.indexers.iter().filter(|cfg| cfg.enabled) {
        let seen = overviews.iter().find(|seen| seen.id == cfg.id.get());
        if let Some(state) = seen.and_then(of_indexer) {
            let service = Service::Indexer(cfg.name.clone());
            health.services.insert(service, state);
        }
    }
    for about in [Matter::Disk, Matter::Engine, Matter::Library] {
        if let Ok(Some(summary)) = current(app, snap, &about).await {
            health.matters.insert(about, summary);
        }
    }
    for (name, why) in app.apps().trouble() {
        health.matters.insert(Matter::App(name), why);
    }
    health
}

/// Recheck state alerts before a deferred send. Service transitions are
/// separate events and retain their history for logging destinations.
pub(super) async fn current(
    app: &AppState,
    snap: &Snapshot,
    about: &Matter,
) -> Result<Option<String>, crate::store::StoreError> {
    Ok(match about {
        Matter::Library => return crate::collect::maintenance::attention(app, snap).await,
        Matter::Engine => app.live().engine_error(),
        Matter::App(app_name) => app
            .apps()
            .trouble()
            .into_iter()
            .find_map(|(name, why)| (&name == app_name).then_some(why)),
        Matter::Disk => app
            .store()
            .pause_state()
            .await?
            .has(PauseReason::Disk)
            .then(|| {
                let limit = snap.settings.downloads.download_free;
                let limit = fmt::bytes(limit.map_or(0, |limit| limit.bytes()));
                format!("Less than {limit} is free.")
            }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::FailureSpan;

    fn server(name: &str) -> Service {
        Service::NewsServer(name.to_owned())
    }

    fn health(services: &[(&str, State)], matters: &[(Matter, &str)]) -> Health {
        Health {
            services: services
                .iter()
                .map(|(name, state)| (server(name), state.clone()))
                .collect(),
            matters: matters
                .iter()
                .map(|(about, text)| (about.clone(), (*text).to_owned()))
                .collect(),
        }
    }

    fn down() -> State {
        State::Stopped("No answer.".into())
    }

    #[test]
    fn a_change_of_state_is_an_event_and_a_state_that_stays_is_none() {
        let works = health(&[("a", State::Works)], &[]);
        let stopped = health(&[("a", down())], &[]);
        let gone = health(&[], &[]);
        let stops = [Event::Stopped {
            service: server("a"),
            why: "No answer.".into(),
        }];
        let again = [Event::Works {
            service: server("a"),
        }];
        assert_eq!(changes(&works, &stopped), stops);
        assert_eq!(changes(&stopped, &works), again);
        assert_eq!(changes(&works, &works), []);
        let other_reason = health(&[("a", State::Stopped("Refused.".into()))], &[]);
        assert_eq!(changes(&stopped, &other_reason), []);
        assert_eq!(changes(&stopped, &gone), [], "turned off or deleted");
        assert_eq!(changes(&gone, &stopped), stops, "the first look");
        assert_eq!(changes(&gone, &works), again, "the first look");
    }

    #[test]
    fn a_matter_is_an_event_when_it_begins() {
        let none = health(&[], &[]);
        let full = health(&[], &[(Matter::Disk, "Full.")]);
        let two = health(
            &[],
            &[
                (Matter::Disk, "Fuller."),
                (Matter::App("Sonarr".into()), "No."),
            ],
        );
        let begun = |about, text: &str| Event::Attention {
            about,
            text: text.into(),
        };
        assert_eq!(changes(&none, &full), [begun(Matter::Disk, "Full.")]);
        assert_eq!(
            changes(&full, &two),
            [begun(Matter::App("Sonarr".into()), "No.")]
        );
        assert_eq!(changes(&two, &none), [], "it is over");
    }

    #[test]
    fn an_indexer_stopped_when_it_failed_twice_two_minutes_apart_or_refused_the_key() {
        let seen = |hold, span: Option<(i64, i64)>, error: Option<&str>| Overview {
            hold,
            failures: span.map(|(first, last)| FailureSpan { first, last }),
            last_error: error.map(str::to_owned),
            caps: Some(fusenet_newznab::Caps::default()),
            ..Overview::default()
        };
        let backoff = Some(Hold::Backoff { until: 900 });
        let bad = Some("No.");
        let stopped = Some(State::Stopped("No.".into()));
        assert_eq!(of_indexer(&seen(backoff, Some((0, 0)), bad)), None);
        assert_eq!(of_indexer(&seen(backoff, Some((0, 119)), bad)), None);
        assert_eq!(of_indexer(&seen(backoff, Some((0, 120)), bad)), stopped);
        assert_eq!(of_indexer(&seen(Some(Hold::Auth), None, bad)), stopped);
        let limit = Some(Hold::Limit { until: 900 });
        assert_eq!(of_indexer(&seen(limit, Some((0, 900)), bad)), None);
        assert_eq!(
            of_indexer(&seen(None, None, bad)),
            None,
            "its hold ran out, and it was not asked since"
        );
        assert_eq!(of_indexer(&seen(None, None, None)), Some(State::Works));
        assert_eq!(of_indexer(&Overview::default()), None, "never asked");
    }
}
