//! Read the v3 catalogue and quality profiles through a configured app.
//! No remote path ever supplies a library root.

use super::{AppSync, Arr, ArrError, Snapshot};
use crate::domain::SeasonsAsked;
use crate::outbound::Method;
use fusenet_config::{App, AppKind};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::profile::Profile;
use fusenet_tv::upgrade::Wish;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug)]
pub(crate) struct Entry {
    pub id: u32,
    pub title: String,
    pub folder: String,
    pub profile: String,
    pub wish: Wish,
    pub monitored: bool,
    pub seasons: SeasonsAsked,
    pub expected_files: u64,
    pub availability: crate::domain::Availability,
}

pub(crate) fn profile(row: &Value) -> Wish {
    let name = row["name"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let exact = name.strip_suffix(" or lower").unwrap_or(&name);
    let resolution = Profile::ALL
        .into_iter()
        .find(|p| p.key() == exact || p.label().eq_ignore_ascii_case(exact))
        .map(ResolutionFilter::Profile)
        .unwrap_or_else(|| {
            ["2160p", "1080p", "720p", "576p", "480p"]
                .iter()
                .find(|n| name.contains(**n))
                .and_then(|n| n.parse().ok())
                .unwrap_or(ResolutionFilter::Any)
        });
    Wish {
        resolution,
        upgrade: row["upgradeAllowed"]
            .as_bool()
            .unwrap_or_else(|| name.ends_with(" or lower")),
    }
}

fn entry(row: &Value, movies: bool, profiles: &HashMap<i64, &Value>) -> Option<Entry> {
    let id = u32::try_from(row[if movies { "tmdbId" } else { "tvdbId" }].as_u64()?).ok()?;
    let title = row["title"].as_str()?.to_owned();
    let name = row["path"]
        .as_str()?
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    if id == 0 || name.starts_with('.') || fusenet::folder_name(name).as_deref() != Some(name) {
        return None;
    }
    let quality = row["qualityProfileId"]
        .as_i64()
        .and_then(|id| profiles.get(&id).copied())
        .unwrap_or(&Value::Null);
    let seasons: BTreeSet<_> = row["seasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["monitored"] == true)
        .filter_map(|s| u16::try_from(s["seasonNumber"].as_u64()?).ok())
        .collect();
    let monitored = row["monitored"].as_bool().unwrap_or_default();
    let expected_files = if movies {
        u64::from(row["hasFile"] == true || row["movieFile"]["id"].as_u64().is_some_and(|i| i > 0))
    } else {
        row["statistics"]["episodeFileCount"]
            .as_u64()
            .unwrap_or_default()
    };
    let availability = row["minimumAvailability"]
        .as_str()
        .and_then(crate::domain::Availability::parse)
        .unwrap_or_default();
    Some(Entry {
        id,
        title,
        folder: name.into(),
        profile: quality["name"].as_str().unwrap_or("Unknown").into(),
        wish: profile(quality),
        monitored,
        seasons: SeasonsAsked {
            seasons,
            new_seasons: row["monitorNewItems"] == "all",
            search: false,
        },
        expected_files,
        availability,
    })
}

impl AppSync {
    pub(crate) async fn catalogue(
        &self,
        snap: &Snapshot,
        app: &App,
    ) -> Result<(Vec<Entry>, usize), ArrError> {
        let movies = match app.kind {
            AppKind::Sonarr => false,
            AppKind::Radarr => true,
            AppKind::Lidarr => return Err(ArrError::NotThatApp("No video library".into())),
        };
        let key = snap
            .app_keys
            .get(&app.name)
            .ok_or_else(|| ArrError::Unreachable("Missing API key".into()))?;
        let client = Arr::new(self.inner.out.clone(), app.kind, &app.url, key.expose());
        let profiles = client
            .call(Method::GET, "qualityprofile", &[], None)
            .await?;
        let rows = client
            .call(
                Method::GET,
                if movies { "movie" } else { "series" },
                &[],
                None,
            )
            .await?;
        let invalid = || ArrError::NotThatApp("Invalid catalogue".into());
        let profiles = profiles
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .filter_map(|p| Some((p["id"].as_i64()?, p)))
            .collect();
        let rows = rows.as_array().ok_or_else(invalid)?;
        let mut entries: Vec<_> = rows
            .iter()
            .filter_map(|row| entry(row, movies, &profiles))
            .collect();
        entries.sort_by(|a, b| (&a.folder, a.id).cmp(&(&b.folder, b.id)));
        let skipped = rows.len() - entries.len();
        Ok((entries, skipped))
    }
}
