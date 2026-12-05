//! Prowlarr's `ReleaseResource`: one release as `GET /api/v1/search` lists it and
//! `POST /api/v1/search` answers a grab. A field fusenet has nothing for is what Prowlarr writes
//! for a usenet release it has nothing for: null, or 0 where the field is not nullable.

use fusenet_newznab::{Ids, category_name, civil_from_days};
use serde_json::{Value, json};

use crate::indexers::aggregate::{Entry, normalized};
use crate::store::ReleaseRow;

/// What a release resource is made of.
pub struct Fields<'a> {
    /// The `release` row's id.
    pub id: i64,
    /// The indexer's guid.
    pub guid: &'a str,
    /// The title.
    pub title: &'a str,
    /// Bytes, if the indexer said.
    pub size: Option<u64>,
    /// When it was posted.
    pub posted: Option<i64>,
    /// How many files it has.
    pub files: Option<u32>,
    /// How often it was grabbed.
    pub grabs: Option<u32>,
    /// The indexer's number.
    pub indexer_id: u16,
    /// The indexer's name.
    pub indexer: &'a str,
    /// Its Newznab categories.
    pub categories: Vec<u32>,
    /// The ids the indexer matched.
    pub ids: Ids,
    /// The release's page, if it has one.
    pub info_url: Option<&'a str>,
    /// fusenet's link for it.
    pub download_url: String,
}

impl<'a> Fields<'a> {
    /// A release a search found.
    pub fn of_entry(entry: &'a Entry, indexer: &'a str, download_url: String) -> Self {
        let item = &entry.item;
        Self {
            id: entry.release,
            guid: &item.guid,
            title: &item.title,
            size: item.size,
            posted: item.posted,
            files: item.files,
            grabs: item.grabs,
            indexer_id: entry.indexer,
            indexer,
            categories: item.categories.clone(),
            ids: item.ids,
            info_url: item.comments.as_deref(),
            download_url,
        }
    }

    /// A release as the store keeps it, which has what a search listed of it but the files, the
    /// grabs and the ids.
    pub fn of_row(row: &'a ReleaseRow, indexer: &'a str, download_url: String) -> Self {
        Self {
            id: row.id,
            guid: &row.guid,
            title: &row.title,
            size: row.size,
            posted: row.posted,
            files: None,
            grabs: None,
            indexer_id: row.indexer_id,
            indexer,
            categories: row.category.into_iter().collect(),
            ids: Ids::default(),
            info_url: row.info_url.as_deref(),
            download_url,
        }
    }
}

/// The resource as JSON. `now` is the time its age is counted to.
pub fn release(fields: &Fields<'_>, now: i64) -> Value {
    let age = fields.posted.map_or(0, |posted| (now - posted).max(0));
    let id = |number: Option<u32>| number.unwrap_or(0);
    json!({
        "id": fields.id,
        "guid": fields.guid,
        "age": age / 86_400,
        "ageHours": age as f64 / 3600.0,
        "ageMinutes": age as f64 / 60.0,
        "size": fields.size.unwrap_or(0),
        "files": fields.files,
        "grabs": fields.grabs,
        "indexerId": fields.indexer_id,
        "indexer": fields.indexer,
        "subGroup": null,
        "releaseHash": null,
        "title": fields.title,
        "sortTitle": normalized(fields.title),
        "imdbId": id(fields.ids.imdb),
        "tmdbId": id(fields.ids.tmdb),
        "tvdbId": id(fields.ids.tvdb),
        "tvMazeId": id(fields.ids.tvmaze),
        "publishDate": iso8601(fields.posted.unwrap_or(i64::MIN)),
        "commentUrl": fields.info_url,
        "downloadUrl": fields.download_url,
        "infoUrl": fields.info_url,
        "posterUrl": null,
        "indexerFlags": [],
        "categories": fields.categories.iter().map(|id| json!({
            "id": id,
            "name": category_name(*id).unwrap_or("Unknown"),
            "subCategories": [],
        })).collect::<Vec<_>>(),
        "magnetUrl": null,
        "infoHash": null,
        "seeders": null,
        "leechers": null,
        "protocol": "usenet",
        "fileName": format!("{}.nzb", fields.title),
        "downloadClientId": null,
    })
}

/// `2023-11-14T22:13:20Z`, which .NET reads as a `DateTime`. A release with no date is the
/// first day of year 1, which is what .NET calls a date that was never set.
fn iso8601(secs: i64) -> String {
    if secs == i64::MIN {
        return "0001-01-01T00:00:00Z".to_owned();
    }
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
