//! Preview a draft or a saved profile without writing settings or calling an indexer.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_tv::{formats::Refusal, upgrade::Wish};

use crate::add::name::display_release;
use crate::http::ui::{
    Visit,
    series::{model, wish_of},
};
use crate::http::{ctx::field, pages::render, reply};
use crate::store::{
    LibraryKind,
    impact::{Impact, Proposal},
};

#[derive(Template)]
#[template(path = "profile_preview.html")]
struct Preview {
    current: String,
    proposed: String,
    preferences: Vec<&'static str>,
    files: usize,
    sought: usize,
    would_seek: usize,
    rows: Vec<File>,
    names: Vec<Name>,
}

struct File {
    label: String,
    from: &'static str,
    to: &'static str,
    scores: Option<String>,
}

struct Name {
    title: String,
    scores: String,
}

impl Preview {
    fn of(impact: Impact, sample: &str) -> Self {
        let name_score = |wish: &Wish, name: &str| match wish.resolution.rules().score_name(name) {
            Ok(points) => points.to_string(),
            Err(Refusal::Missing(line)) => format!("Missing rule {line}"),
            Err(Refusal::Rejected(line)) => format!("Rejected by rule {line}"),
            Err(Refusal::Score(points)) => format!("{points} (below minimum)"),
            Err(Refusal::Size | Refusal::Delay) => "Unknown".to_owned(),
        };
        let scores = |title: &str| {
            format!(
                "{} → {}",
                name_score(&impact.current, title),
                name_score(&impact.proposed, title)
            )
        };
        let rows = impact
            .examples
            .into_iter()
            .map(|item| {
                let quality = item.quality;
                let label = match item.episode {
                    Some((s, e)) => format!("S{s:02}E{e:02} · {quality}"),
                    None => quality.to_string(),
                };
                let state = |sought| {
                    if !item.monitored {
                        "Unmonitored"
                    } else if sought {
                        "Search"
                    } else {
                        "Keep"
                    }
                };
                File {
                    label,
                    from: state(item.before),
                    to: state(item.after),
                    scores: item
                        .release
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .map(scores),
                }
            })
            .collect();
        let mut names = Vec::new();
        for value in std::iter::once(sample).chain(impact.releases.iter().map(String::as_str)) {
            let title = display_release(value);
            if !title.is_empty() && !names.iter().any(|name: &Name| name.title == title) {
                names.push(Name {
                    scores: scores(&title),
                    title,
                });
            }
        }
        let preferences = impact.proposed.resolution.rules().preferences();
        let mut labels: Vec<_> = preferences
            .fields()
            .filter_map(|(field, key)| field.choices.iter().find(|c| c.key == key).map(|c| c.label))
            .collect();
        if preferences.smaller {
            labels.push("Smaller releases");
        }
        Self {
            current: model::wish_label(impact.current),
            proposed: model::wish_label(impact.proposed),
            preferences: labels,
            files: impact.files,
            sought: impact.sought,
            would_seek: impact.would_seek,
            rows,
            names,
        }
    }
}

pub(super) async fn show(
    visit: &Visit,
    kind: LibraryKind,
    id: i64,
    fields: &[(String, String)],
) -> Response<Body> {
    let sample = field(fields, "sample").trim();
    let proposal = if field(fields, "profile_action") == "preview_saved" {
        field(fields, "profile_id")
            .parse()
            .ok()
            .map(Proposal::Saved)
    } else {
        model::resolution(field(fields, "resolution"))
            .and_then(|resolution| wish_of(resolution, fields))
            .map(Proposal::Draft)
    };
    let Some(proposal) = proposal.filter(|_| {
        sample.len() <= fusenet_tv::release::MAX_TITLE_BYTES && !sample.contains(char::is_control)
    }) else {
        return reply::text(StatusCode::BAD_REQUEST, "Invalid release profile or sample");
    };
    let now = match kind {
        LibraryKind::Series => visit.app.series().clock().now(),
        LibraryKind::Movies => visit.app.movies().clock().now(),
    };
    match visit
        .app
        .store()
        .profile_impact(kind, id, proposal, now.secs())
        .await
    {
        Ok(Some(impact)) => reply::html(StatusCode::OK, render(&Preview::of(impact, sample))),
        Ok(None) => reply::text(StatusCode::NOT_FOUND, "Title or release profile not found"),
        Err(error) => {
            tracing::warn!(%error, "could not preview a release profile");
            reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not preview the release profile",
            )
        }
    }
}
