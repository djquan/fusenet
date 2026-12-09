//! The follower: one task for each job the engine runs. It owns the job's `wait()`, reads its
//! events and samples its progress into the live snapshot, writes down what a restart or a user
//! would want to know of the servers, and, when the engine finished, does the server step
//! ([`post`](crate::post)). What an error means for the queue is the dispatcher's to say, so the
//! follower hands it back.
//!
//! A server the engine leaves alone or gives up on is failing in [`ServerStatus`], in the words a
//! probe would use, until it delivers articles again (D13 of the second UX sprint): the Queue,
//! the Servers rows, System and `servererror` read it there. A refused login stays until a save
//! or a Test ends it, whatever the job's other sessions deliver.
//!
//! ```text
//!   JobHandle ──events()──▶ ┌────────────────────────────┐
//!             ──progress()─▶│ follower: select, wait()   │──▶ Board (stage, bytes, speed)
//!             ──wait()─────▶└─────────────┬──────────────┘──▶ warning rows (a server in trouble)
//!                                         │               ──▶ ServerStatus (failing, working)
//!                                         ▼
//!                  Ok ─▶ post::Step ─▶ Completed        Err ─▶ Followed::Ended ─▶ dispatcher
//! ```

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fusenet::{
    Engine, JobError, JobEvent, JobHandle, JobState, JobWarning, Progress, ServerArticles,
    ServerConfig, ServerFailure, ServerId, Tuning,
};
use tokio::sync::Notify;
use tokio::time::{Instant, MissedTickBehavior};

use crate::dispatch::Rules;
use crate::domain::stats::{Calendar, DayCount};
use crate::domain::{JobRow, Target, Timestamp};
use crate::live::Board;
use crate::post::{PostError, Step};
use crate::server_status::{self, NewsServer, ServerStatus};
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
    /// Where a server the engine gives up on is noted as failing, and as working once it delivers.
    pub status: ServerStatus,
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

/// What the job's servers show of their health in this run: the failure of the last connection
/// each lost, and how many articles each had delivered when the job last reported.
struct Health {
    status: ServerStatus,
    /// Each of the job's servers by its place: the name the settings give it, and what the job
    /// logs in to it with, whose digest says which login an outcome is of. `None` for a server
    /// the settings no longer name.
    servers: Vec<Option<(String, server_status::Target)>>,
    lost: Vec<Option<ServerFailure>>,
    delivered: Vec<u32>,
}

impl Health {
    fn new(
        status: ServerStatus,
        servers: &[ServerConfig],
        names: &[String],
        known: &[NewsServer],
    ) -> Self {
        let servers: Vec<Option<(String, server_status::Target)>> = servers
            .iter()
            .zip(names)
            .map(|(server, name)| {
                known
                    .iter()
                    .any(|named| &named.name == name)
                    .then(|| (name.clone(), server_status::target_of(server)))
            })
            .collect();
        Self {
            status,
            lost: vec![None; servers.len()],
            delivered: vec![0; servers.len()],
            servers,
        }
    }

    /// A connection lost is remembered; a server the engine leaves alone for a while or gives up
    /// on is failing, for the reason it gave or the last connection it lost.
    fn see(&mut self, event: &JobEvent) {
        let (server, failure) = match event {
            JobEvent::Warning(JobWarning::ConnectionLost { server, failure }) => {
                if let Some(lost) = self.lost.get_mut(server.get() as usize) {
                    *lost = Some(failure.clone());
                }
                return;
            }
            JobEvent::Warning(JobWarning::ServerPenalised { server, .. }) => (
                server,
                self.lost.get(server.get() as usize).cloned().flatten(),
            ),
            JobEvent::ServerUnavailable { server, reason } => (server, Some(reason.clone())),
            _ => return,
        };
        let Some(Some((name, target))) = self.servers.get(server.get() as usize) else {
            return;
        };
        let failure =
            failure.unwrap_or_else(|| ServerFailure::Unreachable("nothing arrived".to_owned()));
        let problem =
            server_status::problem_of(&failure, target, Tuning::default().connect_timeout);
        self.status.record(
            name,
            server_status::digest_of(target),
            server_status::Probe::Failed(problem),
        );
    }

    /// A server that delivered an article since the last report works.
    fn progress(&mut self, latest: &Progress) {
        for (place, articles) in latest.server_articles.iter().enumerate() {
            let Some(delivered) = self.delivered.get_mut(place) else {
                continue;
            };
            if articles.fetched > *delivered {
                *delivered = articles.fetched;
                if let Some(Some((name, target))) = self.servers.get(place) {
                    self.status
                        .note_working(name, server_status::digest_of(target));
                }
            }
        }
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
        status,
    } = job;
    let nzo = row.nzo_id.clone();
    let known = status.servers();
    let server_names = names_of(handle.servers(), &known);
    let mut health = Health::new(status, handle.servers(), &server_names, &known);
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
    // Biased, with the job's end last: the engine sends an event before it ends the job, so the
    // events queued when the end is ready are read first, a refused login that ends the job too.
    let result = loop {
        tokio::select! {
            biased;
            event = events.recv(), if listening => match event {
                Some(event) => see(&event, &mut health, &mut notes, &store).await,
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
                    health.progress(&latest);
                    let now = (latest.first_pass, latest.waiting_to_post);
                    if std::mem::replace(&mut stage, now) != now {
                        wake.notify_one();
                    }
                }
                Err(_) => sampling = false,
            },
            result = &mut wait => break result,
        }
    };
    // An event sent after `events` was polled and before the end was is still queued: it is read
    // here, without waiting, since the direct unpack may hold the events open.
    while let Ok(Some(event)) = tokio::time::timeout(Duration::ZERO, events.recv()).await {
        see(&event, &mut health, &mut notes, &store).await;
    }
    let (bytes_done, latest) = {
        let latest = progress.borrow().clone();
        (latest.bytes_done, latest)
    };
    counting.flush(&store, &latest).await;
    health.progress(&latest);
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

/// Notes `event` in the job's health and, the first time of its kind, as a warning row.
async fn see(event: &JobEvent, health: &mut Health, notes: &mut Notes, store: &Store) {
    health.see(event);
    if let Some((kind, text)) = notes.see(event)
        && let Err(error) = store.add_warning(Timestamp::now(), kind, &text).await
    {
        tracing::warn!(%error, "could not write a warning row");
    }
}

/// The name each of the job's servers is counted under: the enabled `[[server]]` of the settings
/// with the same login (host, port, TLS, user and password), so two accounts at one address are
/// two names. A server whose login was saved since the job began takes the name of one at its host
/// and port that no other server of the job took, and one the settings no longer have is
/// `host:port`. The job keeps the servers it was submitted with, so this is read once, when the job
/// begins.
fn names_of(servers: &[ServerConfig], known: &[NewsServer]) -> Vec<String> {
    let mut taken = vec![false; known.len()];
    let mut names: Vec<Option<String>> = vec![None; servers.len()];
    for by_login in [true, false] {
        for (server, name) in servers.iter().zip(&mut names) {
            if name.is_some() {
                continue;
            }
            let login = server_status::login_of(server);
            let same = |named: &NewsServer| {
                if by_login {
                    named.login == login
                } else {
                    named.config.host == server.host && named.config.port == server.port
                }
            };
            if let Some(at) = (0..known.len()).find(|&at| !taken[at] && same(&known[at])) {
                taken[at] = true;
                *name = Some(known[at].name.clone());
            }
        }
    }
    servers
        .iter()
        .zip(names)
        .map(|(server, name)| name.unwrap_or_else(|| format!("{}:{}", server.host, server.port)))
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

    /// The server at `host` and `port` that logs in as `user`.
    fn account(host: &str, port: u16, user: &str) -> ServerConfig {
        let mut server = engine_server(host, port);
        server.credentials = Some(fusenet::Credentials::new(user, "password"));
        server
    }

    fn named(name: &str, server: &ServerConfig) -> NewsServer {
        NewsServer::new(name.to_owned(), server.clone())
    }

    #[test]
    fn a_server_the_engine_leaves_alone_fails_for_the_connection_it_lost_and_one_unnamed_is_not_noted()
     {
        let status = ServerStatus::default();
        let servers = [
            engine_server("a.example", 563),
            engine_server("gone.example", 119),
        ];
        let known = [named("primary", &servers[0])];
        status.follow(known.to_vec());
        let names = names_of(&servers, &known);
        let mut health = Health::new(status.clone(), &servers, &names, &known);
        health.see(&JobEvent::Warning(JobWarning::ConnectionLost {
            server: ServerId::new(0),
            failure: ServerFailure::Unreachable("connection refused".into()),
        }));
        assert!(
            status.failing().is_empty(),
            "one connection lost is no failure yet"
        );
        health.see(&JobEvent::Warning(JobWarning::ServerPenalised {
            server: ServerId::new(0),
            duration: Duration::from_secs(60),
        }));
        let failing = status.failing();
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].0, "primary");
        assert_eq!(failing[0].1.text, "Nothing answers at a.example:563.");

        health.see(&JobEvent::ServerUnavailable {
            server: ServerId::new(1),
            reason: ServerFailure::AuthFailed("481".into()),
        });
        assert_eq!(
            status.failing().len(),
            1,
            "a server the settings no longer name is not one the pages list"
        );
    }

    #[test]
    fn a_refused_login_of_a_job_that_ran_with_a_password_since_replaced_is_not_noted() {
        // The job was given the server before the right password was saved; its connections'
        // refusals say nothing of the new password.
        let status = ServerStatus::default();
        let with = |password: &str| {
            let mut server = engine_server("a.example", 563);
            server.credentials = Some(fusenet::Credentials::new("user", password));
            server
        };
        let (old, new) = (with("wrong"), with("right"));
        let known = [named("primary", &new)];
        status.follow(known.to_vec());
        let servers = [old];
        let names = names_of(&servers, &known);
        assert_eq!(names, ["primary"], "named by its host and port");
        let mut health = Health::new(status.clone(), &servers, &names, &known);
        health.see(&JobEvent::ServerUnavailable {
            server: ServerId::new(0),
            reason: ServerFailure::AuthFailed("481".into()),
        });
        assert!(status.failing().is_empty(), "{:?}", status.failing());
        assert_eq!(status.usable().len(), 1);
    }

    #[test]
    fn a_server_is_counted_under_the_name_the_settings_give_its_login() {
        let (a, b) = (
            engine_server("a.example", 563),
            engine_server("b.example", 119),
        );
        let known = [named("primary", &a), named("fill", &b)];
        assert_eq!(names_of(&[b, a], &known), ["fill", "primary"]);
    }

    #[test]
    fn two_accounts_at_one_address_are_told_apart_by_their_login() {
        // The first account refused the login and is not in the job.
        let (one, two) = (account("x", 119, "one"), account("x", 119, "two"));
        let known = [named("one", &one), named("two", &two)];
        assert_eq!(names_of(std::slice::from_ref(&two), &known), ["two"]);
        assert_eq!(names_of(&[two, one], &known), ["two", "one"]);
    }

    #[test]
    fn a_server_whose_login_was_saved_since_takes_a_name_at_its_address_that_no_other_took() {
        let (one, two) = (account("x", 119, "one"), account("x", 119, "two"));
        let saved = account("x", 119, "renamed");
        let known = [named("one", &saved), named("two", &two)];
        assert_eq!(names_of(&[two, one], &known), ["two", "one"]);
    }

    #[test]
    fn a_server_the_settings_no_longer_have_is_counted_under_its_address() {
        let servers = [engine_server("gone.example", 563)];
        assert_eq!(names_of(&servers, &[]), ["gone.example:563"]);
        assert_eq!(
            names_of(
                &servers,
                &[named("other", &engine_server("gone.example", 119))]
            ),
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
