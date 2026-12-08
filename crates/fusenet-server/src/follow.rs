//! The follower: one task for each job the engine runs. It owns the job's `wait()`, reads its
//! events and samples its progress into the live snapshot, writes down what a restart or a user
//! would want to know of the servers, and, when the engine finished, does the server step
//! ([`post`](crate::post)). What an error means for the queue is the dispatcher's to say, so the
//! follower hands it back.
//!
//! ```text
//!   JobHandle ──events()──▶ ┌────────────────────────────┐
//!             ──progress()─▶│ follower: select, wait()   │──▶ Board (stage, bytes, speed)
//!             ──wait()─────▶└─────────────┬──────────────┘──▶ warning rows (a server in trouble)
//!                                         ▼
//!                  Ok ─▶ post::Step ─▶ Completed        Err ─▶ Followed::Ended ─▶ dispatcher
//! ```

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fusenet::{
    Engine, JobError, JobEvent, JobHandle, JobState, JobWarning, Progress, ServerArticles,
    ServerConfig, ServerId,
};
use tokio::sync::Notify;
use tokio::time::{Instant, MissedTickBehavior};

use crate::dispatch::{Rules, ServerLabel};
use crate::domain::stats::{Calendar, DayCount};
use crate::domain::{JobRow, Target, Timestamp};
use crate::live::Board;
use crate::post::{PostError, Step};
use crate::store::Store;

/// Everything a follower needs.
pub(crate) struct Follow {
    pub store: Store,
    pub engine: Engine,
    pub board: Board,
    /// The row as it was when the job was submitted.
    pub row: JobRow,
    pub target: Target,
    pub content: fusenet::JobId,
    pub handle: JobHandle,
    /// Set by the dispatcher before it cancels the job to delete it: a job that finished anyway is
    /// then left as the engine made it, for the dispatcher to remove.
    pub removing: Arc<AtomicBool>,
    /// The settings the server step reads when it runs.
    pub rules: Rules,
    /// How often what the servers sent is written to `server_day`.
    pub stats_flush: Duration,
    /// Wakes the dispatcher, whose rule reads whether the job is in its first download and
    /// whether it waits for the post gate.
    pub wake: Arc<Notify>,
}

/// How the job ended, as far as the follower can tell.
#[derive(Debug)]
pub(crate) enum Followed {
    /// The engine finished, the server step ran, and the row is `Completed`.
    Completed,
    /// The engine finished while the job was being removed, so the step did not run. The
    /// dispatcher removes what the engine made.
    Finished,
    /// The engine ended the job with an error, after fetching `bytes_done` bytes.
    Ended { error: JobError, bytes_done: u64 },
    /// The engine finished but the server step failed.
    PostFailed(PostError),
    /// The row was deleted or moved by someone else while the job ran.
    RowGone,
}

/// What the events say that is worth a line in the stage log or a warning on the System page.
#[derive(Default)]
struct Notes {
    lines: Vec<String>,
    told: HashSet<(ServerId, &'static str)>,
    journal: bool,
}

impl Notes {
    /// The warning an event is worth, if it is the first of its kind for its server in this run.
    fn see(&mut self, event: &JobEvent) -> Option<(&'static str, String)> {
        let (server, what, text) = match event {
            JobEvent::ServerUnavailable { server, reason } => (
                *server,
                "unavailable",
                format!("server {} cannot be used: {reason}", server.get() + 1),
            ),
            JobEvent::Warning(JobWarning::ServerPenalised { server, duration }) => (
                *server,
                "penalised",
                format!(
                    "server {} is left alone for {} seconds after failing every request",
                    server.get() + 1,
                    duration.as_secs()
                ),
            ),
            JobEvent::Warning(JobWarning::JournalFailed { reason }) => {
                if std::mem::replace(&mut self.journal, true) {
                    return None;
                }
                return Some((
                    "journal",
                    format!("the resume journal could not be written: {reason}"),
                ));
            }
            _ => return None,
        };
        if !self.told.insert((server, what)) {
            return None;
        }
        self.lines.push(text.clone());
        Some(("server", text))
    }
}

/// Follows the job to its end.
pub(crate) async fn follow(job: Follow) -> Followed {
    let Follow {
        store,
        engine,
        board,
        row,
        target,
        content,
        handle,
        removing,
        rules,
        stats_flush,
        wake,
    } = job;
    let nzo = row.nzo_id.clone();
    let server_names = names_of(handle.servers(), &rules().servers);
    let mut counting = Counting::new(server_names.clone());
    let mut flush_clock = tokio::time::interval_at(Instant::now() + stats_flush, stats_flush);
    flush_clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut events = handle.events();
    let mut progress = handle.progress();
    let (mut listening, mut sampling, mut verified) = (true, true, false);
    let mut stage = (true, false);
    let mut notes = Notes::default();
    let wait = handle.wait();
    tokio::pin!(wait);
    let result = loop {
        tokio::select! {
            result = &mut wait => break result,
            event = events.recv(), if listening => match event {
                Some(event) => {
                    if let Some((kind, text)) = notes.see(&event)
                        && let Err(error) = store.add_warning(Timestamp::now(), kind, &text).await
                    {
                        tracing::warn!(%error, "could not write a warning row");
                    }
                }
                None => listening = false,
            },
            _ = flush_clock.tick() => {
                let latest = progress.borrow().clone();
                counting.flush(&store, &latest).await;
            }
            changed = progress.changed(), if sampling => match changed {
                Ok(()) => {
                    let latest = progress.borrow_and_update().clone();
                    verified |= latest.state == JobState::Verifying;
                    board.progress(&nzo, &latest, verified);
                    let now = (latest.first_pass, latest.waiting_to_post);
                    if std::mem::replace(&mut stage, now) != now {
                        wake.notify_one();
                    }
                }
                Err(_) => sampling = false,
            },
        }
    };
    let (bytes_done, latest) = {
        let latest = progress.borrow().clone();
        (latest.bytes_done, latest)
    };
    counting.flush(&store, &latest).await;
    let report = match result {
        Ok(report) => report,
        Err(error) => return Followed::Ended { error, bytes_done },
    };
    crash_point!("after_wait_ok");
    #[cfg(test)]
    board.at_finished().await;
    if removing.load(Ordering::SeqCst) {
        return Followed::Finished;
    }
    let downloads = rules();
    let step = Step {
        store: &store,
        engine: &engine,
        board: &board,
        nzo: &nzo,
        name: &row.name,
        content,
        target: &target,
        permissions: downloads.permissions,
        scripts: downloads.scripts,
    };
    match step
        .finish(&row.source, &report, &server_names, &notes.lines)
        .await
    {
        Ok(()) => Followed::Completed,
        Err(PostError::RowGone) => Followed::RowGone,
        Err(error) => Followed::PostFailed(error),
    }
}

/// The name each of the job's servers is counted under: the enabled `[[server]]` of the settings
/// with the same host and port that no earlier server of the job took, or `host:port` when the
/// settings have changed so that none is left. The job keeps the servers it was submitted with,
/// so this is read once, when the job begins.
fn names_of(servers: &[ServerConfig], labels: &[ServerLabel]) -> Vec<String> {
    let mut taken = vec![false; labels.len()];
    servers
        .iter()
        .map(|server| {
            let found = labels.iter().enumerate().find(|(position, label)| {
                !taken[*position] && label.host == server.host && label.port == server.port
            });
            match found {
                Some((position, label)) => {
                    taken[position] = true;
                    label.name.clone()
                }
                None => format!("{}:{}", server.host, server.port),
            }
        })
        .collect()
}

/// What one server had sent in a run when it was last written down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Served {
    bytes: u64,
    fetched: u32,
    missing: u32,
}

/// What the engine says each server sent in a run so far: its bytes and its articles, by the
/// server's place in the job's list.
#[derive(Clone, Copy, Debug)]
struct Sent<'a> {
    bytes: &'a [u64],
    articles: &'a [ServerArticles],
}

impl<'a> Sent<'a> {
    fn of(progress: &'a Progress) -> Self {
        Self {
            bytes: &progress.server_bytes,
            articles: &progress.server_articles,
        }
    }

    fn server(&self, position: usize) -> Served {
        let articles = self.articles.get(position).copied().unwrap_or_default();
        Served {
            bytes: self.bytes.get(position).copied().unwrap_or(0),
            fetched: articles.fetched,
            missing: articles.missing,
        }
    }
}

/// What a run has sent, and how much of it `server_day` has. The engine counts each run from zero,
/// so a run adds what it has sent beyond what it has written, and never takes a largest.
struct Counting {
    names: Vec<String>,
    written: Vec<Served>,
}

impl Counting {
    fn new(names: Vec<String>) -> Self {
        Self {
            written: vec![Served::default(); names.len()],
            names,
        }
    }

    /// What `latest` has beyond what is written, by server, for `day`.
    fn pending(&self, latest: Sent<'_>, day: &str) -> Vec<DayCount> {
        self.names
            .iter()
            .enumerate()
            .filter_map(|(position, name)| {
                let (now, then) = (latest.server(position), self.written[position]);
                let fetched = now.fetched.saturating_sub(then.fetched);
                let missing = now.missing.saturating_sub(then.missing);
                let bytes = now.bytes.saturating_sub(then.bytes);
                (bytes > 0 || fetched > 0 || missing > 0).then(|| DayCount {
                    server: name.clone(),
                    day: day.to_owned(),
                    bytes,
                    tried: u64::from(fetched) + u64::from(missing),
                    ok: u64::from(fetched),
                })
            })
            .collect()
    }

    /// Writes what `latest` has beyond what is written. A store that fails leaves it to the next
    /// time, so nothing is counted twice and nothing is dropped until the process is.
    async fn flush(&mut self, store: &Store, latest: &Progress) {
        let latest = Sent::of(latest);
        let pending = self.pending(latest, &Calendar::of(Timestamp::now()).today);
        if pending.is_empty() {
            return;
        }
        match store.add_server_days(pending).await {
            Ok(()) => {
                for (position, written) in self.written.iter_mut().enumerate() {
                    *written = latest.server(position);
                }
            }
            Err(error) => tracing::warn!(%error, "could not count what the servers sent"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_server(host: &str, port: u16) -> ServerConfig {
        ServerConfig::new(host, port)
    }

    fn label(host: &str, port: u16, name: &str) -> ServerLabel {
        ServerLabel {
            host: host.to_owned(),
            port,
            name: name.to_owned(),
        }
    }

    #[test]
    fn a_server_is_counted_under_the_name_the_settings_give_its_host_and_port() {
        let labels = [
            label("a.example", 563, "primary"),
            label("b.example", 119, "fill"),
        ];
        let servers = [
            engine_server("b.example", 119),
            engine_server("a.example", 563),
        ];
        assert_eq!(names_of(&servers, &labels), ["fill", "primary"]);
    }

    #[test]
    fn two_servers_at_one_address_are_two_names_in_the_order_they_are_listed() {
        let labels = [label("x", 119, "one"), label("x", 119, "two")];
        let servers = [engine_server("x", 119), engine_server("x", 119)];
        assert_eq!(names_of(&servers, &labels), ["one", "two"]);
    }

    #[test]
    fn a_server_the_settings_no_longer_have_is_counted_under_its_address() {
        let servers = [engine_server("gone.example", 563)];
        assert_eq!(names_of(&servers, &[]), ["gone.example:563"]);
        assert_eq!(
            names_of(&servers, &[label("gone.example", 119, "other")]),
            ["gone.example:563"]
        );
    }

    /// What the engine says: bytes, and (fetched, missing) for each server.
    fn sent(bytes: &[u64], articles: &[(u32, u32)]) -> (Vec<u64>, Vec<ServerArticles>) {
        let articles = articles
            .iter()
            .map(|(fetched, missing)| {
                let mut counts = ServerArticles::default();
                counts.fetched = *fetched;
                counts.missing = *missing;
                counts
            })
            .collect();
        (bytes.to_vec(), articles)
    }

    fn view(sent: &(Vec<u64>, Vec<ServerArticles>)) -> Sent<'_> {
        Sent {
            bytes: &sent.0,
            articles: &sent.1,
        }
    }

    #[test]
    fn what_a_run_sent_beyond_what_is_written_is_pending_by_server_and_nothing_twice() {
        let mut counting = Counting::new(vec!["a".to_owned(), "b".to_owned()]);
        let nothing = sent(&[0, 0], &[(0, 0), (0, 0)]);
        assert!(counting.pending(view(&nothing), "2026-12-05").is_empty());
        let first = sent(&[1_000, 0], &[(8, 2), (0, 0)]);
        let pending = counting.pending(view(&first), "2026-12-05");
        assert_eq!(
            pending,
            [DayCount {
                server: "a".into(),
                day: "2026-12-05".into(),
                bytes: 1_000,
                tried: 10,
                ok: 8
            }]
        );
        counting.written = vec![view(&first).server(0), view(&first).server(1)];
        assert!(counting.pending(view(&first), "2026-12-05").is_empty());
        let second = sent(&[1_500, 300], &[(11, 2), (3, 0)]);
        let pending = counting.pending(view(&second), "2026-12-06");
        assert_eq!(
            pending
                .iter()
                .map(|c| (c.server.as_str(), c.day.as_str(), c.bytes, c.tried, c.ok))
                .collect::<Vec<_>>(),
            [
                ("a", "2026-12-06", 500, 3, 3),
                ("b", "2026-12-06", 300, 3, 3)
            ]
        );
    }

    #[test]
    fn a_count_that_goes_down_is_nothing_pending_and_not_a_wrapped_number() {
        let mut counting = Counting::new(vec!["a".to_owned()]);
        counting.written = vec![Served {
            bytes: 500,
            fetched: 5,
            missing: 1,
        }];
        let lower = sent(&[400], &[(4, 1)]);
        assert!(counting.pending(view(&lower), "2026-12-05").is_empty());
    }
}
