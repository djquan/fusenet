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

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use fusenet_config::Destination;
use tokio::task::JoinHandle;

use crate::app::AppState;
use crate::automation::zone::Zone;
use crate::domain::Timestamp;
use crate::domain::notice::{Event, Matter, cut, plain};
use crate::redact::Redactor;
use crate::settings::Snapshot;
use crate::store::{ClaimedMessage, NoticeTarget, StoreError};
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
        let mut waiting = self.app.store().backlogs().await?;
        if !waiting.is_empty() {
            let snap = self.app.snapshot();
            let since = wanting(&snap)
                .map(|to| oldest(to, now))
                .min()
                .unwrap_or(now);
            let stale = waiting.values().any(|queued| queued.oldest < since.secs());
            let mut ready = VecDeque::new();
            let zone = self.app.live().engine().zone();
            for to in wanting(&snap) {
                if let Some(queued) = waiting.remove(&to.name)
                    && let Some(timing) = delivery(to, now, &zone)
                    && queued.ready(now, timing.cutoff.unwrap_or(now), retry_after(MOST_TRIES))
                {
                    ready.push_back((to, queued.count));
                }
            }
            if stale || !waiting.is_empty() {
                let on = wanting(&snap).map(|to| to.name.clone()).collect();
                self.app.store().forget_messages(on, since).await?;
            }
            self.send_due(&snap, ready).await?;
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
                    .filter_map(|to| {
                        let recipient = snap.subscriptions.get(&to.name)?.recipient;
                        let due = if to.unresolved_only
                            && matches!(event, Event::DownloadsFailed { .. })
                        {
                            Timestamp::from_secs(now.secs().saturating_add(FAILURE_GRACE))
                        } else {
                            now
                        };
                        Some(NoticeTarget {
                            name: to.name.clone(),
                            due,
                            recipient: Some(recipient),
                        })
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

    /// A queued update can go stale during a hold or a transport retry.
    async fn review(
        &self,
        snap: &Snapshot,
        to: &Destination,
        now: Timestamp,
        mut message: ClaimedMessage,
    ) -> Result<Option<ClaimedMessage>, StoreError> {
        let store = self.app.store();
        if snap
            .subscriptions
            .get(&to.name)
            .is_none_or(|current| !current.accepts(&message.event, message.recipient))
            || message.at < oldest(to, now)
        {
            store.discard_message(message.id).await?;
            return Ok(None);
        }
        match &mut message.event {
            Event::DownloadsFailed { .. } if to.unresolved_only => {
                return store.unresolved(message).await;
            }
            Event::Attention { about, text }
                if *about == Matter::Library
                    || to.delivery != Default::default()
                    || to
                        .snooze_until
                        .is_some_and(|until| until > message.at.secs())
                    || message.tries > 1 =>
            {
                let current = health::current(&self.app, snap, about).await?;
                // A newer library summary has its own event and delivery window.
                let Some(current) =
                    current.filter(|fresh| *about != Matter::Library || fresh == text)
                else {
                    store.discard_message(message.id).await?;
                    return Ok(None);
                };
                *text = current;
            }
            _ => {}
        }
        Ok(Some(message))
    }

    /// A transport outage spends one try for this destination in this step.
    /// Recheck settings and the clock between sends. One slow service can take
    /// us into quiet hours or leave an old address disabled while it waits.
    async fn send_due(
        &self,
        snap: &Arc<Snapshot>,
        mut ready: VecDeque<(&Destination, u32)>,
    ) -> Result<(), StoreError> {
        let Some(clients) = &self.clients else {
            return Ok(());
        };
        let store = self.app.store();
        while let Some((to, waiting)) = ready.pop_front() {
            let now = self.app.indexers().clock().now();
            if !Arc::ptr_eq(snap, &self.app.snapshot()) {
                return Ok(());
            }
            let Some(timing) = delivery(to, now, &self.app.live().engine().zone()) else {
                continue;
            };
            let claimed = store
                .claim_delivery(to.name.clone(), now, MOST_TRIES, retry_after, timing.cutoff)
                .await?;
            if claimed.is_empty() {
                continue;
            }
            // Drain only what was waiting at this tick. After quiet hours
            // each destination gets a turn before any gets a second.
            let left = waiting.saturating_sub(claimed.len() as u32);
            let mut messages = Vec::with_capacity(claimed.len());
            for message in claimed {
                messages.extend(self.review(snap, to, now, message).await?);
            }
            let Some(first) = messages.first() else {
                if left > 0 {
                    ready.push_back((to, left));
                }
                continue;
            };
            // Reviewing a digest can cross the start of quiet hours. The
            // scheduler can also change zones without swapping the settings.
            let current = self.app.indexers().clock().now();
            let changed = !Arc::ptr_eq(snap, &self.app.snapshot());
            if changed || !timing.still_allowed(to, current, &self.app.live().engine().zone()) {
                store.defer_delivery(messages, now, retry_after).await?;
                if changed {
                    return Ok(());
                }
                continue;
            }
            let sent = match Transport::of(clients, snap, to) {
                Ok(transport) => {
                    let redactor = self.app.live().redactor();
                    let outgoing = if messages.len() == 1 {
                        outgoing(snap, redactor, first, to.unresolved_only)
                    } else {
                        digest(snap, redactor, &mut messages, to.unresolved_only, now)
                    };
                    transport.send(&outgoing).await
                }
                Err(error) => Err(error),
            };
            let destination = to.name.as_str();
            let later = matches!(sent, Err(SendError::Later(_)));
            let ended: Vec<_> = messages
                .iter()
                .filter(|m| !later || m.tries >= MOST_TRIES)
                .map(|m| m.id)
                .collect();
            if let Err(SendError::Later(why)) = &sent
                && ended.len() < messages.len()
            {
                tracing::info!(destination, %why, "a notification is sent again later");
            }
            if !ended.is_empty() {
                let error = sent.err().map(|error| {
                    tracing::warn!(destination, why = error.why(), "a notification is given up");
                    error.why().to_owned()
                });
                store.end_messages(ended, now, error).await?;
            }
            if !later && left > 0 {
                ready.push_back((to, left));
            }
        }
        Ok(())
    }
}

fn oldest(to: &Destination, now: Timestamp) -> Timestamp {
    // Allow a daily cutoff, an overnight hold and a one-day snooze to overlap.
    let delayed = to.delivery != Default::default()
        || to
            .snooze_until
            .is_some_and(|until| until >= now.secs().saturating_sub(STALE_SECS));
    let age = if delayed { 3 * STALE_SECS } else { STALE_SECS };
    Timestamp::from_secs(now.secs().saturating_sub(age))
}

struct Timing {
    cutoff: Option<Timestamp>,
}

impl Timing {
    fn still_allowed(&self, to: &Destination, now: Timestamp, zone: &Zone) -> bool {
        delivery(to, now, zone).is_some_and(|current| current.cutoff >= self.cutoff)
    }
}

/// A missing time zone holds scheduled deliveries without muting immediate ones.
/// Retry delays and snoozes are elapsed time even when the clocks change.
fn delivery(to: &Destination, now: Timestamp, zone: &Zone) -> Option<Timing> {
    if to.snooze_until.is_some_and(|until| until > now.secs()) {
        return None;
    }
    if to.delivery == Default::default() {
        return Some(Timing { cutoff: None });
    }
    let today = zone.today(now)?;
    if let Some((start, end)) = to.delivery.quiet {
        let held = if start < end {
            (start.minutes()..end.minutes()).contains(&today.minute)
        } else {
            today.minute >= start.minutes() || today.minute < end.minutes()
        };
        if held {
            return None;
        }
    }
    Some(Timing {
        cutoff: to.delivery.digest_at.map(|at| today.latest(at.minutes())),
    })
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
    let mut path = told.path;
    let action = match &message.event {
        Event::DownloadsFailed { jobs } if jobs.iter().all(|job| job.why.is_none()) => {
            path = "/movies/wanted".into();
            "Review wanted movies"
        }
        Event::DownloadsFailed { jobs } | Event::DownloadsFinished { jobs } => {
            if let [job] = jobs.as_slice()
                && let Some(id) = crate::domain::NzoId::parse(&job.job)
            {
                path = crate::http::ui::job_link(&id);
                "Review download"
            } else {
                "Review downloads"
            }
        }
        Event::EpisodesReady { .. } => "Open series",
        Event::MovieReady { .. } => "Open movie",
        Event::Stopped { .. } | Event::Works { .. } => "Review service",
        Event::Attention {
            about: Matter::Library,
            ..
        } => "Review files",
        Event::Attention { .. } => "Review issues",
    };
    Outgoing {
        action,
        kind: message.event.kind().name(),
        title: redactor.redact(&told.title).into_owned(),
        body: redactor.redact(&told.body).into_owned(),
        link: link(snap, &path),
        at: message.at,
    }
}

/// Summarize only after rechecking subscriptions and unresolved failures.
/// The link goes straight to the most urgent action, or Home for a mixed
/// delivery of completed downloads.
fn digest(
    snap: &Snapshot,
    redactor: &Redactor,
    messages: &mut [ClaimedMessage],
    unresolved_only: bool,
    now: Timestamp,
) -> Outgoing {
    const LINES: usize = 5;
    let mut lines = Vec::new();
    let mut action = "Open fusenet";
    let mut url = link(snap, "/");
    let urgent = |message: &ClaimedMessage| {
        matches!(
            message.event,
            Event::DownloadsFailed { .. } | Event::Attention { .. } | Event::Stopped { .. }
        )
    };
    messages.sort_by_key(|message| !urgent(message));
    for message in messages.iter().take(LINES) {
        let next = outgoing(snap, redactor, message, unresolved_only);
        if lines.is_empty() && urgent(message) {
            action = next.action;
            url = next.link;
        }
        lines.push(cut(&plain(&format!("{} · {}", next.title, next.body)), 165));
    }
    if messages.len() > LINES {
        lines.push(format!("and {} more", messages.len() - LINES));
    }
    Outgoing {
        kind: "digest",
        title: format!("Digest · {} updates", messages.len()),
        body: lines.join("\n"),
        link: url,
        action,
        at: now,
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
            action: "Open notifications",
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

    #[tokio::test]
    async fn local_quiet_hours_hold_both_occurrences_and_keep_the_first_digest_cutoff() {
        let zone = Zone::default().resolve("America/Los_Angeles").await;
        let mut to = fusenet_config::Settings::parse(
            "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\n\
             user_key = \"test\"\napp_token_env = \"TOKEN\"\n\
             quiet_start = \"22:00\"\nquiet_end = \"02:00\"\ndigest_at = \"01:30\"",
        )
        .unwrap()
        .notify
        .remove(0);
        let first = 1_793_521_800;
        let at = Timestamp::from_secs;
        for second in [first, first + 3600, first + 5399] {
            assert!(delivery(&to, at(second), &zone).is_none());
        }
        let morning = first + 5400;
        assert_eq!(
            delivery(&to, at(morning), &zone).unwrap().cutoff,
            Some(at(first))
        );
        let due = delivery(&to, at(morning), &zone).unwrap();
        assert!(due.still_allowed(&to, at(morning + 1), &zone));
        assert!(!due.still_allowed(&to, at(morning + 20 * 3600), &zone));
        // A zone edit moved the digest cutoff back before the selected batch.
        to.delivery.quiet = None;
        let west = Zone::default().resolve("Pacific/Honolulu").await;
        assert!(!due.still_allowed(&to, at(morning), &west));
        to.snooze_until = Some(morning + 1);
        assert!(delivery(&to, at(morning), &zone).is_none());
        assert!(delivery(&to, at(morning + 1), &zone).is_some());
        let missing = Zone::default().resolve("America/Missing").await;
        assert!(delivery(&to, at(morning + 1), &missing).is_none());
        to.delivery = Default::default();
        assert!(delivery(&to, at(morning + 1), &missing).is_some());
    }

    #[test]
    fn a_message_is_tried_again_after_a_minute_then_five_then_half_an_hour_then_two_hours() {
        let waits: Vec<i64> = (1..=5).map(retry_after).collect();
        assert_eq!(waits, [60, 300, 1_800, 7_200, 7_200]);
    }
}
