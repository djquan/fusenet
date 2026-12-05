//! `GET /api/v1/health`: what Prowlarr's health checks say. fusenet has the one that dashboards
//! show, the indexers that fail: a warning that names them, and an error when every enabled
//! indexer is held. An indexer that is switched off is not counted, as in Prowlarr.

use std::future::Future;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Response;
use serde::Serialize;

use super::ok;
use crate::http::ctx::Ctx;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Level {
    Warning,
    Error,
}

/// Prowlarr's `HealthResource`.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Check {
    id: u32,
    source: &'static str,
    #[serde(rename = "type")]
    level: Level,
    message: String,
    wiki_url: Option<&'static str>,
}

/// The check of the indexers that fail: `enabled` is each enabled indexer's name and whether it
/// is held, in the order of the file.
fn indexer_checks(enabled: &[(&str, bool)]) -> Vec<Check> {
    let failing: Vec<&str> = enabled
        .iter()
        .filter(|(_, held)| *held)
        .map(|(name, _)| *name)
        .collect();
    if failing.is_empty() {
        return Vec::new();
    }
    let (level, message) = if failing.len() == enabled.len() {
        (
            Level::Error,
            "All indexers are unavailable due to failures".to_owned(),
        )
    } else {
        (
            Level::Warning,
            format!(
                "Indexers unavailable due to failures: {}",
                failing.join(", ")
            ),
        )
    };
    vec![Check {
        id: 1,
        source: "IndexerStatusCheck",
        level,
        message,
        wiki_url: None,
    }]
}

/// The answer. The future holds none of the request, which could not be held across an await.
pub fn health(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let snap = Arc::clone(&ctx.snap);
    let app = ctx.app.clone();
    async move {
        let overview = app.indexers().overview(&snap).await;
        let enabled: Vec<(&str, bool)> = snap
            .settings
            .indexers
            .iter()
            .filter(|cfg| cfg.enabled)
            .map(|cfg| {
                let held = overview
                    .iter()
                    .any(|known| known.id == cfg.id.get() && known.hold.is_some());
                (cfg.name.as_str(), held)
            })
            .collect();
        ok(&indexer_checks(&enabled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexers_that_work_say_nothing() {
        assert_eq!(indexer_checks(&[]), []);
        assert_eq!(indexer_checks(&[("A", false), ("B", false)]), []);
    }

    #[test]
    fn some_failing_are_a_warning_that_names_them_in_the_order_of_the_file() {
        let checks = indexer_checks(&[("A", true), ("B", false), ("C", true)]);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].level, Level::Warning);
        assert_eq!(
            checks[0].message,
            "Indexers unavailable due to failures: A, C"
        );
        assert_eq!(checks[0].source, "IndexerStatusCheck");
    }

    #[test]
    fn all_failing_are_an_error_and_so_is_the_only_indexer() {
        for enabled in [vec![("A", true), ("B", true)], vec![("A", true)]] {
            let checks = indexer_checks(&enabled);
            assert_eq!(checks[0].level, Level::Error);
            assert_eq!(
                checks[0].message,
                "All indexers are unavailable due to failures"
            );
        }
    }
}
