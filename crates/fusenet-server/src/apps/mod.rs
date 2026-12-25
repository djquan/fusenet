//! Connecting Sonarr, Radarr and Lidarr (M10 of `docs/web-server/plan.md`): fusenet becomes the
//! app's Newznab indexers and its SABnzbd download client, and keeps them so.
//!
//! ```text
//!   Connect form ──► probe (status, key) ──► [[app]] and its category written ──► sync
//!   a key, an indexer or an [[app]] changes ─► signal ─┐
//!   every 6 hours, and 20 s after start ───────────────┼─► sweep ──► a sync of each app, all at once
//!   an app that could not be asked, a minute later ─────┘             (one app is synced alone)
//!
//!   sync: status ─► category ─► download client ─► each indexer
//!           │                       │                   │
//!           │       plan_client ◄───┴── plan_indexers ◄─┘    (domain::appsync: pure)
//!           └─► one Line each, a Report kept for the page; app_remote written as each entry lands
//! ```
//!
//! A run holds its app's lock, so a sweep and a click never work on one app at once, and an app
//! that is slow to answer holds up no other. The report of the
//! last run of each app lives in memory: the page shows it, and a restart starts with none until
//! the first sweep. What fusenet made in each app is not in memory but in `app_remote`.

pub mod arr;
pub(crate) mod catalogue;
mod report;
pub mod wire;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fusenet_config::{App, AppKind, Category, HttpUrl, SyncMode};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::config_writer::ConfigWriter;
use crate::domain::Timestamp;
use crate::domain::appsync::{
    self, Change, ClientSpec, Facts, IndexerInfo, IndexerSpec, KeyDigest, Owned, RemoteClient,
    RemoteIndexer, Wanted, facts, plan_client, plan_indexers, wanted_client, wanted_indexer,
};
use crate::indexers::Indexers;
use crate::outbound::{BuildError, Outbound, Purpose, Timeouts};
use crate::settings::{Live, Snapshot, ensure_category};
use crate::store::{AppRemote, RemoteKind, Store};
use arr::{Arr, ArrError, Resource, Status};
pub use report::{Effect, Line, Outcome, Report, Task};

/// How long the syncer waits before each sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pace {
    /// The first sweep comes this long after the server starts. It finds a key that changed while
    /// the server was stopped.
    pub first: Duration,
    /// How often every app is swept: HP15's 6-hour sync.
    pub every: Duration,
    /// A change of the settings waits this long for the next, so that three indexers added in a
    /// row are one sweep.
    pub settle: Duration,
    /// An app that could not be asked is asked again this long after, and each time that fails
    /// after twice as long, up to `retry_most`: an app that starts after fusenet, or was away when
    /// a key changed, does not wait for the next sweep of every app.
    pub retry: Duration,
    /// The longest wait between two tries of an app that cannot be asked.
    pub retry_most: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(20),
            every: Duration::from_secs(6 * 3600),
            settle: Duration::from_secs(1),
            retry: Duration::from_secs(60),
            retry_most: Duration::from_secs(3600),
        }
    }
}

impl Pace {
    /// Waits short enough for a test, but for the sweep of every app, which no test waits for.
    pub fn quick() -> Self {
        Self {
            first: Duration::ZERO,
            settle: Duration::from_millis(10),
            retry: Duration::from_millis(50),
            ..Self::default()
        }
    }

    /// How long after its `failed`th failure in a row an app is asked again.
    fn retry_after(&self, failed: u32) -> Duration {
        let doubled = 2u32.saturating_pow(failed.saturating_sub(1));
        self.retry.saturating_mul(doubled).min(self.retry_most)
    }
}

/// A run that failed this recently is not run again for a change that it already saw.
const RECENT_SECS: i64 = 60;

/// What a call to an app waits for. A save is slow because the app tests the entry first, which
/// reaches fusenet and, for an indexer, the indexer behind it.
const TIMEOUTS: Timeouts = Timeouts {
    connect: Duration::from_secs(10),
    idle: Duration::from_secs(90),
    total: Duration::from_secs(180),
};

/// What a sync is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The time came, or the server started: whatever the last run did.
    Schedule,
    /// The settings changed: only if they differ from the last run's.
    Changed,
}

/// The syncs under way, each of which ends with the app's name and its report if it ran.
type Syncs = JoinSet<(String, Option<Report>)>;

/// An app that could not be asked.
struct Away {
    /// How many times in a row.
    failed: u32,
    /// When to ask it again. `None` while it is being asked.
    next: Option<Instant>,
}

/// The last report of each task run against an app, which the Apps page tells in a line each.
#[derive(Debug, Clone)]
pub struct Runs {
    /// The last sync.
    pub sync: Option<Report>,
    /// The last run of the app's own tests.
    pub test: Option<Report>,
    /// The last attempt to disconnect, which stays only while it has not worked: a disconnect that
    /// works takes the app away.
    pub disconnect: Option<Report>,
    /// When a sync last did everything it was for.
    pub last_good_sync: Option<Timestamp>,
    /// What ran last.
    pub latest: Task,
}

impl Runs {
    pub(crate) fn first(report: Report) -> Self {
        let mut runs = Self {
            sync: None,
            test: None,
            disconnect: None,
            last_good_sync: None,
            latest: report.task,
        };
        runs.record(report);
        runs
    }

    pub(crate) fn record(&mut self, report: Report) {
        self.latest = report.task;
        match report.task {
            Task::Sync => {
                if report.is_ok() {
                    self.last_good_sync = Some(report.at);
                    if self.test.as_ref().is_some_and(|test| !test.is_ok()) {
                        self.test = None;
                    }
                }
                self.sync = Some(report);
            }
            Task::Test => self.test = Some(report),
            Task::Disconnect => self.disconnect = Some(report),
        }
    }

    /// Why the app is not in step, when it is not: the failed sync, or a disconnect that did not
    /// work.
    pub fn trouble(&self) -> Option<String> {
        let failed = |report: &Report| -> Option<String> {
            match &report.outcome {
                Outcome::Failed(why) => Some(why.clone()),
                Outcome::Done if !report.is_ok() => {
                    Some("Some of what fusenet keeps in the app could not be set.".to_owned())
                }
                _ => None,
            }
        };
        if self.latest == Task::Disconnect
            && let Some(why) = self.disconnect.as_ref().and_then(failed)
        {
            return Some(why);
        }
        self.sync.as_ref().and_then(failed)
    }
}

/// What is wrong when fusenet has no category by the name `app` sends its downloads to: they land
/// in Default, where the app does not look for them.
pub fn missing_category(app: &App, categories: &[Category]) -> Option<String> {
    let name = &app.category;
    (name != "*"
        && !categories
            .iter()
            .any(|category| category.name.eq_ignore_ascii_case(name)))
    .then(|| {
        format!(
            "{} sends its downloads to the category {name}, which fusenet does not have. Add it in Categories.",
            app.name
        )
    })
}

/// The last report of an app and what it was made from.
#[derive(Debug, Clone)]
struct Kept {
    report: Report,
    runs: Runs,
    inputs: [u8; 32],
}

/// Connects apps and keeps them in step. Cloning shares it.
#[derive(Clone)]
pub struct AppSync {
    inner: Arc<Inner>,
}

struct Inner {
    live: Arc<Live>,
    store: Store,
    indexers: Indexers,
    writer: ConfigWriter,
    out: Outbound,
    /// One lock for each app, by name, held through a run against it.
    running: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    reports: Mutex<BTreeMap<String, Kept>>,
}

impl AppSync {
    /// The syncer of the settings `live` holds. It waits on the signal of `writer`, which says that
    /// something an app holds changed.
    pub fn new(
        live: Arc<Live>,
        store: Store,
        indexers: Indexers,
        writer: ConfigWriter,
    ) -> Result<Self, BuildError> {
        let out = Outbound::with_timeouts(Purpose::App, live.redactor().clone(), TIMEOUTS)?;
        Ok(Self {
            inner: Arc::new(Inner {
                live,
                store,
                indexers,
                writer,
                out,
                running: Mutex::default(),
                reports: Mutex::default(),
            }),
        })
    }

    /// The task that keeps every app in step: a sweep soon after start, one every 6 hours, one
    /// soon after the settings change, and a sync of an app that could not be asked once more. It
    /// runs until it is aborted, and the syncs with it.
    pub fn spawn(&self, pace: Pace) -> JoinHandle<()> {
        let this = self.clone();
        let signal = self.inner.writer.apps_signal();
        tokio::spawn(async move {
            let mut syncs = Syncs::new();
            let mut away: BTreeMap<String, Away> = BTreeMap::new();
            tokio::time::sleep(pace.first).await;
            this.sweep(Why::Schedule, &mut syncs).await;
            let mut next = Instant::now() + pace.every;
            loop {
                let retry = away.values().filter_map(|app| app.next).min();
                tokio::select! {
                    () = signal.notified() => {
                        tokio::time::sleep(pace.settle).await;
                        this.sweep(Why::Changed, &mut syncs).await;
                    }
                    () = tokio::time::sleep_until(next) => {
                        next = Instant::now() + pace.every;
                        this.sweep(Why::Schedule, &mut syncs).await;
                    }
                    () = tokio::time::sleep_until(retry.unwrap_or(next)), if retry.is_some() => {
                        let now = Instant::now();
                        for (name, app) in &mut away {
                            if app.next.is_some_and(|at| at <= now) {
                                app.next = None;
                                this.start(name.clone(), Why::Schedule, &mut syncs);
                            }
                        }
                    }
                    Some(done) = syncs.join_next() => {
                        let Ok((name, Some(report))) = done else {
                            continue;
                        };
                        if matches!(report.outcome, Outcome::Failed(_)) {
                            let app = away.entry(name).or_insert(Away { failed: 0, next: None });
                            app.failed = app.failed.saturating_add(1);
                            app.next = Some(Instant::now() + pace.retry_after(app.failed));
                        } else {
                            away.remove(&name);
                        }
                    }
                }
            }
        })
    }

    /// What the runs against `app` since the server started did, if there were any.
    pub fn runs(&self, app: &str) -> Option<Runs> {
        self.reports().get(app).map(|kept| kept.runs.clone())
    }

    /// The apps that need attention, each with a sentence that says why: what the System page
    /// lists. An app is in it when its last sync failed, or when fusenet has no category by the
    /// name its downloads are sent to.
    pub fn trouble(&self) -> Vec<(String, String)> {
        let snap = self.inner.live.snapshot();
        let mut trouble: Vec<(String, String)> = self
            .reports()
            .iter()
            .filter_map(|(name, kept)| {
                let why = kept.runs.trouble()?;
                Some((name.clone(), format!("{name} cannot sync. {why}")))
            })
            .collect();
        trouble.extend(snap.settings.apps.iter().filter_map(|app| {
            Some((
                app.name.clone(),
                missing_category(app, &snap.settings.categories)?,
            ))
        }));
        trouble
    }

    fn reports(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Kept>> {
        self.inner
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the app at `url` who it is, with `key`: the check the Connect form makes before it
    /// writes anything.
    pub async fn probe(&self, kind: AppKind, url: &HttpUrl, key: &str) -> Result<Status, ArrError> {
        Arr::new(self.inner.out.clone(), kind, url, key)
            .status()
            .await
    }

    /// Runs `task` against the app named `name` now, and keeps and returns its report. `None` when
    /// the settings have no such app.
    pub async fn run(&self, name: &str, task: Task) -> Option<Report> {
        let _alone = self.alone(name).await;
        self.run_alone(name, task).await
    }

    /// Waits until no other run works on the app named `name`, and keeps the next from it.
    async fn alone(&self, name: &str) -> OwnedMutexGuard<()> {
        let lock = Arc::clone(
            self.inner
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(name.to_owned())
                .or_default(),
        );
        lock.lock_owned().await
    }

    async fn run_alone(&self, name: &str, task: Task) -> Option<Report> {
        let snap = self.inner.live.snapshot();
        let app = snap.settings.apps.iter().find(|app| app.name == name)?;
        let report = self.run_one(&snap, app, task).await;
        let inputs = snap.app_inputs.get(name).copied().unwrap_or_default();
        let mut reports = self.reports();
        match reports.get_mut(name) {
            Some(kept) => {
                kept.runs.record(report.clone());
                kept.report = report.clone();
                kept.inputs = inputs;
            }
            None => {
                reports.insert(
                    name.to_owned(),
                    Kept {
                        runs: Runs::first(report.clone()),
                        report: report.clone(),
                        inputs,
                    },
                );
            }
        }
        drop(reports);
        Some(report)
    }

    /// Forgets the report of an app that was taken out of the settings.
    pub fn forget(&self, name: &str) {
        self.reports().remove(name);
    }

    /// Starts a sync of every app, each on its own: one that is slow to answer holds up no other.
    async fn sweep(&self, why: Why, syncs: &mut Syncs) {
        let snap = self.inner.live.snapshot();
        let names: Vec<String> = snap
            .settings
            .apps
            .iter()
            .map(|app| app.name.clone())
            .collect();
        self.reports().retain(|name, _| names.contains(name));
        self.inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|name, lock| names.contains(name) || Arc::strong_count(lock) > 1);
        match self.inner.store.keep_app_remotes_of(names.clone()).await {
            Ok(0) => {}
            Ok(dropped) => tracing::info!(
                dropped,
                "rows of apps that are not in the settings were dropped"
            ),
            Err(error) => {
                tracing::warn!(%error, "could not drop the rows of apps that left the settings")
            }
        }
        for name in names {
            self.start(name, why, syncs);
        }
    }

    /// Starts a sync of the app named `name`. Whether a change asks anything of it is looked at once
    /// it is this sync's turn: the one before it may have seen the change.
    fn start(&self, name: String, why: Why, syncs: &mut Syncs) {
        let this = self.clone();
        syncs.spawn(async move {
            let _alone = this.alone(&name).await;
            let snap = this.inner.live.snapshot();
            if why == Why::Changed && this.is_current(&snap, &name) {
                return (name, None);
            }
            let report = this.run_alone(&name, Task::Sync).await;
            if let Some(report) = &report {
                log_run(&name, report);
            }
            (name, report)
        });
    }

    /// Whether the last run of `name` was made from what the settings say now, and either went
    /// well or ended a minute ago at most, so that a run that has just failed is not run again by
    /// the change that caused it.
    fn is_current(&self, snap: &Snapshot, name: &str) -> bool {
        let Some(wanted) = snap.app_inputs.get(name) else {
            return false;
        };
        self.reports().get(name).is_some_and(|kept| {
            kept.inputs == *wanted
                && (kept.report.is_ok()
                    || Timestamp::now().secs() - kept.report.at.secs() < RECENT_SECS)
        })
    }

    async fn run_one(&self, snap: &Snapshot, app: &App, task: Task) -> Report {
        let failed = |why: String| Report {
            task,
            at: Timestamp::now(),
            outcome: Outcome::Failed(why),
            lines: Vec::new(),
        };
        if task == Task::Sync && app.sync == SyncMode::Off {
            return Report {
                task,
                at: Timestamp::now(),
                outcome: Outcome::Off,
                lines: Vec::new(),
            };
        }
        if task == Task::Disconnect
            && matches!(self.inner.store.app_remotes(&app.name).await, Ok(rows) if rows.is_empty())
        {
            return Report {
                task,
                at: Timestamp::now(),
                outcome: Outcome::Done,
                lines: Vec::new(),
            };
        }
        let Some(key) = snap.app_keys.get(&app.name) else {
            return failed(
                "fusenet has no API key for this app: none is set, or the environment variable or file that holds it gives none."
                    .to_owned(),
            );
        };
        let run = Run {
            sync: self,
            snap,
            app,
            facts: facts(app.kind),
            arr: Arr::new(self.inner.out.clone(), app.kind, &app.url, key.expose()),
        };
        if let Err(error) = run.arr.status().await {
            return failed(error.to_string());
        }
        let mut lines = Vec::new();
        match task {
            Task::Sync => run.sync(&mut lines).await,
            Task::Test => run.test(&mut lines).await,
            Task::Disconnect => run.disconnect(&mut lines).await,
        }
        Report {
            task,
            at: Timestamp::now(),
            outcome: Outcome::Done,
            lines,
        }
    }
}

fn log_run(name: &str, report: &Report) {
    match &report.outcome {
        Outcome::Done if report.is_ok() => {
            if report.changed() > 0 {
                tracing::info!(app = name, changed = report.changed(), "an app was synced");
            } else {
                tracing::debug!(app = name, "an app was already in step");
            }
        }
        Outcome::Done => tracing::warn!(app = name, "an app was synced, and some entries failed"),
        Outcome::Failed(why) => tracing::warn!(app = name, %why, "an app could not be synced"),
        Outcome::Off => {}
    }
}

/// One run against one app.
struct Run<'a> {
    sync: &'a AppSync,
    snap: &'a Snapshot,
    app: &'a App,
    facts: &'static Facts,
    arr: Arr,
}

fn line(subject: impl Into<String>, effect: Effect) -> Line {
    Line {
        subject: subject.into(),
        effect,
    }
}

fn failure(error: impl std::fmt::Display) -> Effect {
    Effect::Failed(error.to_string())
}

const CLIENT: &str = "Download client fusenet";

impl Run<'_> {
    fn store(&self) -> &Store {
        &self.sync.inner.store
    }

    /// The rows of what fusenet made here, or the line that says they could not be read.
    async fn rows(&self, lines: &mut Vec<Line>) -> Option<Vec<AppRemote>> {
        match self.store().app_remotes(&self.app.name).await {
            Ok(rows) => Some(rows),
            Err(error) => {
                lines.push(line("What fusenet made here", failure(error)));
                None
            }
        }
    }

    async fn list(&self, resource: Resource) -> Result<Vec<Value>, Effect> {
        self.arr.list(resource).await.map_err(failure)
    }

    async fn remember(&self, remote: AppRemote) -> Result<(), Effect> {
        self.store()
            .set_app_remote(&self.app.name, remote)
            .await
            .map_err(|error| {
                Effect::Failed(format!(
                    "the app has it, but fusenet could not write that down: {error}"
                ))
            })
    }

    async fn forget(&self, kind: RemoteKind, local_id: u16) -> Result<(), Effect> {
        self.store()
            .forget_app_remote(&self.app.name, kind, local_id)
            .await
            .map_err(failure)
    }

    // ---- sync

    async fn sync(&self, lines: &mut Vec<Line>) {
        if let Some(effect) = self.ensure_category().await {
            lines.push(line(format!("Category {}", self.app.category), effect));
        }
        let Some(rows) = self.rows(lines).await else {
            return;
        };
        let client = self.sync_client(&rows, lines).await;
        self.sync_indexers(&rows, client, lines).await;
    }

    /// The category the app's downloads go in, made when fusenet has none by that name.
    async fn ensure_category(&self) -> Option<Effect> {
        missing_category(self.app, &self.snap.settings.categories)?;
        let (name, newznab) = (self.app.category.clone(), self.facts.default_newznab);
        Some(
            match self
                .sync
                .inner
                .writer
                .edit(move |document| ensure_category(document, &name, &[newznab]))
                .await
            {
                Ok(()) => Effect::Created,
                Err(error) => failure(error),
            },
        )
    }

    /// The download client: made, brought into line, or kept. Gives its number in the app when it
    /// has one.
    async fn sync_client(&self, rows: &[AppRemote], lines: &mut Vec<Line>) -> Option<i64> {
        let listed = match self.list(Resource::Client).await {
            Ok(listed) => listed,
            Err(effect) => {
                lines.push(line(CLIENT, effect));
                return None;
            }
        };
        let remote: Vec<RemoteClient> = listed
            .iter()
            .filter_map(|value| wire::parse_client(self.facts, value))
            .collect();
        let wanted = wanted_client(self.app, self.snap.keys.api_key());
        let owned = rows
            .iter()
            .find(|row| row.kind == RemoteKind::Client)
            .map(owned_of);
        let change = plan_client(&wanted.0.at, Some(&wanted), owned, &remote);
        let (effect, id) = self.apply_client(&change, &wanted, &listed).await;
        lines.push(line(CLIENT, effect));
        id
    }

    async fn apply_client(
        &self,
        change: &Change,
        wanted: &(ClientSpec, KeyDigest),
        listed: &[Value],
    ) -> (Effect, Option<i64>) {
        let (spec, digest) = (&wanted.0, wanted.1);
        let key = self.snap.keys.api_key();
        let record = |remote_id| AppRemote {
            kind: RemoteKind::Client,
            local_id: 0,
            remote_id,
            key: Some(digest),
        };
        match change {
            Change::Create => {
                let made = async {
                    let schema = self.arr.schema(Resource::Client).await.map_err(failure)?;
                    let body = wire::new_client(self.facts, &schema, spec, key);
                    let made = self
                        .arr
                        .create(Resource::Client, &body)
                        .await
                        .map_err(failure)?;
                    let id = made.get("id").and_then(Value::as_i64).ok_or_else(|| {
                        Effect::Failed(
                            "the app did not say the number of the client it made".to_owned(),
                        )
                    })?;
                    Ok::<_, Effect>(id)
                }
                .await;
                match made {
                    Ok(id) => match self.remember(record(id)).await {
                        Ok(()) => (Effect::Created, Some(id)),
                        Err(effect) => (effect, Some(id)),
                    },
                    Err(effect) => (effect, None),
                }
            }
            Change::Update {
                remote_id, fields, ..
            } => {
                let Some(base) = find(listed, *remote_id) else {
                    return (
                        Effect::Failed("the app no longer lists it".to_owned()),
                        None,
                    );
                };
                let body = wire::client_resource(
                    self.facts,
                    base.clone(),
                    spec,
                    fields.contains(&appsync::Field::Key).then_some(key),
                );
                match self.arr.update(Resource::Client, *remote_id, &body).await {
                    Ok(()) => match self.remember(record(*remote_id)).await {
                        Ok(()) => (Effect::Updated(fields.clone()), Some(*remote_id)),
                        Err(effect) => (effect, Some(*remote_id)),
                    },
                    Err(error) => (failure(error), Some(*remote_id)),
                }
            }
            Change::Keep { remote_id, adopted } => {
                if *adopted && let Err(effect) = self.remember(record(*remote_id)).await {
                    return (effect, Some(*remote_id));
                }
                (Effect::Unchanged, Some(*remote_id))
            }
            Change::Delete { .. } | Change::Forget | Change::Wait(_) | Change::Absent(_) => {
                self.leave_client(change).await
            }
        }
    }

    /// A change of the client that makes nothing: it removes the entry, drops its row, or is a
    /// word. Gives the entry's number while the app still has it.
    async fn leave_client(&self, change: &Change) -> (Effect, Option<i64>) {
        match change {
            Change::Delete { remote_id, why } => {
                match self.arr.delete(Resource::Client, *remote_id).await {
                    Ok(()) => match self.forget(RemoteKind::Client, 0).await {
                        Ok(()) => (Effect::Removed(*why), None),
                        Err(effect) => (effect, None),
                    },
                    Err(error) => (failure(error), Some(*remote_id)),
                }
            }
            Change::Forget => match self.forget(RemoteKind::Client, 0).await {
                Ok(()) => (Effect::Forgotten, None),
                Err(effect) => (effect, None),
            },
            Change::Wait(why) => (Effect::Waiting(why.clone()), None),
            Change::Absent(why) => (Effect::NotWanted(*why), None),
            Change::Keep { remote_id, .. } => (Effect::Unchanged, Some(*remote_id)),
            Change::Create | Change::Update { .. } => (
                Effect::Failed("fusenet wants no download client".to_owned()),
                None,
            ),
        }
    }

    /// What fusenet's indexers give a sync to go on, caps included.
    async fn infos(&self) -> Vec<IndexerInfo> {
        let mut infos = Vec::new();
        for indexer in &self.snap.settings.indexers {
            let id = indexer.id.get();
            let (caps, caps_error) = if indexer.enabled {
                match self.sync.inner.indexers.category_ids(self.snap, id).await {
                    Ok(caps) => (Some(caps), String::new()),
                    Err(why) => (None, why),
                }
            } else {
                (None, String::new())
            };
            infos.push(IndexerInfo {
                id,
                name: indexer.name.clone(),
                enabled: indexer.enabled,
                caps,
                caps_error,
            });
        }
        infos
    }

    async fn sync_indexers(&self, rows: &[AppRemote], client: Option<i64>, lines: &mut Vec<Line>) {
        let listed = match self.list(Resource::Indexer).await {
            Ok(listed) => listed,
            Err(effect) => {
                lines.push(line("Indexers", effect));
                return;
            }
        };
        let remote: Vec<RemoteIndexer> = listed.iter().filter_map(wire::parse_indexer).collect();
        let feed = self.snap.keys.feed_key();
        let infos = self.infos().await;
        let wanted: BTreeMap<u16, Wanted> = infos
            .iter()
            .map(|info| (info.id, wanted_indexer(self.app, info, feed)))
            .collect();
        let owned = indexer_rows(rows);
        let plan = plan_indexers(
            self.app.fusenet_url.as_str(),
            &wanted,
            &owned,
            &remote,
            client,
        );
        let mut schema: Option<Value> = None;
        for (local, change) in &plan {
            let name = names(&infos, &remote, &wanted, &plan, *local);
            let effect = self
                .apply_indexer(
                    *local,
                    change,
                    wanted.get(local),
                    &listed,
                    client,
                    &mut schema,
                )
                .await;
            lines.push(line(name, effect));
        }
    }

    async fn apply_indexer(
        &self,
        local: u16,
        change: &Change,
        wanted: Option<&Wanted>,
        listed: &[Value],
        client: Option<i64>,
        schema: &mut Option<Value>,
    ) -> Effect {
        let Some(Wanted::Entry { spec, key: digest }) = wanted else {
            return self.leave_indexer(local, change).await;
        };
        let feed = self.snap.keys.feed_key();
        let record = |remote_id| AppRemote {
            kind: RemoteKind::Indexer,
            local_id: local,
            remote_id,
            key: Some(*digest),
        };
        match change {
            Change::Create => {
                if schema.is_none() {
                    match self.arr.schema(Resource::Indexer).await {
                        Ok(found) => *schema = Some(found),
                        Err(error) => return failure(error),
                    }
                }
                let Some(schema) = schema.as_ref() else {
                    return Effect::Failed("the app did not give a schema".to_owned());
                };
                let priority = self
                    .snap
                    .settings
                    .indexers
                    .iter()
                    .find(|indexer| indexer.id.get() == local)
                    .map_or(25, |indexer| indexer.priority);
                let body = wire::new_indexer(schema, spec, client, feed, priority);
                match self.arr.create(Resource::Indexer, &body).await {
                    Ok(made) => match made.get("id").and_then(Value::as_i64) {
                        Some(id) => self
                            .remember(record(id))
                            .await
                            .map_or_else(|effect| effect, |()| Effect::Created),
                        None => Effect::Failed(
                            "the app did not say the number of the indexer it made".to_owned(),
                        ),
                    },
                    Err(error) => failure(error),
                }
            }
            Change::Update {
                remote_id, fields, ..
            } => {
                let Some(base) = find(listed, *remote_id) else {
                    return Effect::Failed("the app no longer lists it".to_owned());
                };
                let body = wire::indexer_resource(
                    base.clone(),
                    spec,
                    client,
                    fields.contains(&appsync::Field::Key).then_some(feed),
                );
                match self.arr.update(Resource::Indexer, *remote_id, &body).await {
                    Ok(()) => self
                        .remember(record(*remote_id))
                        .await
                        .map_or_else(|effect| effect, |()| Effect::Updated(fields.clone())),
                    Err(error) => failure(error),
                }
            }
            Change::Keep { remote_id, adopted } => {
                if *adopted && let Err(effect) = self.remember(record(*remote_id)).await {
                    return effect;
                }
                Effect::Unchanged
            }
            Change::Delete { .. } | Change::Forget | Change::Wait(_) | Change::Absent(_) => {
                self.leave_indexer(local, change).await
            }
        }
    }

    /// A change of an indexer that makes nothing: it removes an entry, drops a row, or is a word.
    async fn leave_indexer(&self, local: u16, change: &Change) -> Effect {
        match change {
            Change::Delete { remote_id, why } => {
                match self.arr.delete(Resource::Indexer, *remote_id).await {
                    Ok(()) => self
                        .forget(RemoteKind::Indexer, local)
                        .await
                        .map_or_else(|effect| effect, |()| Effect::Removed(*why)),
                    Err(error) => failure(error),
                }
            }
            Change::Forget => self
                .forget(RemoteKind::Indexer, local)
                .await
                .map_or_else(|effect| effect, |()| Effect::Forgotten),
            Change::Wait(why) => Effect::Waiting(why.clone()),
            Change::Absent(why) => Effect::NotWanted(*why),
            Change::Keep { .. } => Effect::Unchanged,
            Change::Create | Change::Update { .. } => {
                Effect::Failed("fusenet wants no entry for this indexer".to_owned())
            }
        }
    }

    // ---- test

    async fn test(&self, lines: &mut Vec<Line>) {
        let Some(rows) = self.rows(lines).await else {
            return;
        };
        for (resource, label) in [(Resource::Client, CLIENT), (Resource::Indexer, "Indexers")] {
            let kind = match resource {
                Resource::Client => RemoteKind::Client,
                Resource::Indexer => RemoteKind::Indexer,
            };
            let mine: Vec<&AppRemote> = rows.iter().filter(|row| row.kind == kind).collect();
            if mine.is_empty() {
                continue;
            }
            let listed = match self.list(resource).await {
                Ok(listed) => listed,
                Err(effect) => {
                    lines.push(line(label, effect));
                    continue;
                }
            };
            for row in mine {
                let Some(value) = find(&listed, row.remote_id) else {
                    lines.push(line(
                        subject_of(resource, label, None),
                        Effect::Failed(
                            "the app does not have it any more: sync to make it again".to_owned(),
                        ),
                    ));
                    continue;
                };
                let effect = match self.arr.test(resource, value).await {
                    Ok(()) => Effect::Passed,
                    Err(error) => failure(error),
                };
                lines.push(line(subject_of(resource, label, Some(value)), effect));
            }
        }
    }

    // ---- disconnect

    async fn disconnect(&self, lines: &mut Vec<Line>) {
        let Some(rows) = self.rows(lines).await else {
            return;
        };
        let client_owned = rows
            .iter()
            .find(|row| row.kind == RemoteKind::Client)
            .map(owned_of);
        if client_owned.is_some() {
            match self.list(Resource::Client).await {
                Ok(listed) => {
                    let remote: Vec<RemoteClient> = listed
                        .iter()
                        .filter_map(|value| wire::parse_client(self.facts, value))
                        .collect();
                    let change = plan_client(
                        &appsync::Address::of(&self.app.fusenet_url),
                        None,
                        client_owned,
                        &remote,
                    );
                    let (effect, _) = self.leave_client(&change).await;
                    lines.push(line(CLIENT, effect));
                }
                Err(effect) => lines.push(line(CLIENT, effect)),
            }
        }
        let owned = indexer_rows(&rows);
        if owned.is_empty() {
            return;
        }
        let listed = match self.list(Resource::Indexer).await {
            Ok(listed) => listed,
            Err(effect) => {
                lines.push(line("Indexers", effect));
                return;
            }
        };
        let remote: Vec<RemoteIndexer> = listed.iter().filter_map(wire::parse_indexer).collect();
        let plan = plan_indexers(
            self.app.fusenet_url.as_str(),
            &BTreeMap::new(),
            &owned,
            &remote,
            None,
        );
        for (local, change) in &plan {
            let name = remote
                .iter()
                .find(|entry| {
                    matches!(change, Change::Delete { remote_id, .. } if *remote_id == entry.id)
                })
                .map_or_else(|| format!("Indexer {local}"), |entry| entry.name.clone());
            let effect = self.leave_indexer(*local, change).await;
            lines.push(line(name, effect));
        }
    }
}

/// What a line about an entry of the app calls it: the download client is always the same one, and
/// an indexer is the name the app has for it.
fn subject_of(resource: Resource, label: &str, entry: Option<&Value>) -> String {
    match (
        resource,
        entry.and_then(|entry| entry.get("name")?.as_str()),
    ) {
        (Resource::Indexer, Some(name)) => name.to_owned(),
        _ => label.to_owned(),
    }
}

fn owned_of(row: &AppRemote) -> Owned {
    Owned {
        remote_id: row.remote_id,
        key: row.key,
    }
}

fn indexer_rows(rows: &[AppRemote]) -> BTreeMap<u16, Owned> {
    rows.iter()
        .filter(|row| row.kind == RemoteKind::Indexer)
        .map(|row| (row.local_id, owned_of(row)))
        .collect()
}

/// The resource of `listed` that has this number.
fn find(listed: &[Value], id: i64) -> Option<&Value> {
    listed
        .iter()
        .find(|value| value.get("id").and_then(Value::as_i64) == Some(id))
}

/// What a line about one of fusenet's indexers calls it: the name it has or would have in the app,
/// else the name fusenet gives it.
fn names(
    infos: &[IndexerInfo],
    remote: &[RemoteIndexer],
    wanted: &BTreeMap<u16, Wanted>,
    plan: &BTreeMap<u16, Change>,
    local: u16,
) -> String {
    if let Some(Wanted::Entry {
        spec: IndexerSpec { name, .. },
        ..
    }) = wanted.get(&local)
    {
        return name.clone();
    }
    if let Some(Change::Delete { remote_id, .. }) = plan.get(&local)
        && let Some(entry) = remote.iter().find(|entry| entry.id == *remote_id)
    {
        return entry.name.clone();
    }
    infos
        .iter()
        .find(|info| info.id == local)
        .map_or_else(|| format!("Indexer {local}"), |info| info.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(task: Task, at: i64, failed_line: bool) -> Report {
        Report {
            task,
            at: Timestamp::from_secs(at),
            outcome: Outcome::Done,
            lines: failed_line
                .then(|| Line {
                    subject: "Download client fusenet".into(),
                    effect: Effect::Failed("TvCategory: Category does not exist".into()),
                })
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn an_app_that_stays_away_is_asked_less_and_less_often_and_at_least_every_hour() {
        let pace = Pace::default();
        let minutes = [1, 2, 3, 4, 5, 6, 7, 8, u32::MAX]
            .map(|failed| pace.retry_after(failed).as_secs() / 60);
        assert_eq!(minutes, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn a_good_sync_after_a_failed_test_drops_the_test_and_a_passed_test_stays() {
        let mut runs = Runs::first(report(Task::Test, 100, true));
        runs.record(report(Task::Sync, 200, true));
        assert!(runs.test.is_some(), "a sync that failed proves nothing");
        runs.record(report(Task::Sync, 300, false));
        assert!(runs.test.is_none(), "the failed test is stale");
        runs.record(report(Task::Test, 400, false));
        runs.record(report(Task::Sync, 500, false));
        assert!(
            runs.test.is_some(),
            "a test that passed stays beside the sync"
        );
    }
}
