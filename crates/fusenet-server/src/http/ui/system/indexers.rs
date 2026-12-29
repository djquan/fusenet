//! The local indexer comparison and its optional download-history tie-break.

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::Visit;
use crate::domain::Timestamp;
use crate::http::reply;
use crate::store::MetaKey;

pub(super) struct Report<'a> {
    pub enabled: bool,
    pub rows: Vec<Row<'a>>,
}

pub(super) struct Row<'a> {
    pub name: &'a str,
    pub searches: String,
    pub search_time: String,
    pub grabs: String,
    pub grab_time: String,
    pub unique: String,
    pub downloads: String,
}

fn ratio(ok: u32, total: u32) -> String {
    (ok * 100).checked_div(total).map_or_else(
        || "—".to_owned(),
        |percent| format!("{ok} of {total} ({percent}%)"),
    )
}

fn time(mean: Option<u64>) -> String {
    mean.map_or_else(|| "—".to_owned(), |ms| format!("{ms} ms"))
}

pub(super) async fn read(visit: &Visit, now: Timestamp) -> Option<Report<'_>> {
    let configured = &visit.snap.settings.indexers;
    if configured.is_empty() {
        return None;
    }
    let mut report = visit
        .app
        .store()
        .indexer_performance(now)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "could not read indexer performance");
        })
        .ok()?;
    let rows = configured
        .iter()
        .map(|cfg| {
            let data = report.indexers.remove(&cfg.id.get()).unwrap_or_default();
            Row {
                name: &cfg.name,
                searches: ratio(data.searches.ok, data.searches.total),
                search_time: time(data.searches.mean()),
                grabs: ratio(data.grabs.ok, data.grabs.total),
                grab_time: time(data.grabs.mean()),
                unique: if data.titles == 0 {
                    "—".to_owned()
                } else {
                    format!("{} of {}", data.unique, data.titles)
                },
                downloads: ratio(data.downloads.completed, data.downloads.total),
            }
        })
        .collect();
    Some(Report {
        enabled: report.enabled,
        rows,
    })
}

pub(super) async fn save(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    let mut values = fields
        .iter()
        .filter(|(key, _)| key == "enabled")
        .map(|(_, value)| value.as_str());
    let (Some(value @ ("1" | "0")), None) = (values.next(), values.next()) else {
        return reply::text(
            StatusCode::BAD_REQUEST,
            "invalid download history preference",
        );
    };
    match visit
        .app
        .store()
        .set_meta(MetaKey::ReleaseHistory, value.as_bytes())
        .await
    {
        Ok(()) => reply::redirect(&visit.at("/system/status?saved=1#indexer-performance")),
        Err(error) => {
            tracing::warn!(%error, "could not save the download history preference");
            reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not save the download history preference",
            )
        }
    }
}
