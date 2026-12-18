use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use super::{Chrome, Visit, episodes, reply, show};
use crate::category_dir::{AbsoluteDir, OwnFolders};
use crate::domain::{Episode, MonitorKind, QualityProfile, RootFolder, Series};
use crate::media::tmdb::{self, Client, LibraryPlace};
use crate::store::StoreError;
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

const DAY: i64 = 86_400;
const WINDOW: i64 = 90 * DAY;
const NO_KEY: &str = "Set tmdb_api_key in [media] in secrets.toml and reload the configuration.";
const DATABASE: &str = "Could not read the library.";

fn client(visit: &Visit) -> Result<Client, String> {
    let key = visit.snap.tmdb_key.as_ref().ok_or(NO_KEY)?;
    Client::open(visit.app.live().redactor().clone(), key.expose()).map_err(|e| e.sentence())
}

fn day(t: i64) -> String {
    let (year, month, date) = fusenet_newznab::civil_from_days(t.div_euclid(DAY));
    format!("{year:04}-{month:02}-{date:02}")
}

struct Summary {
    series: Series,
    monitored: i64,
    total: i64,
    missing: usize,
    next: Option<i64>,
}

struct Match {
    id: u32,
    name: String,
    existing: Option<i64>,
}

struct Row {
    episode: Episode,
    series: String,
    code: String,
    date: String,
    action: &'static str,
    group: bool,
}

#[derive(Template)]
#[template(path = "library.html")]
struct Library<'a> {
    chrome: &'a Chrome,
    path: &'a str,
    series: Vec<Summary>,
    selected: Option<Series>,
    episodes: Vec<Row>,
    wanted: usize,
    query: String,
    roots: Vec<RootFolder>,
    profiles: Vec<QualityProfile>,
    hits: Vec<Match>,
    message: String,
    previous: i64,
    next: i64,
    range: String,
}

impl Library<'_> {
    fn next_date(&self, summary: &Summary) -> String {
        summary.next.map(day).unwrap_or_default()
    }
}

pub async fn page(visit: &Visit, chrome: &Chrome, path: &str) -> Response<Body> {
    match load(visit, chrome, path).await {
        Ok(view) => show(StatusCode::OK, &view),
        Err(_) => reply::text(StatusCode::INTERNAL_SERVER_ERROR, DATABASE),
    }
}

async fn load<'a>(
    visit: &Visit,
    chrome: &'a Chrome,
    path: &'a str,
) -> Result<Library<'a>, StoreError> {
    let now = visit.app.indexers().clock().now().secs();
    let store = visit.app.store();
    let series = store.list_series().await?;
    let wanted = store.list_wanted(now).await?;
    let mut view = Library {
        chrome,
        path,
        series: vec![],
        selected: None,
        episodes: vec![],
        wanted: wanted.len(),
        query: visit.params.get("q").unwrap_or_default().trim().to_owned(),
        roots: vec![],
        profiles: vec![],
        hits: vec![],
        message: String::new(),
        previous: 0,
        next: 0,
        range: String::new(),
    };
    if matches!(path, "/library/add" | "/library/roots") {
        view.roots = store.root_folders().await?;
        view.profiles = store.quality_profiles().await?;
        if visit.snap.tmdb_key.is_none() {
            view.message = NO_KEY.into();
        } else if path == "/library/add" && !view.query.is_empty() {
            let hits = match client(visit) {
                Ok(client) => client.search(&view.query).await.map_err(|e| e.sentence()),
                Err(e) => Err(e),
            };
            match hits {
                Err(e) => view.message = e,
                Ok(hits) => {
                    view.hits = hits
                        .into_iter()
                        .map(|hit| Match {
                            id: hit.tmdb_id,
                            name: match hit.year {
                                Some(y) => format!("{} ({y})", hit.name),
                                None => hit.name,
                            },
                            existing: series
                                .iter()
                                .find(|s| s.tmdb_id == hit.tmdb_id)
                                .map(|s| s.id),
                        })
                        .collect()
                }
            }
        }
        return Ok(view);
    }
    if path == "/library" {
        let coverage = store.series_coverage(now).await?;
        let mut missing = HashMap::new();
        for e in wanted {
            *missing.entry(e.series_id).or_insert(0) += 1;
        }
        for s in series {
            let (monitored, total, next) = coverage.get(&s.id).copied().unwrap_or_default();
            view.series.push(Summary {
                monitored,
                total,
                next,
                missing: missing.get(&s.id).copied().unwrap_or_default(),
                series: s,
            });
        }
        match visit.params.get("sort") {
            Some("missing") => view.series.sort_by_key(|s| std::cmp::Reverse(s.missing)),
            Some("next") => view.series.sort_by_key(|s| s.next.unwrap_or(i64::MAX)),
            _ => {}
        }
        return Ok(view);
    }
    let ids: HashSet<_> = wanted.iter().map(|e| e.id).collect();
    let actions = episodes::actions(visit).await?;
    let names: HashMap<_, _> = series.into_iter().map(|s| (s.id, s.title)).collect();
    let rows = match path {
        "/library/calendar" => {
            let offset = visit
                .params
                .get("window")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
                .clamp(-400, 400);
            let start = (now.div_euclid(DAY) - 14) * DAY + offset * WINDOW;
            view.previous = offset - 1;
            view.next = offset + 1;
            view.range = format!("{} to {} UTC", day(start), day(start + WINDOW - DAY));
            store.calendar(start, start + WINDOW).await?
        }
        "/library/series" => {
            let id = visit
                .params
                .get("id")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let Some(detail) = store.series_detail(id).await? else {
                view.message = "Series not found.".into();
                return Ok(view);
            };
            view.selected = Some(detail.series);
            detail.episodes
        }
        _ => wanted,
    };
    let mut last = None;
    for e in rows {
        let action = if let Some(&action) = actions.get(&e.id) {
            action
        } else if ids.contains(&e.id) {
            "Search"
        } else {
            "Activity"
        };
        let date = e.air_date_secs.map(day).unwrap_or_default();
        let group = path == "/library/calendar" && last.as_ref() != Some(&date);
        last = Some(date.clone());
        view.episodes.push(Row {
            series: names.get(&e.series_id).cloned().unwrap_or_default(),
            code: format!("S{:02}E{:02}", e.season_number, e.episode_number),
            date,
            group,
            action,
            episode: e,
        });
    }
    Ok(view)
}

pub async fn run(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    match change(visit, fields).await {
        Ok(to) => reply::redirect(&visit.at(&to)),
        Err(e) => reply::message(StatusCode::BAD_REQUEST, e),
    }
}

fn value<'a>(fields: &'a [(String, String)], key: &str) -> Result<&'a str, String> {
    let mut values = fields
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.trim());
    match (values.next(), values.next()) {
        (Some(s), None) if !s.is_empty() => Ok(s),
        _ => Err(format!("Expected one {key}.")),
    }
}

async fn change(visit: &Visit, fields: &[(String, String)]) -> Result<String, String> {
    let store = visit.app.store();
    let get = |key| value(fields, key);
    let id = |key| {
        get(key)?
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("Invalid {key}."))
    };
    let monitor = || MonitorKind::parse(get("monitor")?).ok_or("Invalid monitor.".to_string());
    let now = visit.app.indexers().clock().now().secs();
    match get("action")? {
        "root" => {
            let root = get("root")?;
            let folder = AbsoluteDir::new(root).ok_or("Use an absolute folder path.")?;
            let path = Path::new(root);
            let dir = tokio::fs::canonicalize(path)
                .await
                .map_err(|_| "Root folder not found.")?;
            if !path.is_absolute()
                || dir != path
                || !tokio::fs::metadata(path).await.is_ok_and(|m| m.is_dir())
            {
                return Err("Use an absolute folder path without symlinks.".into());
            }
            let own = OwnFolders {
                work: visit.snap.dirs.work.clone(),
                data: visit.app.startup().data_dir.clone(),
                complete: visit.snap.dirs.complete.clone(),
            };
            tokio::task::spawn_blocking(move || folder.probe(&own))
                .await
                .map_err(|_| "Could not check the folder.")?
                .map_err(|e| e.to_string())?;
            store
                .add_root_folder(path)
                .await
                .map_err(|_| "Invalid or duplicate root folder.")?;
            Ok("/library/add".into())
        }
        "add" => {
            let client = client(visit)?;
            let tmdb_id = u32::try_from(id("tmdb")?).map_err(|_| "Invalid TMDB id.")?;
            let root_folder_id = id("root")?;
            let monitor = monitor()?;
            if !store
                .root_folders()
                .await
                .map_err(|_| DATABASE)?
                .iter()
                .any(|r| r.id == root_folder_id)
            {
                return Err("Unknown root folder.".into());
            }
            let profile_id = if get("profile")? == "any" {
                store
                    .add_default_quality_profile()
                    .await
                    .map_err(|_| DATABASE)?
                    .id
            } else {
                let id = id("profile")?;
                if !store
                    .quality_profiles()
                    .await
                    .map_err(|_| DATABASE)?
                    .iter()
                    .any(|p| p.id == id)
                {
                    return Err("Unknown profile.".into());
                }
                id
            };
            let place = LibraryPlace {
                root_folder_id,
                profile_id,
                monitor,
                added_secs: now,
                now_secs: now,
            };
            let detail = tmdb::add_by_id(&client, store, tmdb_id, &place)
                .await
                .map_err(|e| e.sentence())?;
            Ok(format!("/library/series?id={}", detail.series.id))
        }
        "refresh" => {
            let client = client(visit)?;
            let series = store
                .series_detail(id("series")?)
                .await
                .map_err(|_| DATABASE)?
                .ok_or("Series not found.")?
                .series;
            let place = LibraryPlace {
                root_folder_id: series.root_folder_id,
                profile_id: series.profile_id,
                monitor: series.monitor,
                added_secs: series.added_secs,
                now_secs: now,
            };
            tmdb::add_by_id(&client, store, series.tmdb_id, &place)
                .await
                .map_err(|e| e.sentence())?;
            Ok(format!("/library/series?id={}", series.id))
        }
        "series" => {
            let series = id("series")?;
            store
                .set_series_monitor(series, monitor()?, now)
                .await
                .map_err(|_| "Could not update series.")?;
            Ok(format!("/library/series?id={series}"))
        }
        "episode" => {
            let episode = id("episode")?;
            let on = get("monitor")?
                .parse::<bool>()
                .map_err(|_| "Invalid monitor.")?;
            let to = match get("from")? {
                "/library/wanted" => "/library/wanted".into(),
                "/library/calendar" => format!(
                    "/library/calendar?window={}#episode-{episode}",
                    get("window")?
                        .parse::<i64>()
                        .map_err(|_| "Invalid window.")?
                ),
                "/library/series" => {
                    format!("/library/series?id={}#episode-{episode}", id("series")?)
                }
                _ => return Err("Invalid return page.".into()),
            };
            store
                .set_episode_monitor(episode, on)
                .await
                .map_err(|_| "Could not update episode.")?;
            Ok(to)
        }
        _ => Err("Unknown library action.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn date_bounds_and_ambiguous_inputs() {
        assert_eq!(day(-1), "1969-12-31");
        assert_eq!(day(0), "1970-01-01");
        let field = ("root".into(), " /tv ".into());
        assert_eq!(value(std::slice::from_ref(&field), "root").unwrap(), "/tv");
        assert!(value(&[field.clone(), field], "root").is_err());
        assert!(value(&[], "root").is_err());
    }
}
