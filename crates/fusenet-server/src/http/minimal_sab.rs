//! A stand-in for the SABnzbd API until `http/sab/` exists: it answers `mode=version` and
//! `mode=auth`, refuses a call without the key its level needs, and says "not implemented" to the
//! rest. Lane E2's `http/sab/` replaces it; the one call site is `handlers.rs`.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::key::{KeyLevel, KeySource, Presented};
use super::reply;
use crate::app::AppState;

/// The version 4.5.4 reports, which the arrs check against their minimum.
const VERSION: &str = r#"{"version":"4.5.4"}"#;
/// What SABnzbd answers a mode it does not have.
const NOT_IMPLEMENTED: &str = r#"{"status":false,"error":"not implemented"}"#;

/// What a mode needs of the caller's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Needs {
    /// Nothing: `version` and `auth` answer anyone.
    Nothing,
    /// SABnzbd's level 1: the NZB key will do (`addfile`, `addurl`, `addlocalfile`).
    Nzb,
    /// The full key.
    Full,
}

fn needs(mode: &str) -> Needs {
    match mode {
        "version" | "auth" => Needs::Nothing,
        "addfile" | "addurl" | "addlocalfile" => Needs::Nzb,
        _ => Needs::Full,
    }
}

fn json(status: StatusCode, body: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=UTF-8"),
    );
    response
}

/// SABnzbd's refusal, in its own words and content type, which clients match on.
pub fn refusal(presented: Presented) -> Response<Body> {
    let body = match presented {
        Presented::Nothing => "API Key Required",
        Presented::Wrong | Presented::Key(_) => "API Key Incorrect",
    };
    let mut response = reply::text(StatusCode::FORBIDDEN, body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html;charset=utf-8"),
    );
    response
}

/// Answers a request the router sent to row 1.
pub fn respond(
    app: &AppState,
    mode: &str,
    key: Option<&str>,
    presented: Presented,
) -> Response<Body> {
    let allowed = match needs(mode) {
        Needs::Nothing => true,
        Needs::Nzb => matches!(presented, Presented::Key(KeyLevel::Full | KeyLevel::Nzb)),
        Needs::Full => presented == Presented::Key(KeyLevel::Full),
    };
    if !allowed {
        return refusal(presented);
    }
    match mode {
        "version" => json(StatusCode::OK, VERSION),
        "auth" => {
            let answer = match key.filter(|key| !key.is_empty()) {
                None => r#"{"auth":"apikey"}"#,
                Some(key) => match app.snapshot().keys.level(key, KeySource::Param) {
                    Some(KeyLevel::Full) => r#"{"auth":"apikey"}"#,
                    Some(KeyLevel::Nzb) => r#"{"auth":"nzbkey"}"#,
                    Some(KeyLevel::Feed) | None => r#"{"auth":"badkey"}"#,
                },
            };
            json(StatusCode::OK, answer)
        }
        _ => json(StatusCode::OK, NOT_IMPLEMENTED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_needs_the_key_level_the_plan_gives_it() {
        assert_eq!(needs("version"), Needs::Nothing);
        assert_eq!(needs("auth"), Needs::Nothing);
        for mode in ["addfile", "addurl", "addlocalfile"] {
            assert_eq!(needs(mode), Needs::Nzb, "{mode}");
        }
        for mode in [
            "queue",
            "history",
            "get_config",
            "fullstatus",
            "shutdown",
            "bogus",
            "",
        ] {
            assert_eq!(needs(mode), Needs::Full, "{mode}");
        }
    }

    #[tokio::test]
    async fn the_refusal_names_the_missing_or_wrong_key_as_sabnzbd_does() {
        for (presented, expected) in [
            (Presented::Nothing, "API Key Required"),
            (Presented::Wrong, "API Key Incorrect"),
            (Presented::Key(KeyLevel::Nzb), "API Key Incorrect"),
        ] {
            let response = refusal(presented);
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/html;charset=utf-8"
            );
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(body, expected);
        }
    }
}
