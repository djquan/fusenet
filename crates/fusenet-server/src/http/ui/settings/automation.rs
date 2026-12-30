use crate::{
    automation::{DAYS, Plan, WINDOWS, Window, zone},
    domain::Timestamp,
    http::{
        ctx::field,
        pages::render,
        reply,
        ui::{Chrome, Visit},
    },
    store::MetaKey,
};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

#[derive(Template)]
#[template(path = "automation.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    plan: Plan,
    zone_error: Option<&'static str>,
    zones: Vec<String>,
    days: &'static [&'static str],
    providers: Vec<(String, String)>,
    saved: bool,
    warning: Option<&'static str>,
    status: String,
    last_backup: Option<String>,
}

fn read(v: &Visit, fields: &[(String, String)]) -> Option<Plan> {
    let value = |key: &str| field(fields, key).trim().to_owned();
    let mut plan = Plan {
        replacements: fields
            .iter()
            .find(|(name, _)| name == "replacements")
            .map(|(_, n)| n.parse())
            .transpose()
            .ok()?,
        time_zone: Some(
            fields
                .iter()
                .find(|(key, _)| key == "time_zone")
                .map_or_else(
                    || v.app.live().engine().zone().name.to_string(),
                    |(_, name)| name.trim().to_owned(),
                ),
        ),
        period: value("period"),
        quota: value("quota"),
        backup: value("backup"),
        keep: match field(fields, "keep").trim() {
            "" => None,
            text => Some(text.parse().ok()?),
        },
        ..Plan::default()
    };
    if !matches!(plan.period.as_str(), "day" | "week" | "month") {
        return None;
    }
    for i in 0..WINDOWS {
        if field(fields, &format!("remove{i}")) == "yes" {
            continue;
        }
        let win = Window {
            days: value(&format!("days{i}")),
            start: value(&format!("start{i}")),
            end: value(&format!("end{i}")),
            rate: value(&format!("rate{i}")),
        };
        if !win.rate.is_empty() || !win.start.is_empty() || !win.end.is_empty() {
            plan.windows.push(win);
        }
    }
    for (i, s) in v.snap.settings.servers.iter().enumerate() {
        let quota = value(&format!("provider{i}"));
        if !quota.is_empty() {
            if field(fields, &format!("name{i}")) != s.name {
                return None;
            }
            plan.providers.insert(s.name.clone(), quota);
        }
    }
    plan.policy(Timestamp::now(), &[], zone::Zone::default())?;
    Some(plan)
}

/// The operator may navigate away after pressing the button. Finish the copy
/// even if the request disappears while SQLite is writing the database.
pub(super) async fn backup(visit: &Visit) -> Response<Body> {
    let app = visit.app.clone();
    let result = tokio::spawn(async move {
        let Some(_guard) = app.try_manual_backup() else {
            return String::from("Backup already running");
        };
        let startup = app.startup();
        match crate::backup::create(
            app.store(),
            &startup.data_dir,
            &startup.config_path,
            Timestamp::now(),
        )
        .await
        {
            Ok(dir) => {
                // The generated basename contains only a version, timestamp and counter.
                let name = dir.file_name().unwrap_or_default().to_string_lossy();
                tracing::info!(%name, "a backup was made from Schedules");
                format!("Saved · backups/{name}")
            }
            Err(error) => {
                tracing::warn!(%error, "the backup from Schedules failed");
                String::from("Backup failed")
            }
        }
    })
    .await
    .unwrap_or_else(|_| String::from("Backup failed"));
    reply::message(StatusCode::OK, result)
}

pub(super) async fn run(
    v: &Visit,
    chrome: &Chrome,
    fields: &[(String, String)],
    save: bool,
) -> Response<Body> {
    let app = &v.app;
    let engine = app.live().engine();
    let mut daily = engine.automation.lock().await;
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "Schedule unavailable");
    let mut invalid_zone = false;
    let mut plan = if save {
        let Some(plan) = read(v, fields) else {
            return reply::text(StatusCode::BAD_REQUEST, "Invalid schedule");
        };
        let now = Timestamp::now();
        match plan.apply(app.store(), app.live(), now, true).await {
            Ok(changed) => {
                if changed {
                    app.dispatcher().wake();
                }
                daily.check(&plan, app, now, true).await;
                engine.schedule_changed.notify_one();
                app.library_check().changed.notify_one();
            }
            Err(crate::store::StoreError::Unrepresentable("time zone")) => invalid_zone = true,
            Err(_) => return busy(),
        }
        plan
    } else {
        let Ok(plan) = Plan::load(app.store()).await else {
            return busy();
        };
        plan
    };
    let Ok(last_backup) = app.store().meta(MetaKey::LastBackup).await else {
        return busy();
    };
    let warning = daily.warning();
    let (status, zone_error) = if invalid_zone {
        (StatusCode::BAD_REQUEST, Some("Unknown time zone"))
    } else if !engine.zone().available() {
        (
            StatusCode::OK,
            Some("Time zone unavailable · Schedules on hold"),
        )
    } else {
        (StatusCode::OK, None)
    };
    drop(daily);
    let providers = v
        .snap
        .settings
        .servers
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                plan.providers.get(&s.name).cloned().unwrap_or_default(),
            )
        })
        .collect();
    let visible = plan.windows.len().max(1);
    plan.windows
        .resize_with((visible + 1).min(WINDOWS), || Window {
            days: "daily".into(),
            ..Window::default()
        });
    reply::html(
        status,
        render(&Page {
            chrome,
            plan,
            days: &DAYS,
            providers,
            saved: save && !invalid_zone,
            warning,
            zone_error,
            zones: zone::choices().await,
            status: engine.policy().summary(),
            last_backup: last_backup.and_then(|bytes| String::from_utf8(bytes).ok()),
        }),
    )
}
