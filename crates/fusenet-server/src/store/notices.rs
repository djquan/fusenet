//! The outbox of notifications: `notice_event` and `notice_message` (`docs/features/plan.md`).
//!
//! ```text
//!   the commit that makes it happen ─► record ─► notice_event ─► route_notices ─► notice_message
//!                                                (one for what      (one commit)    (one for each
//!                                                 happened)                          destination)
//!   notice_message ─► claim_message (counts the try) ─► send ─► end_message
//! ```
//!
//! Each arrow is one commit, so a crash between two of them finds the work where it was. The one
//! step that can happen twice is a send whose answer was lost, and its tries are counted before it.

use std::collections::{BTreeMap, HashMap};

use fusenet_config::NoticeKind;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, StoreError, library};
use crate::domain::FailKind;
use crate::domain::notice::Event;
use crate::domain::{JobRow, Outcome, Phase, Timestamp};

/// How long an event that was routed and a message that ended are kept, in seconds: 30 days. The
/// last event told of a topic stays, however old.
const KEEP_SECS: i64 = 30 * 86_400;

/// An event that is not a message yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingEvent {
    /// The number of its row.
    pub id: i64,
    /// When it happened.
    pub at: Timestamp,
    /// It.
    pub event: Event,
}

/// The events of one topic that wait, the oldest first, and the last that was told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeTopic {
    /// The events that wait: at least one.
    pub waiting: Vec<WaitingEvent>,
    /// The last joined event messages were made of, and when that was.
    pub told: Option<(Timestamp, Event)>,
    /// When a stop of the service it is about was told of, each time that is kept.
    pub stops: Vec<Timestamp>,
}

/// The kinds an enabled destination receives and the fingerprint of who receives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoticeSubscription {
    pub kinds: Vec<NoticeKind>,
    pub recipient: [u8; 32],
}

impl NoticeSubscription {
    pub fn accepts(&self, event: &Event, recipient: Option<[u8; 32]>) -> bool {
        recipient == Some(self.recipient) && self.kinds.contains(&event.kind())
    }
}

pub(crate) struct NoticeTarget {
    pub name: String,
    pub due: Timestamp,
    pub recipient: Option<[u8; 32]>,
}

/// Deadlines for one destination, read without locking the writer. The claim
/// still checks individual deadlines and records each attempt atomically.
pub(crate) struct Backlog {
    pub count: u32,
    pub oldest: i64,
    first: i64,
    last: i64,
    retry: Option<i64>,
}

impl Backlog {
    pub fn ready(&self, now: Timestamp, cutoff: Timestamp, max_wait: i64) -> bool {
        self.first <= cutoff.secs()
            || self.retry.is_some_and(|due| due <= now.secs())
            // As in claim(), recover after the clock is set back.
            || self.last > now.secs().saturating_add(max_wait)
    }
}

/// A message to send now. This try of it is counted already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedMessage {
    /// The number of its row.
    pub id: i64,
    /// The name of its destination.
    pub destination: String,
    /// Absent on a legacy message, whose intended recipient cannot be verified.
    pub(crate) recipient: Option<[u8; 32]>,
    /// What it tells of.
    pub event: Event,
    /// When that happened.
    pub at: Timestamp,
    /// How many times it was tried, this time included.
    pub tries: u32,
    /// Original deadline, in case review holds the batch before any request.
    due: i64,
}

/// Writes down that `event` happened, in the commit of whatever made it happen.
pub(super) fn record(conn: &Connection, event: &Event, at: Timestamp) -> Result<(), StoreError> {
    conn.prepare("INSERT INTO notice_event (topic, data, at) VALUES (?1, ?2, ?3)")?
        .execute(params![event.topic(), json(event)?, at.secs()])?;
    Ok(())
}

/// Writes down the end of a job that `before` was not: it failed, or it finished. A job of a show
/// or a movie is told of by what its watcher makes of it, and one the user cancelled by nobody.
pub(super) fn job_ended(conn: &Connection, before: &Phase, row: &JobRow) -> Result<(), StoreError> {
    let Phase::Finished(outcome) = &row.phase else {
        return Ok(());
    };
    let is_library = row.source.is_library_grab()
        || (row.source.is_picked() && library::is_grab(conn, &row.nzo_id)?);
    if matches!(before, Phase::Finished(_)) || is_library {
        return Ok(());
    }
    let event = match outcome {
        Outcome::Completed { .. } => Event::download_finished(&row.nzo_id, &row.name),
        Outcome::Failed {
            kind: FailKind::Cancelled,
            ..
        } => return Ok(()),
        Outcome::Failed { kind, .. } => Event::download_failed(&row.nzo_id, &row.name, *kind),
    };
    record(conn, &event, Timestamp::now())
}

impl Store {
    /// Writes down something that happened outside any other commit.
    pub async fn add_notice(&self, event: Event, at: Timestamp) -> Result<(), StoreError> {
        self.sql(move |conn| record(conn, &event, at)).await
    }

    /// The topics with an event that waits to become messages, by the first of their events. An
    /// event of a version that is not this one, whose JSON is not read, is left out.
    pub async fn notice_topics(&self) -> Result<Vec<NoticeTopic>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let tx = conn.unchecked_transaction()?;
                let mut order: Vec<String> = Vec::new();
                let mut topics: BTreeMap<String, Vec<WaitingEvent>> = BTreeMap::new();
                let mut statement = tx.prepare(
                    "SELECT id, topic, at, data FROM notice_event WHERE routed IS NULL ORDER BY id",
                )?;
                let mut rows = statement.query([])?;
                while let Some(row) = rows.next()? {
                    let topic: String = row.get(1)?;
                    let Some(event) = event_at(row, 3)? else {
                        continue;
                    };
                    let waiting = topics.entry(topic.clone()).or_default();
                    if waiting.is_empty() {
                        order.push(topic);
                    }
                    waiting.push(WaitingEvent {
                        id: row.get(0)?,
                        at: Timestamp::from_secs(row.get(2)?),
                        event,
                    });
                }
                let mut last = tx.prepare(
                    "SELECT routed, data FROM notice_event WHERE topic = ?1 AND told = 1 \
                     ORDER BY id DESC LIMIT 1",
                )?;
                let mut stops = tx.prepare(
                    "SELECT routed FROM notice_event WHERE topic = ?1 AND told = 1 \
                       AND data ->> 'event' = 'stopped'",
                )?;
                order
                    .into_iter()
                    .map(|topic| {
                        let told = last
                            .query_row([&topic], |row| {
                                Ok((Timestamp::from_secs(row.get(0)?), event_at(row, 1)?))
                            })
                            .optional()?
                            .and_then(|(at, event)| Some((at, event?)));
                        Ok(NoticeTopic {
                            waiting: topics.remove(&topic).unwrap_or_default(),
                            told,
                            stops: stops
                                .query_map([&topic], |row| Ok(Timestamp::from_secs(row.get(0)?)))?
                                .collect::<Result<_, _>>()?,
                        })
                    })
                    .collect()
            })
            .await
    }

    /// Takes the events `ids` of one topic out of the waiting, in one commit with the messages
    /// they become: one to each of `destinations` that tells of `told`, what they come to. With
    /// no `told` they are no news and become none. `false`, and nothing written, when any of them
    /// was taken already.
    pub async fn route_notices(
        &self,
        ids: Vec<i64>,
        told: Option<Event>,
        destinations: Vec<String>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let scheduled = destinations
            .into_iter()
            .map(|name| NoticeTarget {
                name,
                due: now,
                recipient: None,
            })
            .collect();
        self.schedule_notices(ids, told, scheduled, now).await
    }

    /// Persist the delivery time in the routing commit so a restart keeps the grace period.
    pub(crate) async fn schedule_notices(
        &self,
        ids: Vec<i64>,
        told: Option<Event>,
        destinations: Vec<NoticeTarget>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| route(conn, &ids, told.as_ref(), &destinations, now))
            .await
    }

    /// The message that is due longest of those to one of `destinations`, with a try counted and
    /// the next one put off by `wait` seconds of the tries so far. `None` when none is due. A
    /// message that was tried `most` times and not ended, as a crash leaves one, is given up. One due
    /// further off than the longest wait was put off by a clock that was ahead, and is due.
    pub async fn claim_message(
        &self,
        destinations: Vec<String>,
        now: Timestamp,
        most: u32,
        wait: fn(u32) -> i64,
    ) -> Result<Option<ClaimedMessage>, StoreError> {
        self.sql(move |conn| Ok(claim(conn, &destinations, now, most, wait, None)?.pop()))
            .await
    }

    /// Claim a message, or a batch for a daily digest, in a single transaction.
    /// Only first attempts wait for the digest cutoff. Retries use normal deadlines.
    pub(crate) async fn claim_delivery(
        &self,
        destination: String,
        now: Timestamp,
        most: u32,
        wait: fn(u32) -> i64,
        cutoff: Option<Timestamp>,
    ) -> Result<Vec<ClaimedMessage>, StoreError> {
        self.sql(move |conn| claim(conn, &[destination], now, most, wait, cutoff))
            .await
    }

    /// Only for requests that never reached the transport.
    pub(crate) async fn defer_delivery(
        &self,
        messages: Vec<ClaimedMessage>,
        at: Timestamp,
        wait: fn(u32) -> i64,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| release_unattempted(conn, &messages, at, wait))
            .await
    }

    /// Run on the config writer's own thread, before publishing a snapshot.
    /// The store serializes the boundary with events recorded by other tasks.
    pub(crate) fn set_notice_subscriptions(
        &self,
        wanted: BTreeMap<String, NoticeSubscription>,
    ) -> Result<(), StoreError> {
        use super::writer::{Command, Message, Sql};
        let (reply, answer) = tokio::sync::oneshot::channel();
        let sql = Sql::new(None, reply, move |conn| subscribe(conn, &wanted));
        self.inner
            .writes
            .blocking_send(Message::Write(Command::Sql(sql)))
            .map_err(|_| StoreError::Closed)?;
        answer.blocking_recv().map_err(|_| StoreError::Closed)?
    }

    /// Revalidate before each attempt. Dropping a message must not mark an
    /// unreachable destination as recovered, which ending it as sent would do.
    pub(crate) async fn unresolved(
        &self,
        mut message: ClaimedMessage,
    ) -> Result<Option<ClaimedMessage>, StoreError> {
        self.sql(move |conn| {
            let Event::DownloadsFailed { jobs } = &mut message.event else {
                return Ok(Some(message));
            };
            let mut pending = conn.prepare(&format!(
                "SELECT EXISTS(SELECT 1 FROM job WHERE nzo_id = ?1 AND {})",
                super::history::PENDING
            ))?;
            // A movie with no usable video completed successfully as a download.
            // Its watcher keeps a separate hold until an import or a new request.
            let mut empty = conn.prepare(
                "SELECT EXISTS(SELECT 1 FROM movie_grab g JOIN movie m ON m.id=g.movie
                               JOIN job j ON j.nzo_id=g.nzo_id
                               WHERE g.nzo_id=?1 AND j.archived=0 AND m.gave_up=g.settled)",
            )?;
            let mut kept = Vec::new();
            for job in jobs.drain(..) {
                let query = if job.why.is_some() {
                    &mut pending
                } else {
                    &mut empty
                };
                if query.query_row([&job.job], |r| r.get::<_, bool>(0))? {
                    kept.push(job);
                }
            }
            if kept.is_empty() {
                discard(conn, message.id)?;
                return Ok(None);
            }
            *jobs = kept;
            Ok(Some(message))
        })
        .await
    }

    /// An opted-out event is neither a delivery nor a transport error.
    pub(crate) async fn discard_message(&self, id: i64) -> Result<(), StoreError> {
        self.sql(move |conn| discard(conn, id)).await
    }

    /// Ends a message: it was sent, or it is given up for the reason `error`.
    pub async fn end_message(
        &self,
        id: i64,
        now: Timestamp,
        error: Option<String>,
    ) -> Result<(), StoreError> {
        self.end_messages(vec![id], now, error).await
    }

    /// End every part of one delivery together, even if the server is stopped.
    pub(crate) async fn end_messages(
        &self,
        ids: Vec<i64>,
        now: Timestamp,
        error: Option<String>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let ids = serde_json::Value::from(ids).to_string();
            conn.prepare(
                "UPDATE notice_message SET ended = ?2, error = ?3 WHERE id IN (SELECT value FROM json_each(?1)) AND ended IS NULL",
            )?
            .execute(params![ids, now.secs(), error])?;
            Ok(())
        })
        .await
    }

    /// Forgets the messages that wait for a destination that is not one of `destinations`, which
    /// was removed or turned off, and those that tell of something before `since`.
    pub async fn forget_messages(
        &self,
        destinations: Vec<String>,
        since: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare(
                "DELETE FROM notice_message WHERE ended IS NULL AND (at < ?2 \
                 OR destination NOT IN (SELECT value FROM json_each(?1)))",
            )?
            .execute(params![names(&destinations), since.secs()])?;
            Ok(())
        })
        .await
    }

    /// Forgets why messages to `destination` were given up: it was changed, or a Test reached it.
    pub async fn forget_trouble(&self, destination: String) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare(
                "DELETE FROM notice_message WHERE destination = ?1 AND ended IS NOT NULL \
                 AND error IS NOT NULL",
            )?
            .execute([destination])?;
            Ok(())
        })
        .await
    }

    /// How many messages wait for each destination.
    pub async fn waiting_messages(&self) -> Result<HashMap<String, u32>, StoreError> {
        Ok(self
            .backlogs()
            .await?
            .into_iter()
            .map(|(name, queued)| (name, queued.count))
            .collect())
    }

    pub(crate) async fn backlogs(&self) -> Result<HashMap<String, Backlog>, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT destination, count(*), min(at), min(due), max(due), \
                        min(due) FILTER (WHERE tries > 0) FROM notice_message \
                     WHERE ended IS NULL GROUP BY destination",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        Backlog {
                            count: row.get(1)?,
                            oldest: row.get(2)?,
                            first: row.get(3)?,
                            last: row.get(4)?,
                            retry: row.get(5)?,
                        },
                    ))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Those of `destinations` whose last message was given up, with why. One that got a message
    /// since is not among them.
    pub async fn unreached_destinations(
        &self,
        destinations: Vec<String>,
    ) -> Result<BTreeMap<String, String>, StoreError> {
        self.inner
            .readers
            .read(move |conn| unreached(conn, destinations))
            .await
    }

    /// Deletes what was dealt with more than 30 days before `now`.
    pub async fn prune_notices(&self, now: Timestamp) -> Result<(), StoreError> {
        self.sql(move |conn| {
            let before = now.secs().saturating_sub(KEEP_SECS);
            conn.prepare("DELETE FROM notice_message WHERE ended < ?1")?
                .execute([before])?;
            conn.prepare(
                "DELETE FROM notice_event WHERE routed < ?1 AND id NOT IN \
                 (SELECT max(id) FROM notice_event WHERE told = 1 GROUP BY topic)",
            )?
            .execute([before])?;
            Ok(())
        })
        .await
    }
}

/// One boundary for each currently subscribed kind, independent of clock
/// changes. Retain the original cutoff for unchanged recipients, including
/// across restarts. New subscriptions never see an earlier event.
fn subscribe(
    conn: &Connection,
    wanted: &BTreeMap<String, NoticeSubscription>,
) -> Result<(), StoreError> {
    let last: i64 = conn.query_row("SELECT coalesce(max(id), 0) FROM notice_event", [], |row| {
        row.get(0)
    })?;
    let mut existing =
        conn.prepare("SELECT rowid, destination, kind, recipient FROM notice_subscription")?;
    let mut rows = existing.query([])?;
    let mut retired = Vec::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        let kind: String = row.get(2)?;
        let recipient: [u8; 32] = row.get(3)?;
        if !wanted.get(&name).is_some_and(|to| {
            to.recipient == recipient && to.kinds.iter().any(|k| k.name() == kind)
        }) {
            retired.push(row.get::<_, i64>(0)?);
        }
    }
    let mut delete = conn.prepare("DELETE FROM notice_subscription WHERE rowid = ?1")?;
    for row in retired {
        delete.execute([row])?;
    }
    let mut add = conn.prepare(
        "INSERT INTO notice_subscription(destination, kind, recipient, after_event)
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT(destination, kind) DO NOTHING",
    )?;
    for (name, to) in wanted {
        for kind in &to.kinds {
            add.execute(params![name, kind.name(), to.recipient, last])?;
        }
    }

    // Also retire messages already routed before this change.
    let mut remove = Vec::new();
    let mut query = conn.prepare(
        "SELECT id, destination, data, recipient FROM notice_message WHERE ended IS NULL",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let destination: String = row.get(1)?;
        let recipient = row.get(3)?;
        let event = event_at(row, 2)?;
        if !wanted
            .get(&destination)
            .is_some_and(|to| event.is_some_and(|event| to.accepts(&event, recipient)))
        {
            remove.push(row.get::<_, i64>(0)?);
        }
    }
    for id in remove {
        discard(conn, id)?;
    }
    Ok(())
}

fn discard(conn: &Connection, id: i64) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM notice_message WHERE id=?1 AND ended IS NULL",
        [id],
    )?;
    Ok(())
}

fn route(
    conn: &Connection,
    ids: &[i64],
    told: Option<&Event>,
    destinations: &[NoticeTarget],
    now: Timestamp,
) -> Result<bool, StoreError> {
    let Some(last) = ids.iter().max() else {
        return Ok(false);
    };
    let first = ids.iter().copied().min().unwrap_or(*last);
    let ids = serde_json::Value::from(ids.to_vec()).to_string();
    let (taken, at): (bool, Option<i64>) = conn
        .prepare(
            "SELECT count(*) = (SELECT count(*) FROM json_each(?1)), max(at) FROM notice_event \
             WHERE routed IS NULL AND id IN (SELECT value FROM json_each(?1))",
        )?
        .query_row([&ids], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let (true, Some(at)) = (taken, at) else {
        return Ok(false);
    };
    conn.prepare(
        "UPDATE notice_event SET routed = ?2 WHERE id IN (SELECT value FROM json_each(?1))",
    )?
    .execute(params![ids, now.secs()])?;
    let Some(told) = told else {
        return Ok(true);
    };
    let data = json(told)?;
    let mut boundary = conn.prepare(
        "SELECT after_event FROM notice_subscription WHERE destination = ?1 AND kind = ?2 AND recipient = ?3"
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO notice_message (destination, data, at, due, recipient) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for to in destinations {
        let mut body = std::borrow::Cow::Borrowed(&data);
        if let Some(recipient) = to.recipient {
            let after: Option<i64> = boundary
                .query_row(params![to.name, told.kind().name(), recipient], |row| {
                    row.get(0)
                })
                .optional()?;
            let Some(after) = after.filter(|id| id < last) else {
                continue;
            };
            if after >= first {
                // A subscription changed inside this batch. Join only the
                // eligible suffix before replacing the last row with the full
                // topic history used for reminder suppression.
                let mut events = conn.prepare(
                    "SELECT data FROM notice_event WHERE id IN (SELECT value FROM json_each(?1))
                       AND id > ?2 ORDER BY id",
                )?;
                let events = events
                    .query_map(params![ids, after], |row| event_at(row, 0))?
                    .collect::<Result<Vec<_>, _>>()?;
                let Some(joined) = events.into_iter().flatten().reduce(Event::join) else {
                    continue;
                };
                body = std::borrow::Cow::Owned(json(&joined)?);
            }
        }
        if matches!(told, Event::Attention { .. }) {
            // Only the latest state of each matter belongs in a held digest.
            conn.execute(
                "DELETE FROM notice_message WHERE ended IS NULL AND destination = ?1
                   AND CASE WHEN json_valid(data) THEN data -> 'about' = ?2 -> 'about' END",
                params![to.name, body.as_str()],
            )?;
        }
        insert.execute(params![
            to.name,
            body.as_str(),
            at,
            to.due.secs(),
            to.recipient
        ])?;
    }
    conn.prepare("UPDATE notice_event SET told = 1, data = ?2 WHERE id = ?1")?
        .execute(params![last, data])?;
    Ok(true)
}

fn claim(
    conn: &Connection,
    destinations: &[String],
    now: Timestamp,
    most: u32,
    wait: fn(u32) -> i64,
    cutoff: Option<Timestamp>,
) -> Result<Vec<ClaimedMessage>, StoreError> {
    let latest = now.secs().saturating_add(wait(most));
    conn.prepare(
        "UPDATE notice_message SET ended = ?1, error = 'fusenet stopped while it was sent.' \
         WHERE ended IS NULL AND (due <= ?1 OR due > ?3) AND tries >= ?2",
    )?
    .execute(params![now.secs(), most, latest])?;
    // Bound a digest so one busy service cannot monopolize the writer.
    let limit = if cutoff.is_some() { 100 } else { 1 };
    let mut select = conn.prepare(
        "SELECT id, destination, data, at, tries, recipient, due FROM notice_message \
         WHERE ended IS NULL AND (due <= ?1 OR due > ?3) \
           AND (tries > 0 OR due <= ?4 OR due > ?3) \
           AND destination IN (SELECT value FROM json_each(?2)) \
         ORDER BY due, id LIMIT ?5",
    )?;
    let mut rows = select.query(params![
        now.secs(),
        names(destinations),
        latest,
        cutoff.unwrap_or(now).secs(),
        limit,
    ])?;
    let mut messages = Vec::new();
    let mut invalid = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        if let Some(event) = event_at(row, 2)? {
            messages.push(ClaimedMessage {
                id,
                destination: row.get(1)?,
                event,
                at: Timestamp::from_secs(row.get(3)?),
                tries: row.get::<_, u32>(4)? + 1,
                recipient: row.get(5)?,
                due: row.get(6)?,
            });
        } else {
            invalid.push(id);
        }
    }
    for id in invalid {
        discard(conn, id)?;
    }
    let mut update =
        conn.prepare("UPDATE notice_message SET tries = ?2, due = ?3 WHERE id = ?1")?;
    for message in &messages {
        update.execute(params![
            message.id,
            message.tries,
            now.secs().saturating_add(wait(message.tries))
        ])?;
    }
    Ok(messages)
}

fn release_unattempted(
    conn: &Connection,
    messages: &[ClaimedMessage],
    at: Timestamp,
    wait: fn(u32) -> i64,
) -> Result<(), StoreError> {
    let mut release = conn.prepare(
        "UPDATE notice_message SET tries=tries-1, due=?2
         WHERE id=?1 AND ended IS NULL AND tries=?3 AND due=?4",
    )?;
    for message in messages {
        release.execute(params![
            message.id,
            message.due,
            message.tries,
            at.secs().saturating_add(wait(message.tries))
        ])?;
    }
    Ok(())
}

fn names(destinations: &[String]) -> String {
    serde_json::Value::from(destinations.to_vec()).to_string()
}

fn json(event: &Event) -> Result<String, StoreError> {
    serde_json::to_string(event)
        .map_err(|_| StoreError::Unrepresentable("an event that is not JSON"))
}

/// The event of the column `index`, or none when this version does not read it.
fn event_at(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Event>> {
    let data: String = row.get(index)?;
    Ok(serde_json::from_str(&data)
        .inspect_err(|error| tracing::warn!(%error, "a stored event is not read"))
        .ok())
}

/// What [`Store::unreached_destinations`] says. Every page asks for it.
fn unreached(
    conn: &Connection,
    destinations: Vec<String>,
) -> Result<BTreeMap<String, String>, StoreError> {
    let mut last = conn.prepare(
        "SELECT error FROM notice_message INDEXED BY notice_message_last \
         WHERE destination = ?1 AND ended IS NOT NULL ORDER BY id DESC LIMIT 1",
    )?;
    let mut unreached = BTreeMap::new();
    for destination in destinations {
        let error: Option<Option<String>> = last
            .query_row([&destination], |row| row.get(0))
            .optional()?;
        unreached.extend(error.flatten().map(|error| (destination, error)));
    }
    Ok(unreached)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{steps_of, with_library};

    #[test]
    fn upgrading_a_version_38_outbox_keeps_history_without_forwarding_either_pending_stage() {
        use crate::store::{
            migrate::{MIGRATIONS, migrate},
            testing::TempDir,
        };
        let dir = TempDir::new("notifications-upgrade");
        let backups = dir.path().join("backups");
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &MIGRATIONS[..38], &backups).unwrap();
        let event = Event::movie_ready(crate::domain::MovieId::new(1), "Old movie", None);
        let now = Timestamp::from_secs(123);
        record(&conn, &event, now).unwrap();
        conn.execute(
            "INSERT INTO notice_message(destination, data, at, due, ended)
             VALUES ('Phone', ?1, 1, 1, 2), ('Phone', ?1, 2, 2, NULL)",
            [json(&event).unwrap()],
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS, &backups).unwrap();
        let subscription = NoticeSubscription {
            kinds: vec![NoticeKind::Movie],
            recipient: [1; 32],
        };
        subscribe(&conn, &BTreeMap::from([("Phone".into(), subscription)])).unwrap();
        let target = NoticeTarget {
            name: "Phone".into(),
            due: now,
            recipient: Some([1; 32]),
        };
        let messages = |conn: &Connection| {
            conn.query_row(
                "SELECT count(*), count(ended) FROM notice_message",
                [],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?)),
            )
            .unwrap()
        };
        assert_eq!(messages(&conn), (1, 1));
        assert!(
            route(
                &conn,
                &[1],
                Some(&event),
                std::slice::from_ref(&target),
                now
            )
            .unwrap()
        );
        assert_eq!(messages(&conn), (1, 1));
        record(&conn, &event, now).unwrap();
        assert!(route(&conn, &[2], Some(&event), &[target], now).unwrap());
        assert_eq!(messages(&conn), (2, 1));
    }

    #[test]
    fn quiet_hours_during_review_return_the_unspent_try_and_original_digest_deadline() {
        let (conn, _dir) = with_library(1);
        let event = Event::movie_ready(crate::domain::MovieId::new(1), "Arrival", None);
        for tries in [0, 4] {
            conn.execute(
                "INSERT INTO notice_message(destination, data, at, due, tries)
                 VALUES ('Phone', ?1, 20, 90, ?2)",
                params![json(&event).unwrap(), tries],
            )
            .unwrap();
        }
        let at = Timestamp::from_secs;
        let take = |time, cutoff| {
            claim(
                &conn,
                &["Phone".into()],
                at(time),
                5,
                |_| 60,
                Some(at(cutoff)),
            )
            .unwrap()
        };
        let first = take(100, 99);
        assert_eq!(first.iter().map(|m| m.tries).collect::<Vec<_>>(), [1, 5]);
        release_unattempted(&conn, &first, at(100), |_| 60).unwrap();
        // A different zone has an earlier cutoff. Only the retry is eligible.
        let retry = take(110, 80);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].tries, 5);
        // A stale release must not undo the later claim.
        release_unattempted(&conn, &first, at(100), |_| 60).unwrap();
        let digest = take(115, 90);
        assert_eq!(digest.len(), 1);
        assert_eq!(digest[0].tries, 1);
        assert_eq!(digest[0].id, first[0].id);
    }

    #[test]
    fn whether_a_destination_is_reached_is_read_from_its_last_message() {
        let (mut conn, _dir) = with_library(1);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) \
             INSERT INTO notice_message (destination, data, at, due, ended, error) \
               SELECT CASE i % 3 WHEN 0 THEN 'A' WHEN 1 THEN 'B' ELSE 'Gone' END, '{}', i, i, \
                 CASE WHEN i < 4990 THEN i END, CASE WHEN i % 3 <> 1 AND i < 4990 THEN 'No ' || i END FROM n;",
        )
        .unwrap();
        let names = ["A", "B", "New"].map(str::to_owned);
        let steps = steps_of(&mut conn, |conn| {
            let found = unreached(conn, names.to_vec()).unwrap();
            assert_eq!(found, BTreeMap::from([("A".into(), "No 4989".into())]));
        });
        assert!(steps < 200, "{steps} steps for 3 of 5,000 messages");
    }
}
