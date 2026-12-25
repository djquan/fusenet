//! `queue`: what is being fetched for the shows or the movies. A season pack is a row for each of its
//! episodes with one `downloadId`, by which Seerr knows it for a season.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{Answer, Arr, Refusal, series};
use crate::app::AppState;
use crate::domain::{JobRow, NzoId, PhaseKind, SeriesId, Timestamp};
use crate::http::api::{Call, live};
use crate::http::date::iso8601;
use crate::http::measure::user_pause;
use crate::http::reply;
use crate::http::sab::LiveProgress;
use crate::http::sab::queue::sizes;
use crate::http::sab::slot::{Listed, Status, classify};

/// The jobs of the live grabs, with what the engine does now.
struct Jobs {
    rows: HashMap<NzoId, JobRow>,
    live: LiveProgress,
    paused: bool,
    now: Timestamp,
}

impl Jobs {
    /// The jobs `ids`, those that finished and wait for their import among them.
    async fn of(app: &AppState, ids: &[NzoId]) -> Result<Self, Refusal> {
        let store = app.store();
        let mut rows: HashMap<NzoId, JobRow> = HashMap::new();
        if !ids.is_empty() {
            let stages = [
                PhaseKind::Grabbing,
                PhaseKind::Waiting,
                PhaseKind::Held,
                PhaseKind::Active,
            ];
            for row in store.jobs_in(&stages).await? {
                rows.insert(row.nzo_id.clone(), row);
            }
        }
        for id in ids {
            if !rows.contains_key(id)
                && let Some(row) = store.job(id).await?
            {
                rows.insert(id.clone(), row);
            }
        }
        let now = Timestamp::now();
        Ok(Self {
            rows,
            live: live(&Call::inside(app, &app.snapshot())),
            paused: user_pause(&store.pause_state().await?, now).0
                || app
                    .live()
                    .engine()
                    .policy()
                    .stops_queue(app.server_status()),
            now,
        })
    }

    /// The row of the job `id`, which fetches the release `title`. `None` once the job is gone.
    fn row(&self, id: &NzoId, title: &str) -> Option<Value> {
        let job = self.rows.get(id)?;
        let (status, state) = match classify(job, &self.live, self.paused) {
            Listed::Queue(Status::Downloading | Status::Fetching) => ("downloading", "downloading"),
            Listed::Queue(Status::Paused) => ("paused", "downloading"),
            Listed::Queue(_) => ("queued", "downloading"),
            Listed::History(Status::Completed) => ("completed", "importPending"),
            Listed::History(Status::Failed) => ("failed", "failedPending"),
            Listed::History(_) => ("downloading", "downloading"),
        };
        let (size, left) = sizes(job, &self.live);
        let mut row = json!({
            "title": title,
            "size": size,
            "sizeleft": left,
            "status": status,
            "trackedDownloadStatus": if status == "failed" { "warning" } else { "ok" },
            "trackedDownloadState": state,
            "statusMessages": [],
            "downloadId": id.as_str(),
            "protocol": "usenet",
            "downloadClient": "fusenet",
            "indexer": "fusenet",
            "added": iso8601(job.added.secs()),
        });
        if status == "downloading"
            && let Some(seconds) = left.checked_div(self.live.speed)
        {
            let ends = self.now.secs().saturating_add_unsigned(seconds);
            row["timeleft"] = json!(time_left(seconds));
            row["estimatedCompletionTime"] = json!(iso8601(ends));
        }
        Some(row)
    }
}

/// A `TimeSpan` as .NET writes it: `01:02:03`, or `1.02:03:04` from a day on.
fn time_left(seconds: u64) -> String {
    let (days, hours) = (seconds / 86_400, seconds / 3_600 % 24);
    let (minutes, seconds) = (seconds / 60 % 60, seconds % 60);
    let of_day = format!("{hours:02}:{minutes:02}:{seconds:02}");
    if days > 0 {
        format!("{days}.{of_day}")
    } else {
        of_day
    }
}

pub(super) async fn answer(app: &AppState, arr: Arr, with_episode: bool) -> Answer {
    let records = match arr {
        Arr::Sonarr => shows(app, with_episode).await?,
        Arr::Radarr => movies(app).await?,
    };
    Ok(reply::json(
        StatusCode::OK,
        // Every row on one page: Seerr asks for no other.
        &json!({
            "page": 1,
            "pageSize": records.len().max(10),
            "sortKey": "timeleft",
            "sortDirection": "ascending",
            "totalRecords": records.len(),
            "records": records,
        }),
    ))
}

async fn shows(app: &AppState, with_episode: bool) -> Result<Vec<Value>, Refusal> {
    let grabs = app.store().live_series_grabs().await?;
    let ids: Vec<NzoId> = grabs.iter().map(|grab| grab.nzo_id.clone()).collect();
    let jobs = Jobs::of(app, &ids).await?;
    let mut details = HashMap::new();
    let mut records = Vec::new();
    for grab in &grabs {
        let Some(row) = jobs.row(&grab.nzo_id, &grab.title) else {
            continue;
        };
        let of: SeriesId = grab.series;
        let show = match details.entry(of) {
            Entry::Occupied(read) => read.into_mut(),
            Entry::Vacant(unread) => unread.insert(app.series().detail(of).await?),
        };
        let views = show.as_ref();
        let views = views.iter().flat_map(|show| &show.episodes);
        for view in views.filter(|view| grab.episodes.contains(&view.id)) {
            let mut row = row.clone();
            row["id"] = json!(view.id.get());
            row["seriesId"] = json!(of.get());
            row["episodeId"] = json!(view.id.get());
            row["seasonNumber"] = json!(view.season);
            row["episodeHasFile"] = json!(view.file.is_some());
            if with_episode {
                row["episode"] = series::episode(of, view);
            }
            records.push(row);
        }
    }
    Ok(records)
}

async fn movies(app: &AppState) -> Result<Vec<Value>, Refusal> {
    let grabs = app.store().live_movie_grabs().await?;
    let ids: Vec<NzoId> = grabs.iter().map(|grab| grab.nzo_id.clone()).collect();
    let jobs = Jobs::of(app, &ids).await?;
    let rows = grabs.iter().filter_map(|grab| {
        let mut row = jobs.row(&grab.nzo_id, &grab.title)?;
        row["id"] = json!(grab.movie.get());
        row["movieId"] = json!(grab.movie.get());
        Some(row)
    });
    Ok(rows.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_is_a_time_span() {
        assert_eq!(time_left(0), "00:00:00");
        assert_eq!(time_left(3_723), "01:02:03");
        assert_eq!(time_left(93_784), "1.02:03:04");
    }
}
