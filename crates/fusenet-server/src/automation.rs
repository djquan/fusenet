//! Recurring download windows, wire-byte quotas and daily snapshots. A temporary policy never
//! edits the user's configured speed, server list or persisted pause.
pub(crate) mod zone;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use zone::{Today, Zone};

use fusenet::ByteRate;
use fusenet_config::{parse_rate, parse_size};
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::domain::{
    Timestamp,
    stats::{Calendar, DayCount},
};
use crate::settings::Live;
use crate::store::{MetaKey, Store, StoreError};

pub(crate) const DAYS: [&str; 10] = [
    "daily", "weekdays", "weekend", "sun", "mon", "tue", "wed", "thu", "fri", "sat",
];
pub(crate) const WINDOWS: usize = 8;

#[derive(Default, Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Window {
    pub days: String,
    pub start: String,
    pub end: String,
    pub rate: String,
}

#[derive(Default, Debug, Deserialize, Serialize)]
pub(crate) struct Plan {
    #[serde(default)]
    pub time_zone: Option<String>,
    pub windows: Vec<Window>,
    pub period: String,
    pub quota: String,
    pub providers: BTreeMap<String, String>,
    pub backup: String,
    #[serde(default)]
    pub keep: Option<u16>,
    /// Alternatives after the first blocked release per movie or episode in seven days.
    #[serde(default)]
    pub replacements: Option<u8>,
}

pub(crate) fn minute(text: &str) -> Option<i64> {
    fusenet_config::WallTime::parse(text).map(fusenet_config::WallTime::minutes)
}

impl Window {
    fn active(&self, now: Today<'_>) -> Option<bool> {
        let start = minute(&self.start)?;
        let end = minute(&self.end)?;
        let clock = now.minute;
        let day = now.number - i64::from(clock < start);
        let weekday = fusenet_newznab::weekday(day) as usize;
        let matches = match self.days.as_str() {
            "daily" => true,
            "weekdays" => (1..=5).contains(&weekday),
            "weekend" => weekday == 0 || weekday == 6,
            other if DAYS[3..].contains(&other) => DAYS[3 + weekday] == other,
            _ => return None,
        };
        Some(
            matches
                && if start < end {
                    clock >= start && clock < end
                } else {
                    clock >= start || clock < end
                },
        )
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct Policy {
    pub zone: Zone,
    pub paused: bool,
    pub rate: Option<ByteRate>,
    pub quota: bool,
    pub blocked: BTreeSet<String>,
}

impl Policy {
    pub fn exhausted(&self, servers: &crate::server_status::ServerStatus) -> bool {
        self.quota
            || (!self.blocked.is_empty()
                && servers
                    .usable()
                    .iter()
                    .all(|s| self.blocked.contains(&s.name)))
    }

    pub fn stops_queue(&self, servers: &crate::server_status::ServerStatus) -> bool {
        self.paused || self.exhausted(servers)
    }

    pub fn limit(&self, manual: Option<ByteRate>) -> Option<ByteRate> {
        self.rate.into_iter().chain(manual).min()
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.paused {
            let reason = if self.zone.available() {
                "Scheduled pause"
            } else {
                "Paused · Time zone unavailable"
            };
            parts.push(reason.into());
        }
        if self.quota {
            parts.push("Download quota reached".into());
        }
        if let Some(rate) = self.rate {
            parts.push(format!(
                "Scheduled limit · {}",
                crate::settings::rate_text(rate)
            ));
        }
        if !self.blocked.is_empty() {
            parts.push(format!(
                "Quota reached · {}",
                self.blocked.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        parts.join(" · ")
    }
}

impl Plan {
    pub fn zone_name(&self) -> &str {
        self.time_zone.as_deref().unwrap_or("UTC")
    }

    pub fn replacements(&self) -> u8 {
        self.replacements.unwrap_or(4)
    }

    pub fn copies(&self) -> u16 {
        self.keep.unwrap_or(7)
    }

    pub async fn load(store: &Store) -> Result<Self, StoreError> {
        Self::decode(store.meta(MetaKey::Automation).await?)
    }

    fn decode(saved: Option<Vec<u8>>) -> Result<Self, StoreError> {
        match saved {
            None => Ok(Self {
                period: "month".into(),
                ..Self::default()
            }),
            Some(data) => serde_json::from_slice(&data)
                .map_err(|_| StoreError::Unrepresentable("download schedule")),
        }
    }

    /// Rehearse startup validation without applying the backup's settings.
    /// Use a working clock so every window is checked, even if the named
    /// zone is missing on this host. Usage affects limits, not validity.
    pub(crate) fn check_saved(saved: Option<Vec<u8>>) -> Result<(), StoreError> {
        Self::decode(saved)?
            .policy(Timestamp::from_secs(0), &[], Zone::default())
            .map(|_| ())
            .ok_or(StoreError::Unrepresentable("download schedule"))
    }

    fn period_start<'a>(&self, calendar: &'a Calendar) -> Option<&'a str> {
        match self.period.as_str() {
            "day" => Some(&calendar.today),
            "week" => Some(&calendar.week_start),
            "month" => Some(&calendar.month_start),
            _ => None,
        }
    }

    pub fn policy(&self, now: Timestamp, days: &[DayCount], zone: Zone) -> Option<Policy> {
        let mut state = Policy {
            paused: !self.windows.is_empty() && !zone.available(),
            zone,
            ..Policy::default()
        };
        if self.windows.len() > WINDOWS
            || self.replacements() > 4
            || !(1..=365).contains(&self.copies())
        {
            return None;
        }
        let today = state.zone.today(now);
        for w in &self.windows {
            let Some(today) = today else { break };
            let active = w.active(today)?;
            if w.rate == "pause" {
                state.paused |= active;
            } else {
                let cap = parse_rate(&w.rate).ok()?;
                if active {
                    state.rate = state.limit(Some(cap));
                }
            }
        }
        if !self.backup.is_empty() {
            minute(&self.backup)?;
        }
        if self.quota.is_empty() && self.providers.is_empty() {
            return Some(state);
        }
        let calendar = Calendar::of(now);
        let period = self.period_start(&calendar)?..=calendar.today.as_str();
        let mut total = 0u64;
        let mut by_server = BTreeMap::new();
        for row in days.iter().filter(|row| period.contains(&row.day.as_str())) {
            total = total.saturating_add(row.bytes);
            if !self.providers.is_empty() {
                let used = by_server.entry(row.server.as_str()).or_insert(0u64);
                *used = used.saturating_add(row.bytes);
            }
        }
        let reached = |limit: &str, used: u64| {
            let bytes = parse_size(limit).ok()?.bytes();
            (bytes != 0).then_some(used >= bytes)
        };
        if !self.quota.is_empty() {
            state.quota = reached(&self.quota, total)?;
        }
        for (name, cap) in &self.providers {
            let used = by_server.get(name.as_str()).copied().unwrap_or_default();
            if reached(cap, used)? {
                state.blocked.insert(name.clone());
            }
        }
        Some(state)
    }

    pub async fn apply(
        &self,
        store: &Store,
        live: &Live,
        now: Timestamp,
        save: bool,
    ) -> Result<bool, StoreError> {
        let zone = live.engine().zone().resolve(self.zone_name()).await;
        if save && !zone.available() {
            return Err(StoreError::Unrepresentable("time zone"));
        }
        let limited = !self.quota.is_empty() || !self.providers.is_empty();
        let days = if limited {
            let calendar = Calendar::of(now);
            let from = self
                .period_start(&calendar)
                .ok_or(StoreError::Unrepresentable("download schedule"))?;
            store.quota_days(from.to_owned(), calendar.today).await?
        } else {
            vec![]
        };
        let policy = self
            .policy(now, &days, zone)
            .ok_or(StoreError::Unrepresentable("download schedule"))?;
        if save {
            let data = serde_json::to_vec(self)
                .map_err(|_| StoreError::Unrepresentable("download schedule"))?;
            store.set_meta(MetaKey::Automation, data).await?;
        }
        Ok(live.install_policy(policy))
    }
}

/// Serialized with schedule edits so a save and the scheduler never publish
/// two copies for one day. The store retains the last success across restarts.
#[derive(Debug, Default)]
pub(crate) enum DailyBackup {
    #[default]
    Waiting,
    Failed(Timestamp),
    Saved {
        day: i64,
        cleanup_failed: bool,
    },
}

impl DailyBackup {
    fn ready(&self, now: Timestamp, today: i64) -> bool {
        match self {
            Self::Waiting => true,
            Self::Saved { day, .. } => today != *day,
            Self::Failed(at) => !(0..900).contains(&now.secs().saturating_sub(at.secs())),
        }
    }

    pub(crate) fn warning(&self) -> Option<&'static str> {
        match self {
            Self::Failed(_) => Some("Backup failed"),
            Self::Saved {
                cleanup_failed: true,
                ..
            } => Some("Backup saved · Cleanup failed"),
            _ => None,
        }
    }

    pub(crate) async fn check(
        &mut self,
        plan: &Plan,
        app: &AppState,
        now: Timestamp,
        saving: bool,
    ) {
        let Some(at) = minute(&plan.backup) else {
            *self = Self::Waiting;
            return;
        };
        let zone = app.live().engine().zone();
        let Some(today) = zone.today(now) else { return };
        let day = today.number;
        let retry = saving && matches!(self, Self::Failed(_));
        if now < today.at(at) || (!retry && !self.ready(now, day)) {
            return;
        }
        let copy = match Self::snapshot(app, now, day).await {
            Ok(Some(path)) => path,
            Ok(None) => {
                *self = Self::Saved {
                    day,
                    cleanup_failed: false,
                };
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "scheduled backup failed");
                *self = Self::Failed(now);
                return;
            }
        };
        let result = crate::backup::prune(&copy, plan.copies()).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "scheduled backup saved but cleanup failed");
        }
        *self = Self::Saved {
            day,
            cleanup_failed: result.is_err(),
        };
    }

    async fn snapshot(
        app: &AppState,
        now: Timestamp,
        day: i64,
    ) -> Result<Option<std::path::PathBuf>, crate::backup::BackupError> {
        let day = crate::domain::stats::day_text(day);
        let store = app.store();
        if store
            .meta(MetaKey::LastBackup)
            .await?
            .as_deref()
            .is_some_and(|d| d == day.as_bytes())
        {
            return Ok(None);
        }
        let startup = app.startup();
        let copy =
            crate::backup::scheduled(store, &startup.data_dir, &startup.config_path, now).await?;
        store.set_meta(MetaKey::LastBackup, day).await?;
        Ok(Some(copy))
    }
}

pub(crate) async fn run(app: AppState) {
    loop {
        let delay = match tick(&app).await {
            Ok(true) => 5,
            Ok(false) => 60 - Timestamp::now().secs().rem_euclid(60) as u64,
            Err(error) => {
                tracing::warn!(%error,"cannot refresh download schedule");
                60
            }
        };
        tokio::select! {
            _=tokio::time::sleep(Duration::from_secs(delay))=>{},
            _=app.live().engine().schedule_changed.notified()=>{},
        }
    }
}

async fn tick(app: &AppState) -> Result<bool, StoreError> {
    let mut daily = app.live().engine().automation.lock().await;
    let now = Timestamp::now();
    let plan = Plan::load(app.store()).await?;
    if plan.apply(app.store(), app.live(), now, false).await? {
        app.dispatcher().wake();
    }
    daily.check(&plan, app, now, false).await;
    Ok(!plan.providers.is_empty() || !plan.quota.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saved_windows_follow_local_weekdays_and_both_clock_changes() {
        use crate::redact::Redactor;
        use crate::store::{DataDirLock, testing::TempDir};
        use fusenet_config::{ConfigFile, Env};
        use fusenet_newznab::days_from_civil;

        let dir = TempDir::new("local-schedule");
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let file = ConfigFile::create(dir.path().join("config.toml"), env, "").unwrap();
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let live = Live::start(&file, Redactor::new()).unwrap();
        let mut plan = Plan::load(&store).await.unwrap();
        plan.windows.push(Window {
            days: "sat".into(),
            start: "23:00".into(),
            end: "03:30".into(),
            rate: "pause".into(),
        });
        let mut saved = serde_json::to_value(&plan).unwrap();
        saved["time_zone"] = "America/Los_Angeles".into();
        store
            .set_meta(MetaKey::Automation, serde_json::to_vec(&saved).unwrap())
            .await
            .unwrap();
        let plan = Plan::load(&store).await.unwrap();
        // UTC on Sundays, including the skipped hour in March and the repeated hour in November.
        for (month, day, hour, minute, paused) in [
            (3, 8, 6, 59, false),
            (3, 8, 7, 0, true),
            (3, 8, 9, 59, true),
            (3, 8, 10, 0, true),
            (3, 8, 10, 30, false),
            (11, 1, 5, 59, false),
            (11, 1, 6, 0, true),
            (11, 1, 8, 30, true),
            (11, 1, 9, 30, true),
            (11, 1, 11, 30, false),
        ] {
            let now = Timestamp::from_secs(
                days_from_civil(2026, month, day) * 86400 + hour * 3600 + minute * 60,
            );
            plan.apply(&store, &live, now, false).await.unwrap();
            assert_eq!(
                live.engine().policy().paused,
                paused,
                "{month}/{day} {hour}:{minute} UTC"
            );
        }
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_zone_explains_the_pause_and_leaves_unscheduled_downloads_alone() {
        let now = Timestamp::from_secs(0);
        let missing = Zone::default().resolve("America/Missing").await;
        let mut plan = Plan::default();
        assert!(!plan.policy(now, &[], missing.clone()).unwrap().paused);
        plan.windows.push(Window {
            days: "daily".into(),
            start: "08:00".into(),
            end: "20:00".into(),
            rate: "1MB/s".into(),
        });
        let held = plan.policy(now, &[], missing).unwrap();
        assert!(held.paused);
        assert!(
            held.summary().contains("Time zone unavailable"),
            "{}",
            held.summary()
        );
        assert!(!plan.policy(now, &[], Zone::default()).unwrap().paused);
    }

    #[test]
    fn a_failed_backup_is_not_repeated_on_quota_ticks_and_a_new_day_can_still_run() {
        let at = Timestamp::from_secs;
        let failed = DailyBackup::Failed(at(600));
        assert!(!failed.ready(at(605), 0));
        assert!(!failed.ready(at(1499), 0));
        assert!(failed.ready(at(1500), 0));
        assert!(
            failed.ready(at(500), 0),
            "a clock correction must not stall backups"
        );
        let done = DailyBackup::Saved {
            day: 0,
            cleanup_failed: true,
        };
        assert!(!done.ready(at(86399), 0));
        assert!(done.ready(at(86400), 1));
        assert!(
            done.ready(at(-1), -1),
            "a future backup must not suppress today"
        );
    }

    #[test]
    fn an_overnight_window_belongs_to_the_day_it_started_and_respects_a_lower_manual_limit() {
        let rule = Window {
            days: "fri".into(),
            start: "22:00".into(),
            end: "06:00".into(),
            rate: "1MB/s".into(),
        };
        let plan = Plan {
            windows: vec![rule],
            ..Plan::default()
        };
        // 1970-01-02 was Friday.
        for (hour, on) in [
            (21, false),
            (22, true),
            (29, true),
            (30, false),
            (46, false),
        ] {
            let policy = plan
                .policy(
                    Timestamp::from_secs(86400 + hour * 3600),
                    &[],
                    Zone::default(),
                )
                .unwrap();
            assert_eq!(policy.rate.is_some(), on);
            assert_eq!(policy.limit(ByteRate::new(100)), ByteRate::new(100));
            assert_eq!(
                policy.limit(None),
                if on { ByteRate::new(1_000_000) } else { None }
            );
        }
    }

    #[test]
    fn providers_and_the_global_quota_reset_on_their_own_calendar_boundaries() {
        let mut plan = Plan {
            period: "month".into(),
            quota: "2MB".into(),
            ..Plan::default()
        };
        plan.providers.insert("a".into(), "1MB".into());
        let mut days = vec![DayCount {
            server: "a".into(),
            day: "1970-01-01".into(),
            bytes: 1_000_000,
            tried: 2,
            ok: 1,
            contribution: Default::default(),
        }];
        let now = Timestamp::from_secs(86_400);
        let policy = plan.policy(now, &days, Zone::default()).unwrap();
        assert!(policy.blocked.contains("a"));
        assert!(!policy.quota);
        days.push(DayCount {
            server: "b".into(),
            ..days[0].clone()
        });
        assert!(plan.policy(now, &days, Zone::default()).unwrap().quota);
        assert_eq!(
            plan.policy(Timestamp::from_secs(31 * 86400), &days, Zone::default())
                .unwrap(),
            Policy::default()
        );
        plan.period = "day".into();
        assert_eq!(
            plan.policy(now, &days, Zone::default()).unwrap(),
            Policy::default()
        );
    }
}
