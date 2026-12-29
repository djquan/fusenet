//! The saved profiles on movie and series detail pages.

mod preview;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::Visit;
use crate::http::{ctx::field, reply};
use crate::store::{LibraryKind, ProfileChange};

pub(super) async fn edit(
    visit: &Visit,
    library: LibraryKind,
    item: i64,
    fields: &[(String, String)],
) -> Response<Body> {
    let invalid = || reply::text(StatusCode::BAD_REQUEST, "Invalid release profile");
    let action = field(fields, "profile_action");
    let change = match action {
        "preview" | "preview_saved" => return preview::show(visit, library, item, fields).await,
        "save" => {
            let name = field(fields, "profile_name").trim();
            if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
                return invalid();
            }
            ProfileChange::Save(name.to_owned())
        }
        "apply" | "delete" => {
            let Ok(id) = field(fields, "profile_id").parse() else {
                return invalid();
            };
            if action == "apply" {
                ProfileChange::Apply(id)
            } else {
                ProfileChange::Delete(id)
            }
        }
        _ => return invalid(),
    };
    match visit
        .app
        .store()
        .change_profile(library, item, change)
        .await
    {
        Ok(true) => {
            let section = match library {
                LibraryKind::Series => "series",
                LibraryKind::Movies => "movies",
            };
            reply::redirect(&visit.at(&format!("/{section}/{item}")))
        }
        Ok(false) if action == "save" => reply::text(
            StatusCode::CONFLICT,
            "Profile name taken or profile limit reached",
        ),
        Ok(false) => reply::text(StatusCode::NOT_FOUND, "Release profile not found"),
        Err(error) => {
            tracing::warn!(%error, "could not change a release profile");
            reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not change the release profile",
            )
        }
    }
}
