//! Scheduled and on-demand audits share the same mount checks, walk limits and permits.
//! The daily sweep has its own task. A slow share cannot delay a bandwidth or quota change.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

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
    pub last: Option<Sweep>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Sweep {
    pub started: i64,
    pub roots: Vec<Summary>,
}

/// Retain only counts and the identity of the checked root. Opening a result
/// reads the current files, so no saved observation authorizes a repair.
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Summary {
    source: String,
    id: Option<i64>,
    path: PathBuf,
    pub checked: usize,
    pub issues: usize,
    pub missing: usize,
    pub duplicates: usize,
    pub imports: usize,
    pub partial: bool,
    pub unavailable: bool,
}

impl Summary {
    fn of(location: &Location, report: Option<Report>) -> Self {
        let mut summary = Self {
            source: location.kind.source().to_owned(),
            id: location.id,
            path: location.library.root().to_owned(),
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

    pub fn matches(&self, location: &Location) -> bool {
        self.source == location.kind.source()
            && self.id == location.id
            && self.path == location.library.root()
    }
}

impl Sweep {
    pub fn attention(&self) -> Option<String> {
        let issues = self
            .roots
            .iter()
            .fold(0usize, |sum, r| sum.saturating_add(r.issues));
        let offline = self.roots.iter().filter(|r| r.unavailable).count();
        let partial = self.roots.iter().filter(|r| r.partial).count();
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
        (!parts.is_empty()).then(|| parts.join(" · "))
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

    pub fn due(&self, now: Timestamp) -> bool {
        let Some(minute) = minute(&self.at) else {
            return false;
        };
        let today = now.secs().div_euclid(86_400);
        self.requested
            || (now.secs().rem_euclid(86_400) >= minute * 60
                && self.last.as_ref().is_none_or(|last| {
                    last.started.div_euclid(86_400) != today
                        || last.started.rem_euclid(86_400) < minute * 60
                }))
    }
}

pub(crate) async fn attention(store: &Store) -> Result<Option<String>, StoreError> {
    let (schedule, _) = Schedule::load(store).await?;
    Ok(schedule.last.as_ref().and_then(Sweep::attention))
}

async fn tick(app: &AppState, now: Timestamp) -> Result<(), StoreError> {
    let store = app.store();
    let (mut schedule, before) = Schedule::load(store).await?;
    if schedule.due(now) {
        let locations = locations(store, &app.snapshot()).await?;
        let mut roots = Vec::new();
        for location in &locations {
            if store.meta(MetaKey::LibraryCheck).await? != before {
                return Ok(());
            }
            let report = check(store, location, &locations).await?;
            roots.push(Summary::of(location, report));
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
            _ = app.library_check().notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(attention(&store).await.unwrap().is_none());
        assert!(Schedule::load(&store).await.unwrap().0.at.is_empty());
        store.shutdown().await.unwrap();
    }

    #[test]
    fn an_overnight_check_is_due_once_per_utc_day_even_after_a_restart() {
        let at = Timestamp::from_secs;
        let mut schedule = Schedule::default();
        assert!(!schedule.due(at(86_399)));
        schedule.at = "03:00".into();
        assert!(!schedule.due(at(10_799)));
        assert!(schedule.due(at(10_800)));
        schedule.last = Some(Sweep {
            started: 10_800,
            roots: vec![],
        });
        let saved = serde_json::to_vec(&schedule).unwrap();
        let mut reloaded: Schedule = serde_json::from_slice(&saved).unwrap();
        assert!(!reloaded.due(at(86_399)));
        assert!(!reloaded.due(at(86_400)));
        assert!(reloaded.due(at(86_400 + 10_800)));
        reloaded.requested = true;
        assert!(reloaded.due(at(11_000)));
    }
}
