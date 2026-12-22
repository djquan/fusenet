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
//! [`trouble`] says so under Needs attention.

pub mod transport;
pub mod window;

use std::sync::Arc;
use std::time::Duration;

use fusenet_config::Destination;
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::domain::Timestamp;
use crate::settings::Snapshot;
use crate::store::{ClaimedMessage, StoreError};
use transport::{Outgoing, SendError, Transport};
use window::Verdict;

/// How often the task looks for events and messages.
const TICK: Duration = Duration::from_secs(5);

/// How many times a message is tried.
const MOST_TRIES: u32 = 5;

/// How long after a try the next one is made, in seconds, by the tries so far.
const RETRY_AFTER: [i64; 4] = [60, 300, 1_800, 7_200];

/// How old what a message tells of may be, in seconds: a day. An older one is given up.
const STALE_SECS: i64 = 86_400;

/// How often what is over is pruned, in seconds.
const PRUNE_EVERY: i64 = 3_600;

/// The task that turns events into messages and sends them.
pub struct Notify {
    app: AppState,
    pruned: Option<Timestamp>,
}

impl Notify {
    /// The task of `app`. It reads the time the indexers read.
    pub fn new(app: AppState) -> Self {
        Self { app, pruned: None }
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
        self.route(&snap, now).await?;
        let on: Vec<String> = wanting(&snap).map(|to| to.name.clone()).collect();
        self.app.store().forget_messages_but(on).await?;
        self.send_due(&snap, now).await?;
        if self
            .pruned
            .is_none_or(|at| now.secs() - at.secs() >= PRUNE_EVERY)
        {
            self.app.store().prune_notices(now).await?;
            self.pruned = Some(now);
        }
        Ok(())
    }

    async fn route(&self, snap: &Snapshot, now: Timestamp) -> Result<(), StoreError> {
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
                    .map(|to| to.name.clone())
                    .collect()
            });
            let ids = topic.waiting.iter().map(|event| event.id).collect();
            store.route_notices(ids, told, to, now).await?;
        }
        Ok(())
    }

    /// Sends the messages that are due, one after the other. A destination this version has no
    /// transport for keeps its messages waiting.
    async fn send_due(&self, snap: &Arc<Snapshot>, now: Timestamp) -> Result<(), StoreError> {
        let store = self.app.store();
        let reached: Vec<(&Destination, Transport)> = wanting(snap)
            .filter_map(|to| Some((to, Transport::of(to)?)))
            .collect();
        let names: Vec<String> = reached.iter().map(|(to, _)| to.name.clone()).collect();
        if names.is_empty() {
            return Ok(());
        }
        while let Some(message) = store
            .claim_message(names.clone(), now, MOST_TRIES, retry_after)
            .await?
        {
            let Some((_, transport)) = reached
                .iter()
                .find(|(to, _)| to.name == message.destination)
            else {
                continue;
            };
            let sent = if now.secs() - message.at.secs() > STALE_SECS {
                Err(SendError::Refused("It is more than a day old.".to_owned()))
            } else {
                transport.send(snap, &outgoing(snap, &message)).await
            };
            match sent {
                Ok(()) => store.end_message(message.id, now, None).await?,
                Err(SendError::Later(why)) if message.tries < MOST_TRIES => {
                    tracing::info!(destination = %message.destination, %why, "a notification is sent again later");
                }
                Err(SendError::Later(why) | SendError::Refused(why)) => {
                    tracing::warn!(destination = %message.destination, %why, "a notification is given up");
                    store.end_message(message.id, now, Some(why)).await?;
                }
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

/// What a transport is given of a message: its words, and a link to its page when the settings
/// say where a phone reaches fusenet (`[web] public_url`).
fn outgoing(snap: &Snapshot, message: &ClaimedMessage) -> Outgoing {
    let told = message.event.told();
    let web = &snap.settings.web;
    Outgoing {
        link: web
            .public_url
            .as_ref()
            .map(|site| format!("{}{}", site.as_str(), told.path)),
        title: told.title,
        body: told.body,
        at: message.at,
    }
}

/// The destinations a message was given up for and that got none since, by their names in the
/// settings, each with why.
pub async fn trouble(app: &AppState, snap: &Snapshot) -> Vec<(String, String)> {
    if snap.settings.notify.is_empty() {
        return Vec::new();
    }
    let unreached = app.store().unreached_destinations().await;
    let unreached = unreached.unwrap_or_else(|error| {
        tracing::warn!(%error, "the notifications that were given up could not be read");
        Default::default()
    });
    unreached
        .into_iter()
        .filter(|(name, _)| wanting(snap).any(|to| to.name == *name))
        .collect()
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
