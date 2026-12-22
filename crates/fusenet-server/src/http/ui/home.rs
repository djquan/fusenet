//! Home, the first page of the site: what downloads, what needs attention, what arrived, what comes
//! and how much is wanted (`docs/features/plan.md`).

use axum::body::Body;
use axum::http::Response;

use super::{Chrome, Visit};

/// Whether the page is there. While it is not, `/` is the queue and the navigation has no Home.
pub const BUILT: bool = false;

/// `/`.
pub async fn page(_visit: &Visit, chrome: &Chrome) -> Response<Body> {
    super::not_found(chrome)
}

/// `/more`: the places a phone's navigation has no room for.
pub async fn more(_visit: &Visit, chrome: &Chrome) -> Response<Body> {
    super::not_found(chrome)
}
