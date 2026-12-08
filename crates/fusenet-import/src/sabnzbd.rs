//! Reads a SABnzbd 4.x `sabnzbd.ini` into what fusenet can hold: servers, categories, the two
//! keys, the folders, the limits and the web login. What it cannot hold is listed with a reason.

use std::path::{Path, PathBuf};

use fusenet_config::{NoDupes, Priority, Secret, WebSecret};

use crate::configobj::{self, Section, Value};
use crate::model::{
    CategoryIntent, Found, Intent, Kind, Said, ServerIntent, Setting, is_usable_key, unusable_key,
};

/// The most servers and categories that are read. A real file has a dozen; the rest of a file
/// that has thousands are a way to make the import slow.
const MAX_SERVERS: usize = 64;
const MAX_CATEGORIES: usize = 512;

/// What `decode_password` of SABnzbd puts in front of a password it stored as hexadecimal.
const ENCODED: &str = "!!!encoded!!!";

/// Reads the file. `ini_dir` is the folder it was in, which a relative folder in it is relative to.
pub fn read(bytes: &[u8], ini_dir: &Path) -> Result<Vec<Found>, configobj::ParseError> {
    let root = configobj::parse(bytes)?;
    let mut found = Vec::new();
    let empty = Section::default();
    let misc = root.section("misc").unwrap_or(&empty);
    keys(misc, &mut found);
    login(misc, &mut found);
    settings(misc, ini_dir, &mut found);
    if let Some(servers) = root.section("servers") {
        let all: Vec<_> = servers.sections().collect();
        for (name, section) in all.iter().take(MAX_SERVERS) {
            found.push(server(name, section));
        }
        if all.len() > MAX_SERVERS {
            found.push(Found::skip(
                Kind::Server,
                format!("the servers after the first {MAX_SERVERS}"),
                "not read",
            ));
        }
    }
    if let Some(categories) = root.section("categories") {
        let all: Vec<_> = categories.sections().collect();
        for (name, section) in all.iter().take(MAX_CATEGORIES) {
            found.push(category(name, section));
        }
        if all.len() > MAX_CATEGORIES {
            found.push(Found::skip(
                Kind::Category,
                format!("the categories after the first {MAX_CATEGORIES}"),
                "not read",
            ));
        }
    }
    left_behind(&root, misc, &mut found);
    Ok(found)
}

fn text<'a>(section: &'a Section, key: &str) -> &'a str {
    section.text(key).map_or("", str::trim)
}

fn truthy(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "enabled"
    )
}

fn number(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

/// `api_key` and `nzb_key`, the two keys an app that talks to SABnzbd holds.
fn keys(misc: &Section, found: &mut Vec<Found>) {
    for (key, which) in [
        ("api_key", WebSecret::ApiKey),
        ("nzb_key", WebSecret::NzbKey),
    ] {
        let value = text(misc, key);
        if value.is_empty() {
            continue;
        }
        found.push(if is_usable_key(value) {
            Found::take(Kind::Key, key, Intent::Key(which, Secret::new(value)))
        } else {
            Found::skip(Kind::Key, key, unusable_key())
        });
    }
}

/// The login of the web UI. SABnzbd asks for one only when it has a user name and a password,
/// and fusenet's has a password.
fn login(misc: &Section, found: &mut Vec<Found>) {
    let user = text(misc, "username");
    let raw = misc.text("password").unwrap_or("");
    let name = "web login";
    if raw.is_empty() {
        if !user.is_empty() {
            found.push(Found::skip(
                Kind::Password,
                name,
                "SABnzbd has a user name and no password, so it asked for no login",
            ));
        }
        return;
    }
    if user.is_empty() {
        found.push(Found::skip(
            Kind::Password,
            name,
            Said::new(
                "SABnzbd has a password and no user name, so it asked for no login; set a password with `fusenet auth set-password`",
                "SABnzbd has a password and no user name, so it asked for no login. Set a password in Settings, Security.",
            ),
        ));
        return;
    }
    match decode_password(raw) {
        Some(password) => found.push(
            Found::take(
                Kind::Password,
                name,
                Intent::Password(Secret::new(password)),
            )
            .note(Said::new(
                format!("fusenet asks for the password only; the user name `{user}` is not used"),
                format!("Only the password is used; the user name {user} is not."),
            )),
        ),
        None => found.push(Found::skip(
            Kind::Password,
            name,
            "its password is damaged: the encoded value is not hexadecimal",
        )),
    }
}

/// What SABnzbd's `decode_password` makes of a stored password: one that starts with
/// `!!!encoded!!!` is pairs of hexadecimal digits, each a character, and any other is itself.
/// `None` for a pair that SABnzbd could not read either.
pub fn decode_password(stored: &str) -> Option<String> {
    let Some(hex) = stored.strip_prefix(ENCODED) else {
        return Some(stored.to_owned());
    };
    let chars: Vec<char> = hex.chars().collect();
    if !chars.len().is_multiple_of(2) {
        return None;
    }
    let mut out = String::new();
    for pair in chars.chunks(2) {
        out.push(char::from_u32(hex_pair(pair[0], pair[1])?)?);
    }
    Some(out)
}

/// Python's `int(a + b, 16)` for two characters: two digits, or one digit with a space beside it
/// (`encode_password` writes `%2x`, which pads a small number with a space), or a plus sign.
fn hex_pair(a: char, b: char) -> Option<u32> {
    let digit = |c: char| c.to_digit(16);
    match (a, b) {
        (a, b) if digit(a).is_some() && digit(b).is_some() => Some(digit(a)? * 16 + digit(b)?),
        (a, b) if a.is_whitespace() => digit(b),
        (a, b) if b.is_whitespace() => digit(a),
        ('+', b) => digit(b),
        _ => None,
    }
}

/// SABnzbd's `from_units`: `10G` is 10 GiB, with the units a power of 1024. Like SABnzbd, it
/// takes the first number in the text and the unit letter after it, and ignores the rest, so
/// `50MB` is 50 MiB. `None` for text with no number, or a number under 1 byte.
fn from_units(text: &str) -> Option<u64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let rest = &text[start..];
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let mut end = digits;
    if rest[end..].starts_with('.') {
        let fraction = rest[end + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len() - end - 1);
        end += 1 + fraction;
    }
    let value: f64 = rest[..end].trim_end_matches('.').parse().ok()?;
    let power = match rest[end..]
        .trim_start()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
    {
        Some('K') => 1,
        Some('M') => 2,
        Some('G') => 3,
        Some('T') => 4,
        Some('P') => 5,
        _ => 0,
    };
    let bytes = value * 1024f64.powi(power);
    (bytes.is_finite() && bytes >= 1.0 && bytes < 2f64.powi(63)).then_some(bytes as u64)
}

/// A setting taken from `from`, a key of SABnzbd's `[misc]`.
fn setting(from: &str, setting: Setting) -> Found {
    Found {
        from: Some(from.to_owned()),
        ..Found::take(Kind::Setting, setting.key(), Intent::Setting(setting))
    }
}

/// The folders, the limits and the other single settings.
fn settings(misc: &Section, ini_dir: &Path, found: &mut Vec<Found>) {
    let mut folder = |key: &str, make: fn(String) -> Setting| {
        let value = text(misc, key);
        if value.is_empty() {
            return;
        }
        let mut item = setting(key, make(resolve(ini_dir, value)));
        if Path::new(value).is_relative() {
            item = item.note("relative to the folder of sabnzbd.ini");
        }
        found.push(item);
    };
    folder("download_dir", Setting::WorkDir);
    folder("complete_dir", Setting::CompleteDir);
    folder("dirscan_dir", Setting::WatchDir);
    folder("script_dir", Setting::ScriptsDir);

    let mut limit = |key: &str, make: fn(u64) -> Setting| {
        let value = text(misc, key);
        if value.is_empty() {
            return;
        }
        match from_units(value) {
            Some(bytes) => found.push(setting(key, make(bytes))),
            None => found.push(Found::skip(
                Kind::Setting,
                key,
                Said::new(
                    format!("`{value}` is not a size"),
                    format!("{value} is not a size."),
                ),
            )),
        }
    };
    limit("bandwidth_max", Setting::BandwidthMax);
    limit("download_free", Setting::DownloadFree);

    let perc = number(text(misc, "bandwidth_perc")).unwrap_or(100);
    if let Some(max) = from_units(text(misc, "bandwidth_max"))
        && (1..100).contains(&perc)
    {
        let cap = (u128::from(max) * perc as u128 / 100) as u64;
        found.push(
            setting("bandwidth_perc", Setting::RateLimit(cap)).note(Said::new(
                format!("{perc} percent of bandwidth_max"),
                format!("{perc} percent of the line speed."),
            )),
        );
    }

    let permissions = text(misc, "permissions");
    if !permissions.is_empty() {
        let mode = if permissions.len() == 3 {
            format!("0{permissions}")
        } else {
            permissions.to_owned()
        };
        found.push(setting("permissions", Setting::Permissions(mode)));
    }

    match number(text(misc, "no_dupes")).unwrap_or(0) {
        0 => {}
        mode @ 1..=4 => {
            let policy = [
                NoDupes::Discard,
                NoDupes::Pause,
                NoDupes::Fail,
                NoDupes::Tag,
            ][(mode - 1) as usize];
            found.push(setting("no_dupes", Setting::NoDupes(policy)));
        }
        other => found.push(Found::skip(
            Kind::Setting,
            "no_dupes",
            format!("{other} is not a mode of SABnzbd"),
        )),
    }

    if let Some(item) = history(misc) {
        found.push(item);
    }
}

/// `history_retention_option` and its number, or the single value older versions kept.
fn history(misc: &Section) -> Option<Found> {
    let (option, count) = {
        let legacy = text(misc, "history_retention");
        if legacy.is_empty() {
            (
                text(misc, "history_retention_option").to_owned(),
                number(text(misc, "history_retention_number")).unwrap_or(0),
            )
        } else if let Some(days) = legacy.strip_suffix(['d', 'D']) {
            ("days-delete".to_owned(), number(days).unwrap_or(0))
        } else {
            match number(legacy).unwrap_or(0) {
                n if n > 0 => ("number-delete".to_owned(), n),
                n if n < 0 => ("all-delete".to_owned(), 0),
                _ => (String::new(), 0),
            }
        }
    };
    let name = "history_retention";
    let kept = |text: String| setting("history_retention_option", Setting::HistoryRetention(text));
    match option.as_str() {
        "" | "all" => None,
        "days-delete" if count >= 1 => Some(kept(format!("days:{count}"))),
        "number-delete" if count >= 1 => Some(kept(format!("number:{count}"))),
        "days-archive" | "number-archive" | "all-archive" => Some(Found::skip(
            Kind::Setting,
            name,
            Said::new(
                format!(
                    "SABnzbd's `{option}` keeps old jobs in an archive; fusenet would delete them"
                ),
                format!(
                    "SABnzbd keeps old jobs in an archive ({option}); fusenet would delete them."
                ),
            ),
        )),
        "all-delete" => Some(Found::skip(
            Kind::Setting,
            name,
            Said::new(
                "SABnzbd's `all-delete` removes every job from history as it finishes; fusenet cannot",
                "SABnzbd removes every job from history as it finishes; fusenet cannot.",
            ),
        )),
        other => Some(Found::skip(
            Kind::Setting,
            name,
            Said::new(
                format!("`{other}` with {count} is not a retention that fusenet has"),
                format!("{other} with {count} is not a retention that fusenet has."),
            ),
        )),
    }
}

fn resolve(ini_dir: &Path, value: &str) -> String {
    let path = Path::new(value);
    if path.is_absolute() {
        value.to_owned()
    } else {
        let joined: PathBuf = ini_dir.join(path);
        joined.to_string_lossy().into_owned()
    }
}

/// One `[[server]]` of SABnzbd.
fn server(section_name: &str, section: &Section) -> Found {
    let host = text(section, "host");
    let display = text(section, "displayname");
    let name = if display.is_empty() {
        section_name
    } else {
        display
    };
    if host.is_empty() {
        return Found::skip(Kind::Server, name, "it has no host");
    }
    let tls = truthy(text(section, "ssl"));
    let port = match text(section, "port") {
        "" => None,
        port => match port.parse::<u16>() {
            Ok(port) if port != 0 => Some(port),
            _ => {
                return Found::skip(
                    Kind::Server,
                    name,
                    Said::new(
                        format!("its port `{port}` is not a port"),
                        format!("Its port {port} is not a port."),
                    ),
                );
            }
        },
    };
    let connections = match text(section, "connections") {
        "" => 8,
        count => match count.parse::<u16>() {
            Ok(count) if count >= 1 => count,
            _ => {
                return Found::skip(
                    Kind::Server,
                    name,
                    Said::new(
                        format!("its connections `{count}` are not a number of 1 or more"),
                        format!("Its connections {count} are not a number of 1 or more."),
                    ),
                );
            }
        },
    };
    let priority = match number(text(section, "priority")).unwrap_or(0) {
        n @ 0..=255 => n as u8,
        n => {
            return Found::skip(
                Kind::Server,
                name,
                format!("its priority {n} is more than fusenet's 255"),
            );
        }
    };
    let username = match text(section, "username") {
        "" => None,
        user => Some(user.to_owned()),
    };
    let password = match section.text("password").unwrap_or("") {
        "" => None,
        stored => match decode_password(stored) {
            Some(password) => Some(Secret::new(password)),
            None => {
                return Found::skip(
                    Kind::Server,
                    name,
                    "its password is damaged: the encoded value is not hexadecimal",
                );
            }
        },
    };
    let address = format!(
        "{host}:{} {}",
        port.unwrap_or(if tls { 563 } else { 119 }),
        if tls { "TLS" } else { "no TLS" },
    );
    let mut notes = vec![Said::new(
        format!("{address} with {connections} connections"),
        format!("At {address}, with {connections} connections."),
    )];
    if tls && number(text(section, "ssl_verify")).is_some_and(|level| level < 2) {
        notes.push(Said::new(
            format!(
                "SABnzbd did not check the certificate fully (ssl_verify {}); fusenet always does",
                text(section, "ssl_verify")
            ),
            "SABnzbd did not check the certificate fully; fusenet always does.",
        ));
    }
    for (key, servers) in [("optional", "Optional"), ("required", "Required")] {
        if truthy(text(section, key)) {
            notes.push(Said::new(
                format!("`{key}` is not copied; fusenet has no such servers"),
                format!("{servers} servers are not copied; fusenet has none."),
            ));
        }
    }
    for (key, shown) in [
        ("retention", "retention"),
        ("quota", "quota"),
        ("expire_date", "expiry date"),
        ("timeout", "timeout"),
    ] {
        let value = text(section, key);
        let default = match key {
            "timeout" => "60",
            _ => "",
        };
        if !value.is_empty() && value != "0" && value != default {
            notes.push(Said::new(
                format!("`{key}` is not copied"),
                format!("Its {shown} is not copied."),
            ));
        }
    }
    Found::take(
        Kind::Server,
        name,
        Intent::Server(ServerIntent {
            name: name.to_owned(),
            host: host.to_owned(),
            port,
            tls,
            username,
            password,
            connections,
            priority,
            enabled: truthy(text(section, "enable")) || text(section, "enable").is_empty(),
        }),
    )
    .notes(notes)
}

/// One `[[category]]` of SABnzbd.
fn category(name: &str, section: &Section) -> Found {
    let mut notes: Vec<Said> = Vec::new();
    let dir = match section.text("dir").map(str::trim) {
        None => None,
        Some("") if name == "*" => None,
        Some("") => {
            notes.push(
                "SABnzbd put its jobs in the complete folder itself; fusenet gives the category a folder named like it"
                    .into(),
            );
            None
        }
        Some(dir) => Some(dir.to_owned()),
    };
    let pp = match text(section, "pp") {
        "" | "-1" => None,
        pp => match pp.parse::<u8>() {
            Ok(level @ 0..=3) => Some(level),
            _ => {
                notes.push(Said::new(
                    format!("pp `{pp}` is not a level of fusenet; it takes the default"),
                    format!(
                        "Its post-processing level {pp} is not one of fusenet's; it takes the default."
                    ),
                ));
                None
            }
        },
    };
    let priority = match text(section, "priority") {
        "" | "-100" => Priority::Default,
        "-1" => Priority::Low,
        "0" => Priority::Normal,
        "1" => Priority::High,
        "2" => Priority::Force,
        other => {
            notes.push(Said::new(
                format!("priority {other} has no fusenet equivalent; it stays `default`"),
                format!("Priority {other} has no fusenet equivalent; it stays Default."),
            ));
            Priority::Default
        }
    };
    let script = match text(section, "script") {
        "Default" | "" => None,
        "None" if name == "*" => None,
        script => Some(script.to_owned()),
    };
    let mut newznab = Vec::new();
    let mut words = Vec::new();
    let raw: Vec<&str> = match section.value("newzbin") {
        Some(Value::List(items)) => items.iter().map(String::as_str).collect(),
        Some(Value::Str(text)) => vec![text.as_str()],
        None => Vec::new(),
    };
    for token in raw.iter().flat_map(|part| part.split(',')) {
        let token = token.trim();
        match token.parse::<u32>() {
            Ok(id) if (1000..=999_999).contains(&id) => {
                if !newznab.contains(&id) {
                    newznab.push(id);
                }
            }
            _ if token.is_empty() => {}
            _ => words.push(token.to_owned()),
        }
    }
    if !words.is_empty() {
        notes.push(
            format!(
                "the indexer categories {} are names, not numbers; fusenet matches by number",
                words.join(", ")
            )
            .into(),
        );
    }
    Found::take(
        Kind::Category,
        name,
        Intent::Category(CategoryIntent {
            name: name.to_owned(),
            dir,
            pp,
            priority,
            script,
            newznab,
        }),
    )
    .notes(notes)
}

/// What SABnzbd keeps that fusenet has no place for, for the settings that are in use.
fn left_behind(root: &Section, misc: &Section, found: &mut Vec<Found>) {
    let mut groups: Vec<(Said, Vec<String>)> = GROUPS
        .iter()
        .map(|(cli, web, _)| {
            let said = match web {
                Some(web) => Said::new(*cli, *web),
                None => Said::from(*cli),
            };
            (said, Vec::new())
        })
        .collect();
    let mut other = Vec::new();
    for (key, value) in misc.values() {
        if MAPPED.contains(&key) || unset(value) {
            continue;
        }
        match GROUPS
            .iter()
            .position(|(_, _, keys)| keys.iter().any(|k| matches_key(k, key)))
        {
            Some(at) => groups[at].1.push(key.to_owned()),
            None => other.push(key.to_owned()),
        }
    }
    for (reason, keys) in groups {
        if !keys.is_empty() {
            found.push(Found::skip(Kind::Other, keys.join(", "), reason));
        }
    }
    if !other.is_empty() {
        found.push(Found::skip(
            Kind::Other,
            other.join(", "),
            "fusenet has no setting for them",
        ));
    }
    if let Some(rss) = root.section("rss") {
        for (name, feed) in rss.sections() {
            if truthy(text(feed, "enable")) {
                found.push(Found::skip(
                    Kind::Other,
                    format!("rss feed {name}"),
                    "fusenet does not read RSS feeds; Sonarr and Radarr do, through the indexers",
                ));
            }
        }
    }
    if let Some(sorters) = root.section("sorters") {
        let names: Vec<&str> = sorters.sections().map(|(name, _)| name).collect();
        if !names.is_empty() {
            found.push(Found::skip(
                Kind::Other,
                format!("sorters {}", names.join(", ")),
                "fusenet does not sort or rename finished jobs; Sonarr and Radarr do",
            ));
        }
    }
    for name in NOTIFIERS {
        if let Some(section) = root.section(name)
            && truthy(text(section, &format!("{name}_enable")))
        {
            found.push(Found::skip(
                Kind::Other,
                format!("notifications through {name}"),
                "fusenet has no notifications",
            ));
        }
    }
}

/// Whether a value is one that SABnzbd writes for a setting nobody has used: empty, 0, or no list.
fn unset(value: &Value) -> bool {
    match value {
        Value::Str(text) => matches!(text.trim(), "" | "0" | "None"),
        Value::List(items) => items.iter().all(|item| item.trim().is_empty()),
    }
}

/// `prefix*` matches by prefix, anything else by name.
fn matches_key(pattern: &str, key: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => key.starts_with(prefix),
        None => pattern == key,
    }
}

const NOTIFIERS: [&str; 8] = [
    "ncenter",
    "acenter",
    "ntfosd",
    "prowl",
    "pushover",
    "pushbullet",
    "apprise",
    "nscript",
];

/// The keys of `[misc]` that become something in fusenet.
const MAPPED: &[&str] = &[
    "api_key",
    "nzb_key",
    "username",
    "password",
    "download_dir",
    "complete_dir",
    "dirscan_dir",
    "script_dir",
    "bandwidth_max",
    "bandwidth_perc",
    "download_free",
    "permissions",
    "no_dupes",
    "history_retention",
    "history_retention_option",
    "history_retention_number",
];

/// Settings of SABnzbd that fusenet leaves out, grouped by why, for the ones that are in use: the
/// reason, the Import page's words when they differ, and the keys.
const GROUPS: &[(&str, Option<&str>, &[&str])] = &[
    (
        "SABnzbd's own web server and interface; fusenet's are in [web], and a name a reverse proxy gives it goes in `allowed_hosts`",
        Some("SABnzbd's own web server and interface; fusenet has its own."),
        &[
            "host",
            "port",
            "https_port",
            "enable_https",
            "https_*",
            "inet_exposure",
            "web_dir",
            "web_color",
            "language",
            "refresh_rate",
            "interface_settings",
            "html_login",
            "x_frame_options",
            "url_base",
            "host_whitelist",
            "local_ranges",
            "verify_xff_header",
            "api_logging",
            "api_warnings",
            "ipv6_hosting",
            "ipv6_staging",
            "ipv6_servers",
            "ssdp_broadcast_interval",
            "enable_broadcast",
            "tray_icon",
            "auto_browser",
            "queue_limit",
            "helpful_warnings",
            "notified_new_skin",
            "check_new_rel",
            "selftest_host",
        ],
    ),
    (
        "sorting and renaming of finished jobs; Sonarr and Radarr do it",
        None,
        &[
            "auto_sort",
            "enable_*_sorting",
            "*_sort_string",
            "*_sort_extra",
            "tv_categories",
            "movie_categories",
            "date_categories",
            "movie_rename_limit",
            "episode_rename_limit",
            "sorters_converted",
            "replace_spaces",
            "replace_underscores",
            "replace_dots",
            "sanitize_safe",
            "folder_rename",
        ],
    ),
    (
        "schedules, quotas and RSS; fusenet has none yet",
        None,
        &["schedlines", "quota_*", "rss_*", "ampm"],
    ),
    (
        "notifications and e-mail; fusenet has none yet",
        None,
        &[
            "email_*",
            "queue_complete",
            "queue_complete_pers",
            "end_queue_script",
            "pre_script",
        ],
    ),
    (
        "post-processing choices that fusenet makes itself",
        None,
        &[
            "sfv_check",
            "enable_recursive",
            "flat_unpack",
            "par_option",
            "pre_check",
            "direct_unpack*",
            "enable_par_cleanup",
            "process_unpacked_par2",
            "enable_unrar",
            "enable_7zip",
            "enable_filejoin",
            "enable_tsjoin",
            "overwrite_files",
            "ignore_unrar_dates",
            "enable_all_par",
            "cleanup_list",
            "unwanted_extensions",
            "action_on_unwanted_extensions",
            "unwanted_extensions_mode",
            "deobfuscate_final_filenames",
            "ignore_samples",
            "safe_postproc",
            "pause_on_post_processing",
            "pause_on_pwrar",
            "empty_postproc",
            "script_can_fail",
            "unrar_parameters",
            "ext_rename_ignore",
            "quick_check_ext_ignore",
            "max_foldername_length",
            "nomedia_marker",
        ],
    ),
    (
        "other duplicate checks; fusenet has one, `no_dupes`",
        Some("Other duplicate checks; fusenet has one, Duplicates."),
        &[
            "no_series_dupes",
            "no_smart_dupes",
            "dupes_propercheck",
            "backup_for_duplicates",
            "warn_dupl_jobs",
        ],
    ),
];

#[cfg(test)]
mod tests;
