//! Sonarr's side: the shows.

use std::collections::BTreeMap;
use std::path::Path;

use axum::http::{Method, StatusCode};
use fusenet_tv::Scheme;
use fusenet_tv::title::key;
use fusenet_tv::tvmaze::Show;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Answer, Arr, Endpoint, Refusal, check_folder, commanded, id_of, number, profile, read, removed,
    shared, unknown_command, unknown_profile,
};
use crate::app::AppState;
use crate::domain::{EpisodeId, SeasonsAsked, SeriesId, SeriesTarget};
use crate::http::body::Params;
use crate::http::date::{UNSET, iso8601};
use crate::http::reply;
use crate::series::{EpisodeView, Found, Request, SeriesError};
use crate::store::{SeasonCounts, SeriesSeasons};

/// A season as Seerr sends it. The rest of one is what it was given.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeasonSent {
    season_number: u16,
    #[serde(default)]
    monitored: bool,
}

/// What is read of the series that Seerr posts, or sends back whole after it changed it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeriesSent {
    id: Option<i64>,
    tvdb_id: Option<u32>,
    quality_profile_id: Option<i64>,
    root_folder_path: Option<String>,
    series_type: Option<String>,
    monitored: Option<bool>,
    monitor_new_items: Option<String>,
    #[serde(default)]
    seasons: Vec<SeasonSent>,
    add_options: Option<AddOptions>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddOptions {
    search_for_missing_episodes: Option<bool>,
}

impl SeriesSent {
    fn asked(&self) -> SeasonsAsked {
        let monitored = self.seasons.iter().filter(|season| season.monitored);
        let options = self.add_options.as_ref();
        SeasonsAsked {
            seasons: monitored.map(|season| season.season_number).collect(),
            new_seasons: self.monitor_new_items.as_deref() == Some("all"),
            search: options
                .is_some_and(|options| options.search_for_missing_episodes == Some(true)),
        }
    }

    /// `standard` is what Seerr sends of every show that TMDB has not marked as anime, a talk show
    /// among them, so it says nothing against TVmaze.
    fn numbering(&self) -> Option<Scheme> {
        match self.series_type.as_deref() {
            Some("anime") => Some(Scheme::Absolute),
            Some("daily") => Some(Scheme::Daily),
            _ => None,
        }
    }
}

pub(super) async fn answer(
    app: &AppState,
    method: &Method,
    endpoint: Endpoint,
    params: &Params,
    body: Value,
) -> Answer {
    match endpoint {
        Endpoint::Titles if method == Method::GET => list(app, params).await,
        Endpoint::Titles if method == Method::POST => add(app, read(body)?).await,
        Endpoint::Titles => update(app, None, read(body)?).await,
        Endpoint::Title(id) if method == Method::GET => {
            one(app, SeriesId::new(id), StatusCode::OK).await
        }
        Endpoint::Title(id) if method == Method::PUT => update(app, Some(id), read(body)?).await,
        Endpoint::Title(id) => remove(app, SeriesId::new(id), params).await,
        Endpoint::Lookup => lookup(app, params.get("term").unwrap_or_default()).await,
        Endpoint::Episodes => episodes(app, params).await,
        Endpoint::MonitorEpisodes => monitor(app, read(body)?).await,
        Endpoint::Command => command(app, &read(body)?).await,
        _ => shared(app, Arr::Sonarr, method, endpoint, params, body).await,
    }
}

/// The watched shows. One that TVmaze has no TheTVDB id of is left out: Seerr knows a show by that id
/// alone.
async fn list(app: &AppState, params: &Params) -> Answer {
    let only = number(params, "tvdbId")?;
    let shows = app.series().by_season().await?;
    let roots = app.store().title_roots(Arr::Sonarr.kind()).await?;
    let library = app.series().library();
    let shows = shows.iter().filter(|show| match only {
        Some(only) => show.series.tvdb == Some(only),
        None => show.series.tvdb.is_some(),
    });
    let shows: Value = shows
        .map(|show| {
            watched(
                show,
                roots
                    .get(&show.series.id.get())
                    .map_or(library.root(), |path| Path::new(&**path)),
                is_monitored,
            )
        })
        .collect();
    Ok(reply::json(StatusCode::OK, &shows))
}

async fn resource(app: &AppState, id: SeriesId) -> Result<Value, Refusal> {
    let show = app.series().seasons(id).await?;
    let show = show.ok_or_else(|| Refusal::Gone(format!("Series with ID {id} does not exist")))?;
    Ok(watched(
        &show,
        app.series()
            .library()
            .for_title(app.store(), id.get())
            .await?
            .root(),
        is_monitored,
    ))
}

async fn one(app: &AppState, id: SeriesId, status: StatusCode) -> Answer {
    Ok(reply::json(status, &resource(app, id).await?))
}

/// `tvdb:N` is one show. Anything else is a title, whose hits have no seasons: Seerr shows them to a
/// person who picks one, and looks that one up by its id.
async fn lookup(app: &AppState, term: &str) -> Answer {
    let found = if let Some(tvdb) = id_of(term, "tvdb") {
        json!([match app.series().by_tvdb(tvdb).await? {
            Found::Watched(id) => {
                let shows = app.series();
                let show = shows.seasons(id).await?.ok_or(SeriesError::NotFound)?;
                watched(
                    &show,
                    shows
                        .library()
                        .for_title(app.store(), id.get())
                        .await?
                        .root(),
                    is_asked,
                )
            }
            Found::Unwatched(show) => unwatched(&show),
        }])
    } else {
        let hits = app.series().lookup(term).await?;
        let hits = hits.iter().filter(|hit| hit.show.tvdb.is_some());
        hits.map(|hit| unwatched(&hit.show)).collect()
    };
    Ok(reply::json(StatusCode::OK, &found))
}

async fn add(app: &AppState, sent: SeriesSent) -> Answer {
    let tvdb = sent.tvdb_id.filter(|id| *id > 0);
    let tvdb = tvdb
        .ok_or_else(|| Refusal::Field("TvdbId", "A show is added by its TheTVDB id.".to_owned()))?;
    let root = check_folder(app, Arr::Sonarr, sent.root_folder_path.as_deref(), None).await?;
    let wish = profile::wish(sent.quality_profile_id)
        .ok_or_else(|| unknown_profile(sent.quality_profile_id))?;
    let request = Request {
        tvdb,
        wish,
        numbering: sent.numbering(),
        seasons: sent.asked(),
    };
    let (id, is_new) = app.series().request_in(request, root).await?;
    let status = if is_new {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    one(app, id, status).await
}

/// The series that a lookup gave Seerr, with the seasons that are asked for turned on. It was read a
/// moment ago, and another request or a person may have changed the show in between, so a season that is
/// off in it stops nothing, and what the show is wanted in stays.
async fn update(app: &AppState, path: Option<i64>, sent: SeriesSent) -> Answer {
    let id = SeriesId::new(path.or(sent.id).unwrap_or_default());
    let shows = app.series();
    let show = shows.seasons(id).await?;
    let show = show.ok_or_else(|| Refusal::Gone(format!("Series with ID {id} does not exist")))?;
    super::check_identity(
        path,
        sent.id,
        sent.tvdb_id,
        show.series.tvdb.unwrap_or_default(),
    )?;
    check_folder(
        app,
        Arr::Sonarr,
        sent.root_folder_path.as_deref(),
        Some(id.get()),
    )
    .await?;
    if sent.monitored == Some(false) {
        shows.set_monitored(SeriesTarget::Show(id), false).await?;
        return one(app, id, StatusCode::ACCEPTED).await;
    }
    let mut asked = sent.asked();
    // `monitorNewItems` is what the lookup said, and not what Seerr is set to.
    asked.new_seasons = false;
    let is_known = |season: u16| {
        let mut seasons = show.seasons.iter().filter(|have| is_asked(&show, have));
        seasons.any(|have| have.season == season)
    };
    asked.seasons.retain(|season| !is_known(*season));
    if !show.series.monitored || !asked.seasons.is_empty() {
        shows.ask_seasons(id, asked).await?;
    }
    one(app, id, StatusCode::ACCEPTED).await
}

async fn remove(app: &AppState, id: SeriesId, params: &Params) -> Answer {
    let show = resource(app, id).await?;
    app.series().remove(id).await?;
    app.hub().show_left().await;
    removed(show["title"].as_str().unwrap_or_default(), params);
    Ok(reply::json(StatusCode::OK, &json!({})))
}

async fn episodes(app: &AppState, params: &Params) -> Answer {
    let id = number(params, "seriesId")?.ok_or_else(|| {
        Refusal::Failed(StatusCode::BAD_REQUEST, "seriesId is missing.".to_owned())
    })?;
    let id = SeriesId::new(id.into());
    let show = app.series().detail(id).await?;
    let episodes: Value = show
        .iter()
        .flat_map(|show| &show.episodes)
        .map(|view| episode(id, view))
        .collect();
    Ok(reply::json(StatusCode::OK, &episodes))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitored {
    episode_ids: Vec<i64>,
    monitored: bool,
}

async fn monitor(app: &AppState, sent: Monitored) -> Answer {
    let ids = sent.episode_ids.into_iter().map(EpisodeId::new).collect();
    let shows = app.series();
    shows.set_episodes_monitored(ids, sent.monitored).await?;
    Ok(reply::json(StatusCode::ACCEPTED, &json!({})))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    name: String,
    series_id: Option<i64>,
}

async fn command(app: &AppState, sent: &Command) -> Answer {
    match (sent.name.to_ascii_lowercase().as_str(), sent.series_id) {
        // The queue is read as it is at each look.
        ("refreshmonitoreddownloads", _) => {}
        ("missingepisodesearch", Some(id)) => {
            let show = SeriesTarget::Show(SeriesId::new(id));
            app.series().ask_search(show).await?;
        }
        _ => return Err(unknown_command(&sent.name)),
    }
    Ok(commanded(&sent.name))
}

/// Whether the watcher looks for a season: Seerr calls one that is monitored and has no file
/// processing, and so is none of a show that nobody watches.
fn is_monitored(show: &SeriesSeasons, season: &SeasonCounts) -> bool {
    show.series.monitored && season.monitored
}

/// What a lookup calls monitored: the seasons that are wanted as a whole. Seerr turns those of a request
/// on in the answer and sends it back, so one of which a person picked single episodes is known from one
/// that is asked for now.
fn is_asked(show: &SeriesSeasons, season: &SeasonCounts) -> bool {
    is_monitored(show, season) && season.asked
}

fn percent(had: u32, of: u32) -> f64 {
    if of == 0 {
        0.0
    } else {
        f64::from(had) * 100.0 / f64::from(of)
    }
}

/// `is_on` says which seasons are given as monitored.
fn watched(
    show: &SeriesSeasons,
    library: &Path,
    is_on: fn(&SeriesSeasons, &SeasonCounts) -> bool,
) -> Value {
    let SeriesSeasons { series, seasons } = show;
    let sum = |of: fn(&SeasonCounts) -> u32| seasons.iter().map(of).sum::<u32>();
    let (had, expected) = (sum(|season| season.had), sum(|season| season.expected));
    let listed: Value = seasons
        .iter()
        .map(|season| {
            json!({
                "seasonNumber": season.season,
                "monitored": is_on(show, season),
                "statistics": {
                    "episodeFileCount": season.had,
                    "episodeCount": season.expected,
                    "totalEpisodeCount": season.episodes,
                    "sizeOnDisk": season.bytes,
                    "percentOfEpisodes": percent(season.had, season.expected),
                },
            })
        })
        .collect();
    let mut resource = json!({
        "id": series.id.get(),
        // Where Seerr links to: the page of the show, by `super::page`.
        "titleSlug": series.id.to_string(),
        "path": library.join(&series.folder).display().to_string(),
        "rootFolderPath": library.display().to_string(),
        "folder": series.folder,
        "monitored": series.monitored,
        "monitorNewItems": if series.monitor_new { "all" } else { "none" },
        "qualityProfileId": profile::of(&crate::series::wish(series)),
        "seasons": listed,
        "added": iso8601(series.added.secs()),
        "statistics": {
            "seasonCount": seasons.iter().filter(|season| season.season > 0).count(),
            "episodeFileCount": had,
            "episodeCount": expected,
            "totalEpisodeCount": sum(|season| season.episodes),
            "sizeOnDisk": seasons.iter().map(|season| season.bytes).sum::<u64>(),
            "releaseGroups": [],
            "percentOfEpisodes": percent(had, expected),
        },
    });
    let said = Said {
        title: &series.title,
        year: series.year,
        status: &series.status,
        network: series.network.as_deref(),
        tvdb: series.tvdb,
        tvmaze: series.tvmaze,
        imdb: series.imdb.as_deref(),
        numbering: series.numbering,
    };
    said.write(&mut resource);
    resource
}

/// A show that is not watched: it has no `id`, by which Seerr knows to add it.
fn unwatched(show: &Show) -> Value {
    let mut counts: BTreeMap<u16, u32> = BTreeMap::new();
    for episode in show.episodes.iter().filter(|e| e.number.is_some()) {
        *counts.entry(episode.season).or_default() += 1;
    }
    let statistics = |episodes: u32| {
        json!({
            "episodeFileCount": 0,
            "episodeCount": 0,
            "totalEpisodeCount": episodes,
            "sizeOnDisk": 0,
            "percentOfEpisodes": 0.0,
        })
    };
    let seasons: Value = counts
        .iter()
        .map(|(season, episodes)| {
            json!({
                "seasonNumber": season,
                "monitored": false,
                "statistics": statistics(*episodes),
            })
        })
        .collect();
    let mut resource = json!({
        "titleSlug": show.tvdb.unwrap_or_default().to_string(),
        "monitored": false,
        "monitorNewItems": "all",
        "qualityProfileId": 0,
        "seasons": seasons,
        "added": UNSET,
        "statistics": statistics(counts.values().sum()),
    });
    resource["statistics"]["seasonCount"] = json!(counts.keys().filter(|n| **n > 0).count());
    resource["statistics"]["releaseGroups"] = json!([]);
    let said = Said {
        title: &show.name,
        year: show.premiered.map(|day| day.year()),
        status: show.status.as_deref().unwrap_or_default(),
        network: show.network.as_deref(),
        tvdb: show.tvdb,
        tvmaze: show.id,
        imdb: show.imdb.as_deref(),
        numbering: show.numbering,
    };
    said.write(&mut resource);
    resource
}

/// What TVmaze says of a show, watched or not.
struct Said<'a> {
    title: &'a str,
    year: Option<u16>,
    status: &'a str,
    network: Option<&'a str>,
    tvdb: Option<u32>,
    tvmaze: u32,
    imdb: Option<&'a str>,
    numbering: Scheme,
}

impl Said<'_> {
    fn write(&self, resource: &mut Value) {
        let ended = self.status == "Ended";
        let fields = json!({
            "title": self.title,
            "sortTitle": self.title.to_lowercase(),
            "cleanTitle": key(self.title),
            "status": match self.status {
                "Ended" => "ended",
                "In Development" => "upcoming",
                _ => "continuing",
            },
            "ended": ended,
            "overview": "",
            "network": self.network.unwrap_or_default(),
            "airTime": "",
            "images": [],
            "remotePoster": "",
            "year": self.year.unwrap_or_default(),
            "languageProfileId": 1,
            "seasonFolder": true,
            "useSceneNumbering": false,
            "runtime": 0,
            "tvdbId": self.tvdb.unwrap_or_default(),
            "tvRageId": 0,
            "tvMazeId": self.tvmaze,
            "imdbId": self.imdb.unwrap_or_default(),
            "seriesType": match self.numbering {
                Scheme::Seasons => "standard",
                Scheme::Daily => "daily",
                Scheme::Absolute => "anime",
            },
            "certification": "",
            "genres": [],
            "tags": [],
            "ratings": { "votes": 0, "value": 0.0 },
        });
        if let (Value::Object(into), Value::Object(fields)) = (resource, fields) {
            into.extend(fields);
        }
    }
}

pub(super) fn episode(show: SeriesId, view: &EpisodeView) -> Value {
    let has_file = view.file.is_some();
    let mut resource = json!({
        "id": view.id.get(),
        "seriesId": show.get(),
        "episodeFileId": if has_file { view.id.get() } else { 0 },
        "seasonNumber": view.season,
        "episodeNumber": view.number,
        "title": view.title,
        "overview": "",
        "hasFile": has_file,
        "monitored": view.monitored,
        "unverifiedSceneNumbering": false,
    });
    if let Some(absolute) = view.absolute {
        resource["absoluteEpisodeNumber"] = json!(absolute);
    }
    if let Some(aired) = view.aired {
        let at = iso8601(aired.secs());
        let day = view.only_day.map(|day| day.to_string());
        resource["airDate"] = json!(day.unwrap_or_else(|| at[..10].to_owned()));
        resource["airDateUtc"] = json!(at);
    }
    resource
}
