//! Notifications: `fusenet serve` tells a phone what happened (`docs/features/plan.md`).
//!
//! ```text
//!   Event (domain::notice) ─► the outbox (store::notices) ─► rules ─► the outbox ─► Transport
//!   what happened, as data    in the commit it happened in   who wants  a message    how it is
//!                                                            its kind   for each     reached
//! ```
//!
//! The three know nothing of each other. An event does not say who is told, a rule is the kinds a
//! `[[notify]]` lists, and a transport is given a [`Told`](crate::domain::notice::Told) and an
//! address. [`Notify`] is the task between them: it joins the events of one topic once their
//! window is over ([`window`]), makes a message for each destination that wants them, and sends
//! each, a few times at most. Nothing waits for it: what cannot be sent is given up, and
//! [`trouble`] says so under Needs attention. It also watches what no commit tells of: a service
//! that stops, a full disk, an app out of step ([`health`]).

mod discord;
pub mod health;
mod plex;
pub mod pushover;
mod telegram;
pub mod transport;
mod webhook;
pub mod window;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use fusenet_config::Destination;
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::domain::Timestamp;
use crate::domain::notice::Event;
use crate::redact::Redactor;
use crate::settings::Snapshot;
use crate::store::{ClaimedMessage, StoreError};
use transport::{Clients, Outgoing, SendError, Transport};
use window::Verdict;

/// How often the task looks for events and messages.
const TICK: Duration = Duration::from_secs(5);

/// How long one call to a service may take.
const SEND_TIME: Duration = Duration::from_secs(10);

/// How many times a message is tried.
const MOST_TRIES: u32 = 5;

/// How long after a try the next one is made, in seconds, by the tries so far.
const RETRY_AFTER: [i64; 4] = [60, 300, 1_800, 7_200];

/// How old what a message tells of may be, in seconds: a day. An older one, which waits only when
/// fusenet did not run, is forgotten: it says nothing of the destination.
const STALE_SECS: i64 = 86_400;

/// Extra time for a retry, a replacement, or an acknowledgement.
const FAILURE_GRACE: i64 = 300;

/// How often what is over is pruned, in seconds.
const PRUNE_EVERY: i64 = 3_600;

/// The task that turns events into messages and sends them.
pub struct Notify {
    app: AppState,
    clients: Option<Clients>,
    watcher: health::Watcher,
    pruned: Option<Timestamp>,
}

impl Notify {
    /// The task of `app`. It reads the time the indexers read.
    pub fn new(app: AppState) -> Self {
        let clients = Clients::new(app.live().redactor())
            .inspect_err(|error| tracing::error!(%error, "no notification can be sent"))
            .ok();
        Self {
            app,
            clients,
            watcher: health::Watcher::default(),
            pruned: None,
        }
    }

    /// Starts the task. It ends when the store closes.
    pub fn spawn(mut self) -> JoinHandle<()> {
        tokio::spawn(async move {
            while self.step().await {
                tokio::time::sleep(TICK).await;
            }
        })
    }

    /// Looks once: routes the events whose window is over and sends the messages that are due.
    /// Says `false` when the store has closed and the server is stopping. What fails otherwise is
    /// logged, and the next step finds it where it was.
    pub async fn step(&mut self) -> bool {
        match self.look().await {
            Err(StoreError::Closed) => false,
            Err(error) => {
                tracing::warn!(%error, "the notifications could not be dealt with");
                true
            }
            Ok(()) => true,
        }
    }

    async fn look(&mut self) -> Result<(), StoreError> {
        let snap = self.app.snapshot();
        let now = self.app.indexers().clock().now();
        for event in self.watcher.look(&self.app, &snap, now).await {
            self.app.store().add_notice(event, now).await?;
        }
        self.route(&snap, now).await?;
        let on: Vec<String> = wanting(&snap).map(|to| to.name.clone()).collect();
        let since = Timestamp::from_secs(now.secs().saturating_sub(STALE_SECS));
        if !self.app.store().waiting_messages().await?.is_empty() {
            self.app.store().forget_messages(on, since).await?;
            self.send_due(&snap, now).await?;
        }
        if self
            .pruned
            .is_none_or(|at| now.secs() - at.secs() >= PRUNE_EVERY)
        {
            self.app.store().prune_notices(now).await?;
            self.pruned = Some(now);
        }
        Ok(())
    }

    async fn route(&mut self, snap: &Snapshot, now: Timestamp) -> Result<(), StoreError> {
        let store = self.app.store();
        for topic in store.notice_topics().await? {
            let told = match window::judge(&topic, now) {
                Verdict::Wait => continue,
                Verdict::NoNews => None,
                Verdict::Tell(event) => Some(event),
            };
            let to = told.as_ref().map_or_else(Vec::new, |event| {
                wanting(snap)
                    .filter(|to| to.events.contains(&event.kind()))
                    .map(|to| {
                        let due = if to.unresolved_only
                            && matches!(event, Event::DownloadsFailed { .. })
                        {
                            Timestamp::from_secs(now.secs().saturating_add(FAILURE_GRACE))
                        } else {
                            now
                        };
                        (to.name.clone(), due)
                    })
                    .collect()
            });
            let ids = topic.waiting.iter().map(|event| event.id).collect();
            // After a restart the first observation may repeat a stop already
            // told of. Keep the original reminder date in that case.
            let stopped = match (&told, topic.told) {
                (Some(Event::Stopped { service, .. }), _) => Some((service.clone(), now)),
                (None, Some((at, Event::Stopped { service, .. }))) => Some((service, at)),
                _ => None,
            };
            if store.schedule_notices(ids, told, to, now).await?
                && let Some((service, at)) = stopped
            {
                self.watcher.remember_stop(service, at);
            }
        }
        Ok(())
    }

    /// Sends the messages that are due, one after the other. A destination whose service does not
    /// answer is left until the next step, so that many messages for it do not keep the others
    /// waiting, and none of them spends a try on an outage that is known.
    async fn send_due(&self, snap: &Arc<Snapshot>, now: Timestamp) -> Result<(), StoreError> {
        let Some(clients) = &self.clients else {
            return Ok(());
        };
        let store = self.app.store();
        let mut reached: BTreeMap<&str, &Destination> =
            wanting(snap).map(|to| (to.name.as_str(), to)).collect();
        while !reached.is_empty() {
            let names = reached.keys().map(|name| (*name).to_owned()).collect();
            let Some(message) = store
                .claim_message(names, now, MOST_TRIES, retry_after)
                .await?
            else {
                break;
            };
            let Some(to) = reached.get(message.destination.as_str()) else {
                continue;
            };
            if !to.events.contains(&message.event.kind()) {
                store.discard_message(message.id).await?;
                continue;
            }
            let message =
                if to.unresolved_only && matches!(message.event, Event::DownloadsFailed { .. }) {
                    let Some(message) = store.unresolved(message).await? else {
                        continue;
                    };
                    message
                } else {
                    message
                };
            let sent = match Transport::of(clients, snap, to) {
                Ok(transport) => {
                    let outgoing = outgoing(
                        snap,
                        self.app.live().redactor(),
                        &message,
                        to.unresolved_only,
                    );
                    transport.send(&outgoing).await
                }
                Err(error) => Err(error),
            };
            let Err(error) = sent else {
                store.end_message(message.id, now, None).await?;
                continue;
            };
            let destination = message.destination.as_str();
            let later = matches!(error, SendError::Later(_));
            if later {
                reached.remove(destination);
            }
            if later && message.tries < MOST_TRIES {
                tracing::info!(
                    destination,
                    why = error.why(),
                    "a notification is sent again later"
                );
            } else {
                tracing::warn!(destination, why = error.why(), "a notification is given up");
                let why = error.why().to_owned();
                store.end_message(message.id, now, Some(why)).await?;
            }
        }
        Ok(())
    }
}

/// The destinations that are turned on.
fn wanting(snap: &Snapshot) -> impl Iterator<Item = &Destination> {
    snap.settings.notify.iter().filter(|to| to.enabled)
}

/// How long after the try number `tries` the next one is.
fn retry_after(tries: u32) -> i64 {
    let last = RETRY_AFTER.len() - 1;
    let index = usize::try_from(tries.saturating_sub(1)).unwrap_or(last);
    RETRY_AFTER[index.min(last)]
}

/// What a transport is given of a message: its words with every key blanked, as a log line has
/// them, and a link to its page when the settings say where a phone reaches fusenet
/// (`[web] public_url`).
fn outgoing(
    snap: &Snapshot,
    redactor: &Redactor,
    message: &ClaimedMessage,
    unresolved_only: bool,
) -> Outgoing {
    let told = if unresolved_only {
        message.event.grouped()
    } else {
        message.event.told()
    };
    Outgoing {
        kind: message.event.kind().name(),
        title: redactor.redact(&told.title).into_owned(),
        body: redactor.redact(&told.body).into_owned(),
        link: link(snap, &told.path),
        at: message.at,
    }
}

fn link(snap: &Snapshot, path: &str) -> Option<String> {
    let site = snap.settings.web.public_url.as_ref()?;
    Some(format!("{}{path}", site.as_str()))
}

/// Sends a message that says only that it is a test, through a service as a form describes it.
pub async fn test(app: &AppState, snap: &Snapshot, transport: &Transport) -> Result<(), SendError> {
    transport.check().await?;
    transport
        .send(&Outgoing {
            kind: "test",
            title: "fusenet".to_owned(),
            body: "Test".to_owned(),
            link: link(snap, "/settings/notifications"),
            at: app.indexers().clock().now(),
        })
        .await
}

/// The destinations a message was given up for and that got none since, by their names in the
/// settings, each with why.
pub async fn trouble(app: &AppState, snap: &Snapshot) -> Vec<(String, String)> {
    if snap.settings.notify.is_empty() {
        return Vec::new();
    }
    let names = wanting(snap).map(|to| to.name.clone()).collect();
    let unreached = app.store().unreached_destinations(names).await;
    let unreached = unreached.unwrap_or_else(|error| {
        tracing::warn!(%error, "the notifications that were given up could not be read");
        Default::default()
    });
    unreached.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_tried_again_after_a_minute_then_five_then_half_an_hour_then_two_hours() {
        let waits: Vec<i64> = (1..=5).map(retry_after).collect();
        assert_eq!(waits, [60, 300, 1_800, 7_200, 7_200]);
    }
}
