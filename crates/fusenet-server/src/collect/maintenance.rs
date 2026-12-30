//! Scheduled and on-demand audits share the same mount checks, walk limits and permits.
//! The daily sweep has its own task. A slow share cannot delay a bandwidth or quota change.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, Semaphore};

use super::{
    Library,
    health::{self, Problem, Report},
    inventory,
};
use crate::app::AppState;
use crate::automation::minute;
use crate::domain::Timestamp;
use crate::settings::Snapshot;
use crate::store::{LibraryKind, MetaKey, Store, StoreError};

static CHECKS: Semaphore = Semaphore::const_new(2);

pub(crate) struct Location {
    pub kind: LibraryKind,
    pub id: Option<i64>,
    pub library: Library,
}

pub(crate) async fn locations(store: &Store, snap: &Snapshot) -> Result<Vec<Location>, StoreError> {
    let roots = store.library_roots().await?;
    let mut locations = Vec::new();
    for (kind, category) in [
        (LibraryKind::Series, &snap.settings.series.category),
        (LibraryKind::Movies, &snap.settings.movies.category),
    ] {
        let library = Library::of(snap, kind, category);
        if library.configured() {
            locations.push(Location {
                kind,
                id: None,
                library: library.clone(),
            });
        }
        for root in roots.iter().filter(|r| r.kind == kind) {
            locations.push(Location {
                kind,
                id: Some(root.id),
                library: library.clone().at(Some(&root.path)),
            });
        }
    }
    Ok(locations)
}

pub(crate) async fn check(
    store: &Store,
    location: &Location,
    locations: &[Location],
) -> Result<Option<Report>, StoreError> {
    let Ok(permit) = CHECKS.acquire().await else {
        return Ok(None);
    };
    if !location.library.can_scan(store, location.id).await? {
        return Ok(None);
    }
    let kind = location.kind;
    let root = location.library.root().to_owned();
    let shared = locations
        .iter()
        .filter(|l| l.library.root() == root && (l.kind, l.id) != (kind, location.id))
        .map(|l| (l.kind, l.id))
        .collect();
    let mut catalogue = store
        .audit(kind, location.id, shared, inventory::ENTRIES)
        .await?;
    // A category may sit below another one. It has its own check.
    for other in locations {
        if let Ok(path) = other.library.root().strip_prefix(&root)
            && !path.as_os_str().is_empty()
        {
            catalogue.other_folders.insert(path.to_owned());
        }
    }
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if !Library::valid_root(&root) {
            return None;
        }
        health::check(&root, kind, catalogue).ok()
    })
    .await
    .unwrap_or_default())
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Schedule {
    pub at: String,
    pub requested: bool,
    #[serde(default)]
    pub media: bool,
    pub last: Option<Sweep>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Sweep {
    pub started: i64,
    pub roots: Vec<Summary>,
}

/// Saved findings link back to the catalogue. Neither release names nor
/// filenames from the probe enter this report.
#[derive(Deserialize, Serialize)]
pub(crate) struct Mismatch {
    pub owner: i64,
    pub label: String,
    pub details: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Verification {
    pub inspected: usize,
    pub unavailable: usize,
    pub mismatches: Vec<Mismatch>,
}

/// A saved observation never authorizes a repair.
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Summary {
    source: String,
    id: Option<i64>,
    // Extra roots have immutable paths and SQLite never reuses their IDs.
    // Only primary roots follow a configurable category path.
    path: Option<PathBuf>,
    pub checked: usize,
    pub issues: usize,
    pub missing: usize,
    pub duplicates: usize,
    pub imports: usize,
    pub partial: bool,
    pub unavailable: bool,
    #[serde(default)]
    pub media: Option<Verification>,
}

impl Summary {
    fn of(location: &Location, report: Option<Report>) -> Self {
        let mut summary = Self {
            source: location.kind.source().to_owned(),
            id: location.id,
            path: location
                .id
                .is_none()
                .then(|| location.library.root().to_owned()),
            unavailable: report.is_none(),
            ..Self::default()
        };
        if let Some(report) = report {
            summary.checked = report.checked;
            summary.partial = report.partial;
            summary.issues = report.findings.len();
            for issue in report.findings {
                match issue.problem {
                    Problem::Missing => summary.missing += 1,
                    Problem::Duplicate(_) => summary.duplicates += 1,
                    Problem::Import { .. } => summary.imports += 1,
                    _ => {}
                }
            }
        }
        summary
    }

    fn has_findings(&self) -> bool {
        self.issues > 0 || self.unavailable || self.partial
    }

    pub fn matches(&self, location: &Location) -> bool {
        self.source == location.kind.source()
            && self.id == location.id
            && (self.id.is_some() || self.path.as_deref() == Some(location.library.root()))
    }
}

impl Sweep {
    async fn attention(
        &self,
        store: &Store,
        snap: &Snapshot,
    ) -> Result<Option<String>, StoreError> {
        let extras = if self
            .roots
            .iter()
            .any(|r| r.id.is_some() && r.has_findings())
        {
            store.library_root_ids().await?
        } else {
            Vec::new()
        };
        let mut issues = 0usize;
        let mut offline = 0usize;
        let mut partial = 0usize;
        for root in self.roots.iter().filter(|r| r.has_findings()) {
            let current = match root.id {
                Some(id) => extras.contains(&id),
                None => {
                    let (kind, category) = match LibraryKind::from_source(&root.source) {
                        Some(LibraryKind::Movies) => {
                            (LibraryKind::Movies, &snap.settings.movies.category)
                        }
                        Some(LibraryKind::Series) => {
                            (LibraryKind::Series, &snap.settings.series.category)
                        }
                        None => continue,
                    };
                    let library = Library::of(snap, kind, category);
                    library.configured() && root.path.as_deref() == Some(library.root())
                }
            };
            if current {
                issues = issues.saturating_add(root.issues);
                offline += usize::from(root.unavailable);
                partial += usize::from(root.partial);
            }
        }
        let mut parts = Vec::new();
        if issues > 0 {
            let label = if issues == 1 { "issue" } else { "issues" };
            parts.push(format!("{issues} {label}"));
        }
        if offline > 0 {
            parts.push(format!("{offline} unavailable"));
        }
        if partial > 0 {
            parts.push(format!("{partial} incomplete"));
        }
        Ok((!parts.is_empty()).then(|| parts.join(" · ")))
    }
}

impl Schedule {
    pub async fn load(store: &Store) -> Result<(Self, Option<Vec<u8>>), StoreError> {
        let before = store.meta(MetaKey::LibraryCheck).await?;
        let schedule = match &before {
            Some(bytes) => serde_json::from_slice(bytes)
                .map_err(|_| StoreError::Unrepresentable("library check"))?,
            None => Self::default(),
        };
        Ok((schedule, before))
    }

    pub async fn save(&self, store: &Store, before: Option<Vec<u8>>) -> Result<bool, StoreError> {
        let bytes =
            serde_json::to_vec(self).map_err(|_| StoreError::Unrepresentable("library check"))?;
        store.update_library_check(before, bytes).await
    }

    pub fn due(&self, now: Timestamp, zone: &crate::automation::zone::Zone) -> bool {
        let Some(minute) = minute(&self.at) else {
            return false;
        };
        if self.requested {
            return true;
        }
        let Some(today) = zone.today(now) else {
            return false;
        };
        let cutoff = today.at(minute);
        now >= cutoff
            && self.last.as_ref().is_none_or(|last| {
                // A report dated tomorrow after a clock correction cannot cover today.
                last.started < cutoff.secs() || last.started >= today.at(24 * 60).secs()
            })
    }
}

/// Every navigation badge reads the current counts. Reuse the decoded report
/// while the stored bytes match, even if a request was dropped during Save.
#[derive(Default)]
pub(crate) struct Checks {
    pub changed: Notify,
    cache: Mutex<Cached>,
}

#[derive(Default)]
struct Cached {
    bytes: Vec<u8>,
    last: Option<Arc<Sweep>>,
}

impl Checks {
    fn report(&self, bytes: Vec<u8>) -> Result<Option<Arc<Sweep>>, StoreError> {
        let mut saved = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if saved.bytes != bytes {
            let schedule: Schedule = serde_json::from_slice(&bytes)
                .map_err(|_| StoreError::Unrepresentable("library check"))?;
            saved.last = schedule.last.map(Arc::new);
            saved.bytes = bytes;
        }
        Ok(saved.last.clone())
    }
}

pub(crate) async fn attention(
    app: &AppState,
    snap: &Snapshot,
) -> Result<Option<String>, StoreError> {
    let Some(bytes) = app.store().meta(MetaKey::LibraryCheck).await? else {
        return Ok(None);
    };
    match app.library_check().report(bytes)? {
        Some(sweep) => sweep.attention(app.store(), snap).await,
        None => Ok(None),
    }
}

async fn tick(app: &AppState, now: Timestamp) -> Result<(), StoreError> {
    let store = app.store();
    let (mut schedule, before) = Schedule::load(store).await?;
    if schedule.due(now, &app.live().engine().zone()) {
        let locations = locations(store, &app.snapshot()).await?;
        let mut roots = Vec::new();
        for location in &locations {
            if store.meta(MetaKey::LibraryCheck).await? != before {
                return Ok(());
            }
            let report = check(store, location, &locations).await?;
            let mut summary = Summary::of(location, report);
            if schedule.media && !summary.unavailable {
                let mut media = Verification::default();
                for file in store.recent_media(location.kind, location.id).await? {
                    if store.meta(MetaKey::LibraryCheck).await? != before {
                        return Ok(());
                    }
                    let Ok(permit) = super::media::READERS.acquire().await else {
                        return Ok(());
                    };
                    let Some(info) =
                        super::media::inspect(location.library.root(), &file, permit, false)
                            .await
                            .filter(|v| v.probed)
                    else {
                        media.unavailable += 1;
                        continue;
                    };
                    media.inspected += 1;
                    if !info.differences.is_empty() {
                        media.mismatches.push(Mismatch {
                            owner: file.owner,
                            label: file.label.chars().take(160).collect(),
                            details: info.differences,
                        });
                    }
                }
                summary.issues += media.mismatches.len();
                summary.media = Some(media);
            }
            roots.push(summary);
        }
        schedule.last = Some(Sweep {
            started: now.secs(),
            roots,
        });
        schedule.requested = false;
        schedule.save(store, before).await?;
    }
    Ok(())
}

pub(crate) async fn run(app: AppState) {
    loop {
        let now = app.indexers().clock().now();
        match tick(&app, now).await {
            Ok(()) => {}
            Err(StoreError::Closed) => return,
            Err(error) => {
                tracing::warn!(%error, "the scheduled library check could not run");
            }
        }
        // A disconnected request can leave a committed edit without a wake.
        let seconds = 60 - app.indexers().clock().now().secs().rem_euclid(60) as u64;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(seconds)) => {}
            _ = app.library_check().changed.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_repeated_hour_does_not_start_another_library_check() {
        let zone = crate::automation::zone::Zone::default()
            .resolve("America/Los_Angeles")
            .await;
        let mut schedule = Schedule {
            at: "01:30".into(),
            ..Schedule::default()
        };
        let first = 1_793_521_800;
        let at = Timestamp::from_secs;
        assert!(!schedule.due(at(first - 1), &zone));
        assert!(schedule.due(at(first), &zone));
        schedule.last = Some(Sweep {
            started: first,
            roots: vec![],
        });
        assert!(!schedule.due(at(first + 3600), &zone));
        assert!(!schedule.due(at(first + 86_400), &zone));
        assert!(schedule.due(at(first + 90_000), &zone));
    }

    #[tokio::test]
    async fn a_scan_finishing_after_turn_off_cannot_restore_the_schedule() {
        let dir = crate::store::testing::TempDir::new("library-schedule");
        let store = Store::open(crate::store::DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let enabled = Schedule {
            at: "02:00".into(),
            ..Schedule::default()
        };
        assert!(enabled.save(&store, None).await.unwrap());
        let (mut running, before) = Schedule::load(&store).await.unwrap();
        assert!(
            Schedule::default()
                .save(&store, before.clone())
                .await
                .unwrap()
        );
        running.last = Some(Sweep {
            started: 7200,
            roots: vec![Summary {
                missing: 1,
                issues: 1,
                ..Summary::default()
            }],
        });
        assert!(!running.save(&store, before).await.unwrap());
        let cache = Checks::default();
        let saved = serde_json::to_vec(&running).unwrap();
        let first = cache.report(saved.clone()).unwrap().unwrap();
        let again = cache.report(saved).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        let disabled = store.meta(MetaKey::LibraryCheck).await.unwrap().unwrap();
        assert!(cache.report(disabled).unwrap().is_none());
        assert!(Schedule::load(&store).await.unwrap().0.at.is_empty());
        store.shutdown().await.unwrap();
    }

    #[test]
    fn a_library_check_from_a_future_day_does_not_hide_a_due_check_after_a_clock_correction() {
        let schedule = Schedule {
            at: "08:00".into(),
            last: Some(Sweep {
                started: 86_400 + 8 * 3600,
                roots: vec![],
            }),
            ..Schedule::default()
        };
        let zone = crate::automation::zone::Zone::default();
        assert!(!schedule.due(Timestamp::from_secs(8 * 3600 - 1), &zone));
        assert!(schedule.due(Timestamp::from_secs(8 * 3600), &zone));
    }

    #[test]
    fn an_overnight_check_is_due_once_per_utc_day_even_after_a_restart() {
        let at = Timestamp::from_secs;
        let zone = crate::automation::zone::Zone::default();
        let mut schedule = Schedule::default();
        assert!(!schedule.due(at(86_399), &zone));
        schedule.at = "03:00".into();
        assert!(!schedule.due(at(10_799), &zone));
        assert!(schedule.due(at(10_800), &zone));
        schedule.last = Some(Sweep {
            started: 10_800,
            roots: vec![],
        });
        let saved = serde_json::to_vec(&schedule).unwrap();
        let mut reloaded: Schedule = serde_json::from_slice(&saved).unwrap();
        assert!(!reloaded.due(at(86_399), &zone));
        assert!(!reloaded.due(at(86_400), &zone));
        assert!(reloaded.due(at(86_400 + 10_800), &zone));
        reloaded.requested = true;
        assert!(reloaded.due(at(11_000), &zone));
    }
}
