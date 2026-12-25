//! `fullstatus`: the queue header's fields that do not depend on a job, the settings, and what the
//! server measured, which the caller passes in.

use std::time::Duration;

use fusenet_config::Settings;
use serde::Serialize;

use super::access::reveals_secrets;
use super::format::{age, gib2, units};
use super::reply::SabAnswer;
use super::{Facts, VERSION};
use crate::http::key::KeyLevel;

/// Free and total bytes of a directory's disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskSpace {
    pub free: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningKind {
    Warning,
    Error,
}

impl WarningKind {
    fn text(self) -> &'static str {
        match self {
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
        }
    }
}

/// One entry of the System page's warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub kind: WarningKind,
    pub text: String,
    /// Seconds since the epoch.
    pub time: i64,
    /// What raised it.
    pub origin: String,
}

/// What `fullstatus` reports that no setting says, measured by the caller so that this module
/// stays pure.
#[derive(Debug, Clone, Default)]
pub struct StatusInput {
    /// Limit from a currently active bandwidth window.
    pub scheduled_rate: Option<fusenet::ByteRate>,
    pub uptime: Duration,
    pub pid: u32,
    /// The user's pause.
    pub paused: bool,
    /// How long a timed pause has left, which is `pause_int`.
    pub pause_left: Option<Duration>,
    /// The disk of the work directory.
    pub download_disk: DiskSpace,
    /// The disk of the complete directory.
    pub complete_disk: DiskSpace,
    pub warnings: Vec<Warning>,
    /// The names of the engine's work directories that no job has, which `fullstatus` lists as
    /// `folders`, as 4.5.4 lists the folders of its download directory that no job owns.
    pub folders: Vec<String>,
    /// Why a news server cannot be used, by its name, for the servers that cannot.
    pub server_errors: std::collections::BTreeMap<String, String>,
}

/// A warning as `fullstatus` and `warnings` list it.
#[derive(Serialize)]
pub(super) struct WarningEntry {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
    time: i64,
    origin: String,
}

impl WarningEntry {
    pub(super) fn of(warning: &Warning) -> Self {
        Self {
            kind: warning.kind.text(),
            text: warning.text.clone(),
            time: warning.time,
            origin: warning.origin.clone(),
        }
    }
}

/// The fields `skip_dashboard` leaves out. SABnzbd probes addresses and DNS for them; fusenet
/// does not, so the two that are text are empty and the rest are null.
#[derive(Serialize)]
struct Dashboard {
    active_socks5_proxy: Option<&'static str>,
    localipv4: &'static str,
    publicipv4: Option<&'static str>,
    ipv6: &'static str,
    dnslookup: Option<&'static str>,
}

#[derive(Serialize)]
struct ServerStatus {
    servername: String,
    serveractive: bool,
    serveractiveconn: u32,
    servertotalconn: u16,
    /// What each connection is fetching. Empty until the live snapshot exists.
    serverconnections: Vec<serde_json::Value>,
    serverssl: u8,
    serversslinfo: &'static str,
    serveripaddress: Option<&'static str>,
    servercanonname: Option<&'static str>,
    serverwarning: &'static str,
    servererror: String,
    serverpriority: u8,
    serveroptional: u8,
    serverbps: &'static str,
}

#[derive(Serialize)]
struct FullStatus {
    uptime: String,
    color_scheme: &'static str,
    confighelpuri: &'static str,
    pid: u32,
    active_lang: &'static str,
    rtl: bool,
    my_lcldata: String,
    my_home: String,
    webdir: &'static str,
    url_base: String,
    windows: bool,
    macos: bool,
    power_options: bool,
    pp_pause_event: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    apikey: Option<String>,
    new_release: Option<&'static str>,
    new_rel_url: Option<&'static str>,
    version: &'static str,
    paused: bool,
    pause_int: String,
    paused_all: bool,
    diskspace1: String,
    diskspace2: String,
    diskspace1_norm: String,
    diskspace2_norm: String,
    diskspacetotal1: String,
    diskspacetotal2: String,
    speedlimit: String,
    speedlimit_abs: String,
    have_warnings: String,
    finishaction: Option<&'static str>,
    quota: &'static str,
    have_quota: bool,
    left_quota: &'static str,
    cache_art: &'static str,
    cache_size: &'static str,
    logfile: &'static str,
    weblogfile: Option<&'static str>,
    loglevel: &'static str,
    folders: Vec<String>,
    configfn: String,
    warnings: Vec<WarningEntry>,
    delayed_assembler: u64,
    loadavg: &'static str,
    pystone: u64,
    downloaddir: String,
    downloaddirspeed: u64,
    completedir: String,
    completedirspeed: u64,
    internetbandwidth: u64,
    #[serde(flatten)]
    dashboard: Option<Dashboard>,
    servers: Vec<ServerStatus>,
}

#[derive(Serialize)]
struct StatusReply {
    status: FullStatus,
}

/// The percent of `bandwidth_max` that `rate_limit`, an absolute cap, is: at least 1 and at most
/// 100, or 100 where there is no cap or no `bandwidth_max` to take a share of.
pub(super) fn speed_percent(settings: &Settings) -> u8 {
    percent_of(settings, settings.rate_limit)
}
fn percent_of(settings: &Settings, rate: Option<fusenet::ByteRate>) -> u8 {
    let (Some(rate), Some(max)) = (rate, settings.downloads.bandwidth_max) else {
        return 100;
    };
    let limit = u128::from(rate.bytes_per_second());
    let max = u128::from(max.bytes_per_second());
    u8::try_from(((limit * 100 + max / 2) / max).clamp(1, 100)).unwrap_or(100)
}

/// `speedlimit` is a percent of `bandwidth_max` and `speedlimit_abs` bytes a second, both text.
/// Without a cap the percent is 100 and the absolute limit 0, as in SABnzbd.
pub(super) fn speed_limit(facts: &Facts<'_>) -> (String, String) {
    let rate = facts
        .settings
        .rate_limit
        .into_iter()
        .chain(facts.status.scheduled_rate)
        .min();
    let limit = rate.map_or(0, |rate| rate.bytes_per_second());
    (
        percent_of(facts.settings, rate).to_string(),
        limit.to_string(),
    )
}

/// `pause_int`: `M:SS` of the time a timed pause has left, or `0`.
pub(super) fn pause_int(left: Option<Duration>) -> String {
    match left {
        Some(left) if left.as_secs() > 0 => {
            format!("{}:{:02}", left.as_secs() / 60, left.as_secs() % 60)
        }
        _ => "0".to_owned(),
    }
}

/// The disk fields of a queue header and of `fullstatus`: free and total space of the work
/// folder's disk and the complete folder's, as GiB and as `to_units`.
pub(super) struct DiskFields {
    pub free_work: String,
    pub free_complete: String,
    pub free_work_norm: String,
    pub free_complete_norm: String,
    pub total_work: String,
    pub total_complete: String,
}

pub(super) fn disk_fields(live: &StatusInput) -> DiskFields {
    DiskFields {
        free_work: gib2(live.download_disk.free),
        free_complete: gib2(live.complete_disk.free),
        free_work_norm: units(live.download_disk.free),
        free_complete_norm: units(live.complete_disk.free),
        total_work: gib2(live.download_disk.total),
        total_complete: gib2(live.complete_disk.total),
    }
}

/// `mode=fullstatus`. `level` is the credential of the request: only the full key reads the API
/// key. `skip_dashboard` leaves out the five fields SABnzbd fills with address probes.
pub fn full_status(facts: &Facts<'_>, level: Option<KeyLevel>, skip_dashboard: bool) -> SabAnswer {
    let settings = facts.settings;
    let live = facts.status;
    let (speedlimit, speedlimit_abs) = speed_limit(facts);
    let disks = disk_fields(live);
    let data_dir = facts.data_dir.to_string_lossy().into_owned();
    let servers = settings
        .servers
        .iter()
        .map(|server| ServerStatus {
            servername: server.name.clone(),
            serveractive: server.enabled,
            serveractiveconn: 0,
            servertotalconn: server.connections,
            serverconnections: Vec::new(),
            serverssl: u8::from(server.tls),
            serversslinfo: "",
            serveripaddress: None,
            servercanonname: None,
            serverwarning: "",
            servererror: live
                .server_errors
                .get(&server.name)
                .cloned()
                .unwrap_or_default(),
            serverpriority: server.priority,
            serveroptional: 0,
            serverbps: "0",
        })
        .collect();
    let status = FullStatus {
        uptime: age(live.uptime.as_secs()),
        color_scheme: "Auto",
        confighelpuri: "",
        pid: live.pid,
        active_lang: "en",
        rtl: false,
        my_lcldata: data_dir.clone(),
        my_home: data_dir,
        webdir: "",
        url_base: settings.web.url_base.as_str().to_owned(),
        windows: cfg!(windows),
        macos: cfg!(target_os = "macos"),
        power_options: false,
        pp_pause_event: false,
        apikey: reveals_secrets(level).then(|| facts.api_key.to_owned()),
        new_release: None,
        new_rel_url: None,
        version: VERSION,
        paused: live.paused,
        pause_int: pause_int(live.pause_left),
        paused_all: false,
        diskspace1: disks.free_work,
        diskspace2: disks.free_complete,
        diskspace1_norm: disks.free_work_norm,
        diskspace2_norm: disks.free_complete_norm,
        diskspacetotal1: disks.total_work,
        diskspacetotal2: disks.total_complete,
        speedlimit,
        speedlimit_abs,
        have_warnings: live.warnings.len().to_string(),
        finishaction: None,
        quota: "0 B",
        have_quota: false,
        left_quota: "0 B",
        cache_art: "0",
        cache_size: "0 B",
        logfile: "",
        weblogfile: None,
        loglevel: "1",
        folders: live.folders.clone(),
        configfn: facts.config_file.to_string_lossy().into_owned(),
        warnings: live.warnings.iter().map(WarningEntry::of).collect(),
        delayed_assembler: 0,
        loadavg: "",
        pystone: 0,
        downloaddir: facts.work_dir.to_string_lossy().into_owned(),
        downloaddirspeed: 0,
        completedir: facts.complete_dir.to_string_lossy().into_owned(),
        completedirspeed: 0,
        internetbandwidth: 0,
        dashboard: (!skip_dashboard).then_some(Dashboard {
            active_socks5_proxy: None,
            localipv4: "",
            publicipv4: None,
            ipv6: "",
            dnslookup: None,
        }),
        servers,
    };
    SabAnswer::json(&StatusReply { status })
}
