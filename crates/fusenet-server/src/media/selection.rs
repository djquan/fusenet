//! Manual searches, previews and automatic searches use one selection policy.

use crate::app::AppState;
use crate::domain::media::score::{self, RejectReason, ReleaseCandidate, ScoreOutcome};
use crate::domain::{Episode, Quality, QualityProfile, Series};
use crate::indexers::Who;
use crate::indexers::aggregate::{Post, Scope, Search, normalized};
use crate::indexers::classify::Why;
use crate::release;
use crate::store::{GrabState, MediaGrab, StoreError};
use fusenet_newznab::{Function, Request, Season};
use std::collections::HashSet;

pub(crate) struct Target {
    pub series: Series,
    pub episode: Episode,
    pub profile: QualityProfile,
}

pub(crate) struct Candidate {
    pub id: i64,
    pub release: ReleaseCandidate,
}

impl Candidate {
    fn new(id: i64, title: String, size: Option<u64>) -> Self {
        Self {
            id,
            release: ReleaseCandidate {
                title,
                size,
                quality: None,
                season: None,
                episode: None,
            },
        }
    }
}

pub(crate) struct Results {
    pub rows: Vec<Candidate>,
    pub unavailable: Vec<u16>,
    pub failed: bool,
}

pub(crate) fn storage(error: StoreError) -> String {
    tracing::warn!(%error,"could not access the TV library");
    "Could not read or update the library.".to_owned()
}

pub(crate) async fn target(app: &AppState, id: i64) -> Result<Target, String> {
    let store = app.store();
    let episode = store
        .episode(id)
        .await
        .map_err(storage)?
        .ok_or("Episode not found.")?;
    let series = store
        .list_series()
        .await
        .map_err(storage)?
        .into_iter()
        .find(|s| s.id == episode.series_id)
        .ok_or("Series not found.")?;
    let profile = store
        .quality_profiles()
        .await
        .map_err(storage)?
        .into_iter()
        .find(|p| p.id == series.profile_id)
        .ok_or("Quality profile not found.")?;
    Ok(Target {
        episode,
        series,
        profile,
    })
}

pub(super) fn release_key(title: &str) -> Option<(String, u32, u32)> {
    let (prefix, season, episodes) = score::named_episodes(title)?;
    let [episode] = episodes.as_slice() else {
        return None;
    };
    let name = normalized(prefix);
    (!name.is_empty()).then_some((name, season, *episode))
}

impl Target {
    pub(super) fn key(&self) -> (String, u32, u32) {
        (
            normalized(&self.series.title),
            self.episode.season_number,
            self.episode.episode_number,
        )
    }

    pub fn evaluate(&self, candidate: &Candidate) -> Result<Quality, &'static str> {
        let release = &candidate.release;
        let e = &self.episode;
        let quality = match score::score(&self.profile, e.season_number, e.episode_number, release)
        {
            ScoreOutcome::Accept { quality, .. } => quality,
            ScoreOutcome::Reject { reason } => {
                return Err(match reason {
                    RejectReason::Sample => "Sample",
                    RejectReason::WrongEpisode => "Different episode",
                    RejectReason::UnknownQuality => "Unknown source or resolution",
                    RejectReason::NotAllowed => "Quality outside profile",
                });
            }
        };
        let Some(key) = release_key(&release.title) else {
            return Err("Expected one numbered episode");
        };
        if key != self.key() {
            return Err("Different series or episode");
        }
        Ok(quality)
    }

    pub fn winner(&self, rows: &[Candidate], skip: &HashSet<i64>) -> Option<i64> {
        let eligible: Vec<_> = rows
            .iter()
            .filter(|row| !skip.contains(&row.id) && self.evaluate(row).is_ok())
            .collect();
        let releases: Vec<_> = eligible.iter().map(|row| row.release.clone()).collect();
        score::pick(
            &self.profile,
            self.episode.season_number,
            self.episode.episode_number,
            &releases,
        )
        .map(|(index, _)| eligible[index].id)
    }
}

fn who() -> Who {
    Who {
        user_agent: Some("fusenet library".to_owned()),
        host: None,
    }
}

pub(crate) async fn search(app: &AppState, target: Option<&Target>) -> Results {
    let snap = app.snapshot();
    let mut request = Request::new(if target.is_some() {
        Function::TvSearch
    } else {
        Function::Search
    });
    request.categories.push(5000);
    if let Some(t) = target {
        request.query = Some(t.series.title.clone());
        request.season = Season::parse(&t.episode.season_number.to_string());
        request.episode = fusenet_newznab::Episode::parse(&t.episode.episode_number.to_string());
    }
    let who = who();
    let searched = app
        .indexers()
        .search_newest(
            Search {
                snap: &snap,
                request: &request,
                scope: Scope::All,
                who: &who,
            },
            100,
        )
        .await;
    let unavailable = searched
        .failed
        .into_iter()
        .filter(|(_, f)| f.why != Why::Off)
        .map(|(id, _)| id)
        .collect();
    let failed = searched.found.is_err();
    let rows = searched
        .found
        .into_iter()
        .flat_map(|found| found.posts)
        .map(|post: Post| {
            let best = post.best();
            Candidate::new(best.release, best.item.title.clone(), best.item.size)
        })
        .collect();
    Results {
        rows,
        unavailable,
        failed,
    }
}

pub(crate) fn active(state: GrabState) -> bool {
    matches!(
        state,
        GrabState::Pending | GrabState::Downloading | GrabState::Ready | GrabState::Blocked
    )
}

pub(crate) fn automation_skip(
    grabs: &[MediaGrab],
    id: i64,
    fallback: bool,
) -> Result<HashSet<i64>, &'static str> {
    let mut failed = HashSet::new();
    for grab in grabs.iter().filter(|g| g.episode_id == id) {
        if active(grab.state) {
            return Err("A download or import is already in progress.");
        }
        if grab.state == GrabState::Failed {
            failed.insert(grab.release_id);
        }
    }
    if !failed.is_empty() && !fallback {
        return Err("Alternative releases are disabled.");
    }
    if failed.len() >= 3 {
        return Err("Three releases failed. Review this episode manually.");
    }
    Ok(failed)
}

pub(crate) async fn grab(
    app: &AppState,
    id: i64,
    release_id: i64,
    automatic: bool,
) -> Result<(), String> {
    let store = app.store();
    let target = target(app, id).await?;
    let row = store
        .release_by_id(release_id)
        .await
        .map_err(storage)?
        .ok_or("Search again to refresh this release.")?;
    let quality = target.evaluate(&Candidate::new(row.id, row.title.clone(), row.size))?;
    if automatic {
        let (minutes, fallback) = store.automation().await.map_err(storage)?;
        if minutes == 0
            || !target
                .episode
                .is_wanted(false, app.indexers().clock().now().secs())
        {
            return Err("This episode is no longer wanted.".into());
        }
        if automation_skip(
            &store.read_grabs(Some(id)).await.map_err(storage)?,
            id,
            fallback,
        )?
        .contains(&release_id)
        {
            return Err("This release already failed.".into());
        }
    }
    let snap = app.snapshot();
    if !snap.settings.categories.iter().any(|cat| cat.name == "tv") {
        return Err("Add a tv category in Settings first.".into());
    }
    if !store
        .reserve_grab(id, row.id, quality, row.title.clone())
        .await
        .map_err(storage)?
    {
        return Err("This release or episode is already claimed.".into());
    }
    if let Err(error) = release::grab_media(app, &snap, &row, id, &who()).await {
        if matches!(&error, release::GrabError::Failed(release::Refused::Sources(sources))
            if sources.iter().any(|source|matches!(source.failure.status,404|410)))
        {
            store.failed_grab(id, release_id).await.map_err(storage)?;
        } else {
            store.cancel_grab(id, release_id).await.map_err(storage)?;
        }
        tracing::warn!(%error,"library grab failed");
        return Err(
            "The release could not be queued. Check the indexer and try another release.".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::MonitorKind;

    fn show() -> Target {
        Target {
            episode: Episode {
                id: 7,
                series_id: 1,
                season_id: 2,
                season_number: 1,
                episode_number: 2,
                title: String::new(),
                monitored: true,
                air_date_secs: Some(1),
            },
            series: Series {
                id: 1,
                tmdb_id: 123,
                title: "North Coast".into(),
                sort_title: String::new(),
                root_folder_id: 1,
                path_relative: String::new(),
                profile_id: 1,
                monitor: MonitorKind::All,
                added_secs: 0,
            },
            profile: QualityProfile::any(1),
        }
    }

    #[test]
    fn previews_rank_only_the_requested_show_and_skip_failed_releases() {
        let show = show();
        let rows = [
            "Other.S01E02.2160p.WEB",
            "North.Coast.S01E03.2160p.WEB",
            "North.Coast.Sample.S01E02.2160p.WEB",
            "North.Coast.2160p.WEB",
            "North.Coast.S01E02.720p.WEB",
            "North.Coast.S01E02.1080p.WEB",
            "North.Coast.S01E02",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, title)| Candidate::new(i as i64, title.into(), Some(20)))
        .collect::<Vec<_>>();
        assert_eq!(show.winner(&rows, &HashSet::new()), Some(5));
        assert_eq!(show.winner(&rows, &HashSet::from([5])), Some(4));
        assert_eq!(show.winner(&rows, &HashSet::from([4, 5])), None);
        assert_eq!(show.winner(&[], &HashSet::new()), None);
        for title in [
            "North.Coast.2024.S01E02.1080p.WEB",
            "North.Coast.S01E02E03.1080p.WEB",
        ] {
            assert!(
                show.evaluate(&Candidate::new(10, title.into(), None))
                    .is_err()
            );
        }
        for i in [0, 1, 2, 3, 6] {
            assert!(show.evaluate(&rows[i]).is_err());
        }
    }
}
