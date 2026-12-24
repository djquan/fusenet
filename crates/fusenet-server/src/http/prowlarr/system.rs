//! `GET /api/v1/system/status`: what fusenet is and where it runs, in the fields of Prowlarr's
//! `SystemResource`. Homarr reads `version`, Notifiarr reads the whole of it into a typed struct,
//! so every field is there with its type.

use std::future::Future;
use std::path::Path;

use axum::body::Body;
use axum::http::Response;
use fusenet_config::AuthMode;
use serde::Serialize;
use tokio::sync::OnceCell;

use super::ok;
use crate::http::ctx::Ctx;
use crate::http::date::{UNSET, iso8601};
use crate::settings::Snapshot;

/// What Prowlarr tells of a mode it runs in. fusenet runs in the foreground.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Console,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Database {
    SqLite,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Authentication {
    None,
    Forms,
    External,
}

/// fusenet has no updater of its own: whoever installed it updates it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum UpdateMechanism {
    External,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemResource<'a> {
    app_name: &'static str,
    instance_name: &'static str,
    version: &'static str,
    build_time: &'static str,
    is_debug: bool,
    is_production: bool,
    is_admin: bool,
    is_user_interactive: bool,
    startup_path: &'static str,
    app_data: &'static str,
    os_name: &'a str,
    os_version: &'a str,
    is_net_core: bool,
    is_linux: bool,
    is_osx: bool,
    is_windows: bool,
    is_docker: bool,
    mode: Mode,
    branch: &'static str,
    database_type: Database,
    database_version: &'static str,
    authentication: Authentication,
    migration_version: i32,
    url_base: &'a str,
    runtime_version: &'static str,
    runtime_name: &'static str,
    start_time: String,
    package_version: &'static str,
    package_author: &'static str,
    package_update_mechanism: UpdateMechanism,
    package_update_mechanism_message: &'static str,
}

/// What the machine says of itself, which no request changes: read the first time one asks.
#[derive(Debug, Default, PartialEq, Eq)]
struct Host {
    os_name: String,
    os_version: String,
    docker: bool,
}

static HOST: OnceCell<Host> = OnceCell::const_new();

impl Host {
    fn read() -> Self {
        let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let (id, version) = parse_os_release(&release);
        Self {
            os_name: id.unwrap_or_else(|| std::env::consts::OS.to_owned()),
            os_version: version.unwrap_or_default(),
            docker: Path::new("/.dockerenv").exists(),
        }
    }
}

/// `ID` and `VERSION_ID` of an `os-release` file, whose values may be quoted.
fn parse_os_release(text: &str) -> (Option<String>, Option<String>) {
    let value = |name: &str| {
        text.lines()
            .filter_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(|value| value.trim().trim_matches(['"', '\'']).to_owned())
            .find(|value| !value.is_empty())
    };
    (value("ID"), value("VERSION_ID"))
}

fn authentication(snap: &Snapshot) -> Authentication {
    if snap.settings.web.auth == AuthMode::External {
        Authentication::External
    } else if snap.password_set() {
        Authentication::Forms
    } else {
        Authentication::None
    }
}

/// Whose status is asked for.
#[derive(Clone, Copy)]
pub struct App {
    pub name: &'static str,
    pub version: &'static str,
    /// Its path below fusenet's base.
    pub base: &'static str,
}

impl App {
    pub const PROWLARR: Self = Self {
        name: "fusenet",
        version: env!("CARGO_PKG_VERSION"),
        base: "",
    };
}

/// The answer. The future holds none of the request, which could not be held across an await.
pub fn status(ctx: &Ctx, app: App) -> impl Future<Output = Response<Body>> + Send + use<> {
    let authentication = authentication(&ctx.snap);
    let url_base = format!("{}{}", ctx.app.startup().url_base.as_str(), app.base);
    let started_at = ctx.app.startup().started_at;
    async move {
        let host = HOST
            .get_or_init(|| async {
                tokio::task::spawn_blocking(Host::read)
                    .await
                    .unwrap_or_default()
            })
            .await;
        ok(&SystemResource {
            app_name: app.name,
            instance_name: "fusenet",
            version: app.version,
            build_time: UNSET,
            is_debug: false,
            is_production: true,
            is_admin: false,
            is_user_interactive: false,
            startup_path: "",
            app_data: "",
            os_name: &host.os_name,
            os_version: &host.os_version,
            is_net_core: false,
            is_linux: cfg!(target_os = "linux"),
            is_osx: cfg!(target_os = "macos"),
            is_windows: cfg!(target_os = "windows"),
            is_docker: host.docker,
            mode: Mode::Console,
            branch: "main",
            database_type: Database::SqLite,
            database_version: rusqlite::version(),
            authentication,
            migration_version: 0,
            url_base: &url_base,
            runtime_version: "",
            runtime_name: "rust",
            start_time: iso8601(started_at.secs()),
            package_version: "",
            package_author: "",
            package_update_mechanism: UpdateMechanism::External,
            package_update_mechanism_message: "",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_and_the_version_of_an_os_release_file_are_read_quoted_or_not() {
        let ubuntu = "PRETTY_NAME=\"Ubuntu 26.04 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(
            parse_os_release(ubuntu),
            (Some("ubuntu".to_owned()), Some("26.04".to_owned()))
        );
        let alpine = "ID='alpine'\nVERSION_ID=3.20.1\n";
        assert_eq!(
            parse_os_release(alpine),
            (Some("alpine".to_owned()), Some("3.20.1".to_owned()))
        );
    }

    #[test]
    fn a_name_that_only_ends_in_id_is_not_the_id() {
        assert_eq!(
            parse_os_release("BUILD_ID=rolling\nVARIANT_ID=server\nID_LIKE=debian\n"),
            (None, None)
        );
    }

    #[test]
    fn a_file_with_nothing_in_it_has_neither() {
        assert_eq!(parse_os_release(""), (None, None));
        assert_eq!(parse_os_release("ID=\n# ID=x\n"), (None, None));
    }
}
