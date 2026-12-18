//! Library placement runs independently of indexer availability. A search round checks
//! the latest TV feed and rotates one missing episode through a targeted search.

use super::selection::{self, Target, automation_skip, storage};
use crate::app::AppState;

use std::collections::HashMap;
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval};

#[derive(Default)]
struct Schedule {
    last: Option<i64>,
    cursor: i64,
}

impl Schedule {
    fn due(&mut self, now: i64, minutes: u32) -> bool {
        if minutes == 0 {
            self.last = None;
            return false;
        }
        if let Some(last) = self.last
            && now >= last
            && now - last < i64::from(minutes) * 60
        {
            return false;
        }
        self.last = Some(now);
        true
    }

    async fn check(&mut self, app: &AppState) -> Result<(), String> {
        let store = app.store();
        let (minutes, fallback) = store.automation().await.map_err(storage)?;
        let now = app.indexers().clock().now().secs();
        if !self.due(now, minutes) {
            return Ok(());
        }
        let mut history = HashMap::<i64, Vec<_>>::new();
        for grab in store.media_grabs().await.map_err(storage)? {
            history.entry(grab.episode_id).or_default().push(grab);
        }
        let attempts = |id| history.get(&id).map_or(&[][..], Vec::as_slice);
        let mut wanted = store.list_wanted(now).await.map_err(storage)?;
        wanted.retain(|e| automation_skip(attempts(e.id), e.id, fallback).is_ok());
        if wanted.is_empty() {
            return Ok(());
        }
        wanted.sort_by_key(|e| e.id);
        let next = wanted
            .iter()
            .find(|e| e.id > self.cursor)
            .unwrap_or(&wanted[0])
            .id;
        self.cursor = next;
        let series = store
            .list_series()
            .await
            .map_err(storage)?
            .into_iter()
            .map(|s| (s.id, s))
            .collect::<HashMap<_, _>>();
        let profiles = store.quality_profiles().await.map_err(storage)?;
        let mut feed: HashMap<_, Vec<_>> = HashMap::new();
        for row in selection::search(app, None).await.rows {
            if let Some(key) = selection::release_key(&row.release.title) {
                feed.entry(key).or_default().push(row);
            }
        }
        for episode in wanted {
            let Some(show) = series.get(&episode.series_id) else {
                continue;
            };
            let Some(profile) = profiles.iter().find(|p| p.id == show.profile_id) else {
                continue;
            };
            let id = episode.id;
            let target = Target {
                series: show.clone(),
                episode,
                profile: profile.clone(),
            };
            let mut rows = feed.remove(&target.key()).unwrap_or_default();
            if id == next {
                let result = selection::search(app, Some(&target)).await;
                rows.extend(result.rows);
            } else if rows.is_empty() {
                continue;
            }
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| seen.insert(row.id));
            store
                .record_episode_search(id, rows.len())
                .await
                .map_err(storage)?;
            let skip = automation_skip(attempts(id), id, fallback)?;
            if let Some(winner) = target.winner(&rows, &skip)
                && let Err(error) = selection::grab(app, id, winner, true).await
            {
                tracing::warn!(id,%error,"could not queue a wanted episode");
            }
        }
        Ok(())
    }
}

pub(crate) async fn searches(app: AppState) {
    let mut schedule = Schedule::default();
    let mut timer = interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        if let Err(error) = schedule.check(&app).await {
            tracing::warn!(%error,"automatic search failed");
        }
    }
}

pub(crate) async fn imports(app: AppState) {
    let mut timer = interval(Duration::from_secs(3));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        match app.store().ready_imports().await {
            Ok(ids) => {
                for id in ids {
                    let permissions = app.snapshot().settings.downloads.permissions;
                    if let Err(error) = super::import::run(app.store(), id, permissions).await {
                        tracing::warn!(id,%error,"episode import failed");
                    }
                }
            }
            Err(error) => tracing::warn!(%error,"could not read pending imports"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_search_is_opt_in_and_misses_do_not_accumulate() {
        let mut schedule = Schedule::default();
        assert!(!schedule.due(0, 0));
        assert!(schedule.due(1, 15));
        assert!(!schedule.due(900, 15));
        assert!(schedule.due(901, 15));
        assert!(schedule.due(10_000, 15));
        assert!(!schedule.due(10_001, 15));
        assert!(!schedule.due(10_002, 0));
        assert!(schedule.due(10_003, 60));
    }
}
