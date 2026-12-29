//! Browsing and verifying only read local copies. A restore also requires
//! the confirmation, a password check and an unchanged preview.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::{Chrome, Visit, Who, fmt};
use crate::backup::{
    VerifyError,
    restore::{self, CopyInfo, Preview, Report},
};
use crate::http::{auth::ct_eq, ctx::field, pages::render, reply, ui::system::Restarting};
use crate::stop::Stopped;
use crate::store::MetaKey;

const PAGE: usize = 30;

#[derive(Template)]
#[template(path = "settings_backups.html")]
struct Browser<'a> {
    chrome: &'a Chrome,
    copies: Vec<CopyInfo>,
    total: usize,
    previous: Option<usize>,
    next: Option<usize>,
    report: Option<Report>,
    interrupted: bool,
}

#[derive(Template)]
#[template(path = "settings_restore.html")]
struct Review<'a> {
    chrome: &'a Chrome,
    name: &'a str,
    preview: Preview,
    token: Result<String, &'static str>,
}

#[derive(Template)]
#[template(path = "settings_backup_error.html")]
struct Error<'a> {
    chrome: &'a Chrome,
    message: &'a str,
}

fn error(chrome: &Chrome, status: StatusCode, message: &str) -> Response<Body> {
    reply::html(status, render(&Error { chrome, message }))
}

pub(in crate::http::ui) async fn page(v: &Visit, chrome: &Chrome) -> Response<Body> {
    let data = v.app.startup().data_dir.clone();
    let Ok(Ok(copies)) = tokio::task::spawn_blocking(move || restore::list(&data)).await else {
        return error(
            chrome,
            StatusCode::SERVICE_UNAVAILABLE,
            "Backups unavailable",
        );
    };
    let total = copies.len();
    let page = v
        .params
        .get("page")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(total.saturating_sub(1) / PAGE);
    let last = v
        .app
        .store()
        .meta(MetaKey::LastRestore)
        .await
        .ok()
        .flatten();
    reply::html(
        StatusCode::OK,
        render(&Browser {
            chrome,
            copies: copies.into_iter().skip(page * PAGE).take(PAGE).collect(),
            total,
            previous: page.checked_sub(1),
            next: ((page + 1) * PAGE < total).then_some(page + 1),
            report: last.as_deref().and_then(Report::read),
            interrupted: last.as_deref() == Some(b"interrupted"),
        }),
    )
}

async fn authenticate(v: &Visit, who: &Who, password: &str) -> Result<(), StatusCode> {
    let stored = v.snap.password_hash.as_ref().ok_or(StatusCode::FORBIDDEN)?;
    let attempt = v
        .app
        .login_try(
            who.ip,
            "a backup restore ended before its password was checked",
        )
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    if !v
        .app
        .hasher()
        .verify(password.to_owned(), stored.expose().to_owned())
        .await
    {
        attempt.failed("a backup restore with a wrong current password failed");
        return Err(StatusCode::FORBIDDEN);
    }
    attempt.succeeded();
    Ok(())
}

pub(super) async fn run(
    v: &Visit,
    chrome: &Chrome,
    who: &Who,
    fields: &[(String, String)],
    restore: bool,
) -> Response<Body> {
    if restore {
        if field(fields, "confirm") != "yes" || field(fields, "preview").is_empty() {
            return error(chrome, StatusCode::BAD_REQUEST, "Confirmation required");
        }
        if let Err(status) = authenticate(v, who, field(fields, "password")).await {
            return error(
                chrome,
                status,
                if status == StatusCode::TOO_MANY_REQUESTS {
                    "Too many password attempts"
                } else {
                    "Incorrect current password"
                },
            );
        }
    }
    let Some(_guard) = v.app.try_manual_backup() else {
        return error(
            chrome,
            StatusCode::CONFLICT,
            "Backup check or copy in progress",
        );
    };
    let unavailable = || {
        error(
            chrome,
            StatusCode::SERVICE_UNAVAILABLE,
            "Backup check unavailable",
        )
    };
    let Ok(current) = v.app.store().restore_counts().await else {
        return unavailable();
    };
    let startup = v.app.startup();
    let data = startup.data_dir.clone();
    let config = startup.config_path.clone();
    let name = field(fields, "copy");
    let selected = name.to_owned();
    let mut preview = match tokio::task::spawn_blocking(move || {
        restore::preview(&data, &config, &selected, current)
    })
    .await
    {
        Ok(Ok(result)) => result,
        Ok(Err(VerifyError::Incomplete)) => {
            return error(
                chrome,
                StatusCode::NOT_FOUND,
                "Backup unavailable or incomplete",
            );
        }
        Ok(Err(reason)) => {
            return error(
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                &reason.to_string(),
            );
        }
        Err(_) => return unavailable(),
    };
    if !v.snap.password_set() {
        preview.approval = Err("No current password");
    } else if v.app.live().restart_pending()
        || v.app.writer().changed_on_disk().await
        || v.app.snapshot().credentials_digest() != v.snap.credentials_digest()
    {
        preview.approval = Err("Settings changed");
    }
    let token = preview.approval.map(|a| a.token(&chrome.csrf));
    if !restore {
        return reply::html(
            StatusCode::OK,
            render(&Review {
                chrome,
                name,
                preview,
                token,
            }),
        );
    }
    let unchanged =
        token.is_ok_and(|expected| ct_eq(expected.as_bytes(), field(fields, "preview").as_bytes()));
    if unchanged
        && let Ok(approval) = preview.approval
        && startup.stop.ask(Stopped::Restore(approval))
    {
        return reply::html(
            StatusCode::OK,
            render(&Restarting {
                chrome,
                next: v.at("/settings/downloads/backups"),
                restore: true,
            }),
        );
    }
    error(
        chrome,
        StatusCode::CONFLICT,
        "Restore cancelled · Backup or live state changed",
    )
}
