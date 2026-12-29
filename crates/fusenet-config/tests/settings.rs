//! `Settings::parse`: every section and key of the plan's "Config file additions", the files
//! `fusenet download` read before there was a `[web]`, and what each refusal says.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use fusenet_config::{
    AppKind, AuthMode, Cidr, ConfigError, DownloadMode, HistoryRetention, HostPattern, IndexerId,
    LimitsUnit, MASK, NoDupes, NoticeKind, Pp, Priority, RESERVED_URL_BASES, SecretSource, Series,
    Settings, SyncMode, Transport, WebTls,
};

fn parse(text: &str) -> Settings {
    Settings::parse(text).unwrap_or_else(|error| panic!("{error}\n{text}"))
}

fn refusal(text: &str) -> String {
    match Settings::parse(text) {
        Ok(_) => panic!("accepted:\n{text}"),
        Err(error) => error.to_string(),
    }
}

const SERVER: &str = "[[server]]\nhost = \"news.example\"\n";

/// The block of the plan's "Config file additions" that holds the whole example file.
fn plan_example() -> String {
    let plan = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/web-server/plan.md"
    ))
    .unwrap();
    let after = plan.split("### Config file additions").nth(1).unwrap();
    let block = after.split("```toml\n").nth(1).unwrap();
    block.split("\n```").next().unwrap().to_owned()
}

#[test]
fn the_example_in_the_plan_parses_into_the_values_it_shows() {
    let settings = parse(&plan_example());
    assert_eq!(
        settings.work_dir,
        Some(PathBuf::from("/downloads/incomplete"))
    );
    assert_eq!(settings.rate_limit.unwrap().bytes_per_second(), 50_000_000);

    let server = &settings.servers[0];
    assert_eq!(
        (
            server.name.as_str(),
            server.enabled,
            server.host.as_str(),
            server.port,
            server.tls
        ),
        ("primary", true, "news.example.com", 563, true)
    );
    assert_eq!(
        (server.connections, server.priority, server.pipeline_depth),
        (20, 0, 1)
    );
    assert!(matches!(&server.password, Some(SecretSource::Env(name)) if name == "NEWS_PASSWORD"));

    let web = &settings.web;
    assert_eq!(web.listen.unwrap().to_string(), "0.0.0.0:7272");
    assert!(web.url_base.is_root());
    assert!(web.public_url.is_none());
    assert_eq!(web.data_dir, Some(PathBuf::from("/config")));
    assert!(web.tls.is_none(), "empty files are not set");
    assert!(
        matches!(&web.api_key, Some(SecretSource::File(path)) if path.ends_with("fusenet_api_key"))
    );
    assert!(matches!(&web.nzb_key, Some(SecretSource::Inline(_))));
    assert!(matches!(&web.feed_key, Some(SecretSource::Inline(_))));
    assert!(web.prowlarr_api_key.is_none(), "an empty key is not set");
    assert!(matches!(&web.password_hash, Some(SecretSource::Inline(_))));
    assert_eq!(web.auth, AuthMode::Required);
    assert!(web.local_networks.is_empty() && web.auth_header.is_none());
    assert_eq!(
        web.trusted_proxies,
        ["192.168.1.5".parse::<Cidr>().unwrap()]
    );
    assert!(web.allowed_hosts.is_empty());

    let downloads = &settings.downloads;
    assert_eq!(
        downloads.complete_dir,
        Some(PathBuf::from("/downloads/complete"))
    );
    assert_eq!(downloads.download_free.unwrap().bytes(), 10_000_000_000);
    assert_eq!(
        downloads.bandwidth_max.unwrap().bytes_per_second(),
        100_000_000
    );
    assert_eq!(downloads.default_pp, Pp::UnpackDelete);
    assert!(downloads.permissions.is_none() && downloads.watch_dir.is_none());
    assert_eq!(downloads.no_dupes, NoDupes::Off);
    assert_eq!(downloads.history_retention, HistoryRetention::All);
    assert!(downloads.local_roots.is_empty() && downloads.addurl_allowed_hosts.is_empty());
    assert!(downloads.scripts_dir.is_none());

    let category = &settings.categories[0];
    assert_eq!(
        (
            category.name.as_str(),
            category.dir.clone(),
            category.pp,
            category.priority
        ),
        (
            "tv",
            PathBuf::from("tv"),
            Some(Pp::UnpackDelete),
            Priority::Default
        )
    );
    assert!(category.script.is_none());
    assert_eq!(category.newznab, [5000]);

    let indexer = &settings.indexers[0];
    assert_eq!(
        (indexer.id, indexer.name.as_str()),
        (IndexerId::new(3).unwrap(), "NZBgeek")
    );
    assert_eq!(indexer.url.as_str(), "https://api.nzbgeek.info");
    assert_eq!(indexer.api_path, "/api");
    assert!(matches!(&indexer.api_key, Some(SecretSource::Env(name)) if name == "NZBGEEK_KEY"));
    assert!(indexer.enabled && !indexer.allow_private);
    assert_eq!(
        (indexer.priority, indexer.query_limit, indexer.grab_limit),
        (25, Some(100), Some(10))
    );
    assert_eq!(indexer.limits_unit, LimitsUnit::Day);
    assert_eq!(indexer.timeout, Duration::from_secs(15));
    assert_eq!(indexer.additional_parameters, "");
    assert_eq!(indexer.download, DownloadMode::Proxy);

    let app = &settings.apps[0];
    assert_eq!(
        (app.name.as_str(), app.kind, app.sync),
        ("sonarr", AppKind::Sonarr, SyncMode::Full)
    );
    assert_eq!(app.url.as_str(), "http://sonarr:8989");
    assert_eq!(app.fusenet_url.as_str(), "http://fusenet:7272");
    assert_eq!(app.category, "tv");
}

/// Every file `fusenet download` read before `[web]` existed: the shapes the CLI's tests write
/// (`tests/support/mod.rs`), the example of the old parser's tests, and what the verify skill's
/// `scripts/launch.sh` writes.
#[test]
fn the_files_the_cli_read_before_there_was_a_web_server_parse_unchanged() {
    let files = [
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = false\nconnections = 4\nusername = \"u\"\npassword = \"p\"\n",
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = false\nconnections = 4\nusername = \"u\"\npassword = \"wrong\"\n",
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = false\nconnections = 4\nusername = \"u\"\npassword_env = \"FUSENET_TEST_PASSWORD\"\n",
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = false\nconnections = 4\n",
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = true\nconnections = 4\nusername = \"u\"\npassword = \"p\"\nca_file = \"/repo/fixtures/nntp/tls/ca.pem\"\npipeline_depth = 8\n",
        "work_dir = \"/w\"\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5119\ntls = false\nusername = \"u\"\npassword = \"p\"\nconnections = 4\n\n[[server]]\nhost = \"127.0.0.1\"\nport = 5120\ntls = false\nusername = \"u\"\npassword = \"p\"\nconnections = 4\npriority = 1\n",
        "work_dir = \"~/.local/state/fusenet/work\"\nrate_limit = \"50MB/s\"\n\n[[server]]\nhost = \"news.example.com\"\nport = 563\ntls = true\nusername = \"user\"\npassword_env = \"FUSENET_NEWS_PASSWORD\"\nconnections = 20\npriority = 0\n\n[[server]]\nhost = \"backup.example.net\"\nusername = \"user\"\npassword = \"literal\"\nconnections = 5\npriority = 1\npipeline_depth = 4\n",
        "[[server]]\nhost = \"a\"\ntls = false\n",
        "work_dir = \"/w\"\n",
        "",
    ];
    for text in files {
        let settings = parse(text);
        assert!(
            settings.categories.is_empty()
                && settings.indexers.is_empty()
                && settings.apps.is_empty()
        );
        assert!(settings.web.listen.is_none() && settings.web.api_key.is_none());
        assert!(settings.servers.iter().all(|server| server.enabled));
    }
    let two = parse(files[5]);
    assert_eq!(two.servers.len(), 2);
    assert_eq!(
        (two.servers[0].name.as_str(), two.servers[1].name.as_str()),
        ("127.0.0.1", "127.0.0.1"),
        "two servers on one host keep the host as their name"
    );
    assert_eq!(two.servers[1].priority, 1);
}

#[test]
fn a_file_with_nothing_in_it_is_the_defaults() {
    let settings = parse("");
    assert!(settings.servers.is_empty() && settings.work_dir.is_none());
    assert_eq!(settings.downloads.default_pp, Pp::UnpackDelete);
    assert_eq!(settings.web.auth, AuthMode::Required);
    let server = &parse(SERVER).servers[0];
    assert_eq!(
        (
            server.port,
            server.tls,
            server.connections,
            server.priority,
            server.pipeline_depth
        ),
        (563, true, 10, 0, 1)
    );
    assert_eq!(server.name, "news.example");
    let plain = &parse("[[server]]\nhost = \"a\"\ntls = false\n").servers[0];
    assert_eq!((plain.port, plain.tls), (119, false));
}

#[test]
fn an_empty_string_leaves_an_optional_key_unset() {
    let settings = parse(
        "[web]\nurl_base = \"\"\npublic_url = \"\"\nlisten = \"\"\ndata_dir = \"\"\ntls_cert_file = \"\"\ntls_key_file = \"\"\nauth_header = \"\"\napi_key = \"\"\n\n[downloads]\ncomplete_dir = \"\"\npermissions = \"\"\nwatch_dir = \"\"\nscripts_dir = \"\"\ndownload_free = \"\"\n",
    );
    assert!(settings.web.url_base.is_root() && settings.web.public_url.is_none());
    assert!(settings.web.listen.is_none() && settings.web.data_dir.is_none());
    assert!(settings.web.tls.is_none());
    assert!(settings.web.auth_header.is_none() && settings.web.api_key.is_none());
    assert!(settings.downloads.complete_dir.is_none() && settings.downloads.permissions.is_none());
    assert!(settings.downloads.watch_dir.is_none() && settings.downloads.scripts_dir.is_none());
    assert!(settings.downloads.download_free.is_none());
}

#[test]
fn keys_that_have_a_shape_are_typed_values() {
    let settings = parse(&format!(
        r#"
{SERVER}
[web]
listen = "[::1]:9000"
url_base = "/fusenet"
public_url = "https://dl.example.com/"
auth = "local_bypass"
local_networks = ["192.168.0.0/16", "fd00::/8"]
trusted_proxies = ["10.0.0.2", "172.18.0.0/16"]
allowed_hosts = ["Tower", "*.ts.net"]
tls_cert_file = "tls/fullchain.pem"
tls_key_file = "/run/secrets/privkey.pem"

[downloads]
download_free = "5 GiB"
bandwidth_max = "1.5MiB/s"
default_pp = 1
permissions = "0775"
no_dupes = "pause"
history_retention = "days:30"
local_roots = ["/media/a", "/media/b"]
addurl_allowed_hosts = ["nas.lan", "192.168.1.9"]
"#
    ));
    let web = &settings.web;
    assert_eq!(web.listen.unwrap().to_string(), "[::1]:9000");
    assert_eq!(web.url_base.as_str(), "/fusenet");
    assert_eq!(
        web.public_url.as_ref().unwrap().as_str(),
        "https://dl.example.com"
    );
    assert_eq!(web.auth, AuthMode::LocalBypass);
    let local = |text: &str| {
        web.local_networks
            .iter()
            .any(|net| net.contains(text.parse::<IpAddr>().unwrap()))
    };
    assert!(local("192.168.4.4") && local("fd12::1") && !local("10.0.0.1"));
    let proxy = |text: &str| {
        web.trusted_proxies
            .iter()
            .any(|net| net.contains(text.parse::<IpAddr>().unwrap()))
    };
    assert!(proxy("10.0.0.2") && proxy("172.18.9.9") && !proxy("10.0.0.3") && !proxy("172.19.0.1"));
    assert_eq!(
        web.tls,
        Some(WebTls {
            cert_file: PathBuf::from("tls/fullchain.pem"),
            key_file: PathBuf::from("/run/secrets/privkey.pem"),
        })
    );
    assert_eq!(
        web.allowed_hosts,
        [
            HostPattern::Exact("tower".into()),
            HostPattern::Suffix(".ts.net".into())
        ]
    );
    let downloads = &settings.downloads;
    assert_eq!(
        downloads.download_free.unwrap().bytes(),
        5 * 1024 * 1024 * 1024
    );
    assert_eq!(
        downloads.bandwidth_max.unwrap().bytes_per_second(),
        1_572_864
    );
    assert_eq!(downloads.default_pp, Pp::Repair);
    assert_eq!(downloads.permissions.unwrap().bits(), 0o775);
    assert_eq!(downloads.no_dupes, NoDupes::Pause);
    assert_eq!(downloads.history_retention, HistoryRetention::Days(30));
    assert_eq!(
        downloads.local_roots,
        [PathBuf::from("/media/a"), PathBuf::from("/media/b")]
    );
    assert_eq!(downloads.addurl_allowed_hosts.len(), 2);
}

#[test]
fn categories_default_their_folder_to_their_name_and_the_default_category_to_the_complete_folder() {
    let settings = parse(
        "[[category]]\nname = \"*\"\n\n[[category]]\nname = \"tv\"\n\n[[category]]\nname = \"movies\"\ndir = \"films/hd\"\npp = 2\npriority = \"high\"\nscript = \"post.sh\"\nnewznab = [2000, 2040]\n\n[[category]]\nname = \"music\"\ndir = \"/music\"\n",
    );
    let dirs: Vec<&PathBuf> = settings.categories.iter().map(|c| &c.dir).collect();
    assert_eq!(
        dirs,
        ["", "tv", "films/hd", "/music"]
            .map(PathBuf::from)
            .iter()
            .collect::<Vec<_>>()
    );
    let movies = &settings.categories[2];
    assert_eq!(
        (movies.pp, movies.priority),
        (Some(Pp::Unpack), Priority::High)
    );
    assert_eq!(
        (movies.script.as_deref(), movies.newznab.as_slice()),
        (Some("post.sh"), &[2000, 2040][..])
    );
    assert_eq!(settings.categories[1].pp, None, "an omitted pp inherits");
}

#[test]
fn a_server_can_be_disabled_named_and_given_its_password_in_a_file() {
    let settings = parse(
        "[[server]]\nname = \"main\"\nenabled = false\nhost = \"a\"\nusername = \"u\"\npassword_file = \"/run/secrets/news\"\n",
    );
    let server = &settings.servers[0];
    assert_eq!((server.name.as_str(), server.enabled), ("main", false));
    assert!(
        matches!(&server.password, Some(SecretSource::File(path)) if path == &PathBuf::from("/run/secrets/news"))
    );
}

#[test]
fn the_reserved_bases_are_every_first_segment_the_router_serves() {
    for reserved in RESERVED_URL_BASES {
        let message = refusal(&format!("[web]\nurl_base = \"/{reserved}\"\n"));
        assert!(
            message.contains("url_base") && message.contains(&format!("/{reserved}")),
            "{message}"
        );
    }
    let message = refusal("[web]\nurl_base = \"/42\"\n");
    assert!(message.contains("/42"), "{message}");
}

/// A table of one-fault files and what each message must say. The message names the key.
#[test]
fn each_refusal_names_the_table_and_the_key() {
    let server_with = |extra: &str| format!("{SERVER}{extra}");
    let cases: Vec<(&str, String, &[&str])> = vec![
        (
            "unknown top-level key",
            "wrk_dir = \"x\"\n".into(),
            &["line 1", "wrk_dir"],
        ),
        (
            "unknown web key",
            "[web]\nlistn = \"x\"\n".into(),
            &["line 2", "listn"],
        ),
        (
            "unknown downloads key",
            "[downloads]\ncomplete = \"x\"\n".into(),
            &["complete"],
        ),
        (
            "unknown category key",
            "[[category]]\nname = \"a\"\ndr = \"x\"\n".into(),
            &["dr"],
        ),
        (
            "a server with no host",
            "[[server]]\nport = 1\n".into(),
            &["missing field `host`"],
        ),
        (
            "rate with no number",
            "rate_limit = \"fast\"\n".into(),
            &["in rate_limit:", "`fast` is not a rate like 50MB/s"],
        ),
        (
            "rate in bits",
            "rate_limit = \"100Mbps\"\n".into(),
            &["in rate_limit: `100Mbps` is megabits; rates are in bytes, so write 12.5MB/s"],
        ),
        (
            "password and env",
            server_with("username = \"u\"\npassword = \"p\"\npassword_env = \"X\"\n"),
            &[
                "in [[server]] number 1:",
                "`password` and `password_env` are both set; choose one",
            ],
        ),
        (
            "password and file",
            server_with("username = \"u\"\npassword = \"p\"\npassword_file = \"/x\"\n"),
            &["`password` and `password_file` are both set"],
        ),
        (
            "env and file",
            server_with("username = \"u\"\npassword_env = \"X\"\npassword_file = \"/x\"\n"),
            &["`password_env` and `password_file` are both set"],
        ),
        (
            "a user with no password",
            server_with("username = \"u\"\n"),
            &["`username` is set but there is no `password`, `password_env` or `password_file`"],
        ),
        (
            "a password with no user",
            server_with("password = \"p\"\n"),
            &["a password is set but there is no `username`"],
        ),
        (
            "a password file with no user",
            server_with("password_file = \"/x\"\n"),
            &["a password is set but there is no `username`"],
        ),
        (
            "an empty env name",
            server_with("username = \"u\"\npassword_env = \"\"\n"),
            &["`password_env` is empty"],
        ),
        (
            "ca_file without tls",
            server_with("tls = false\nca_file = \"x.pem\"\n"),
            &["`ca_file` is set but `tls` is false"],
        ),
        (
            "an empty host",
            "[[server]]\nhost = \" \"\n".into(),
            &["in [[server]] number 1:", "`host` is empty"],
        ),
        (
            "no connections",
            server_with("connections = 0\n"),
            &["`connections` is 0; it must be at least 1"],
        ),
        (
            "pipeline depth 0",
            server_with("pipeline_depth = 0\n"),
            &["`pipeline_depth` is 0; it must be 1 to 64"],
        ),
        (
            "pipeline depth 65",
            server_with("pipeline_depth = 65\n"),
            &["`pipeline_depth` is 65; it must be 1 to 64"],
        ),
        (
            "a newline in the password",
            server_with("username = \"u\"\npassword = \"p\\n\"\n"),
            &["control character"],
        ),
        (
            "a newline in the user",
            server_with("username = \"u\\n\"\npassword = \"p\"\n"),
            &["control character"],
        ),
        (
            "the second server is wrong",
            format!("{SERVER}{SERVER}connections = 0\n"),
            &["in [[server]] number 2:"],
        ),
        (
            "two servers with one name",
            "[[server]]\nname = \"a\"\nhost = \"x\"\n[[server]]\nname = \"A\"\nhost = \"y\"\n"
                .into(),
            &[
                "in [[server]] number 2:",
                "`name` A is also used by [[server]] number 1",
            ],
        ),
        (
            "a listen with no port",
            "[web]\nlisten = \"0.0.0.0\"\n".into(),
            &[
                "in [web], listen:",
                "`0.0.0.0` is not an address with a port",
            ],
        ),
        (
            "a listen on port 0",
            "[web]\nlisten = \"0.0.0.0:0\"\n".into(),
            &["in [web], listen:", "`0.0.0.0:0` has port 0"],
        ),
        (
            "a base with no slash",
            "[web]\nurl_base = \"fusenet\"\n".into(),
            &["in [web], url_base:", "must start with `/`"],
        ),
        (
            "a base with a trailing slash",
            "[web]\nurl_base = \"/fusenet/\"\n".into(),
            &["must not end with `/`"],
        ),
        (
            "a base that is a number",
            "[web]\nurl_base = \"/7\"\n".into(),
            &["cannot start with /7"],
        ),
        (
            "a public url with a password",
            "[web]\npublic_url = \"https://u:p@x\"\n".into(),
            &["in [web], public_url:", "user name or password"],
        ),
        (
            "a public url that is not http",
            "[web]\npublic_url = \"ftp://x\"\n".into(),
            &["not an http or https URL"],
        ),
        (
            "an unknown auth mode",
            "[web]\nauth = \"open\"\n".into(),
            &["`auth` is `open`; it must be required, local_bypass, external"],
        ),
        (
            "a certificate with no key",
            "[web]\ntls_cert_file = \"cert.pem\"\n".into(),
            &["in [web]:", "`tls_cert_file` is set without `tls_key_file`"],
        ),
        (
            "a key with no certificate",
            "[web]\ntls_key_file = \"key.pem\"\n".into(),
            &["in [web]:", "`tls_key_file` is set without `tls_cert_file`"],
        ),
        (
            "external without a header",
            "[web]\nauth = \"external\"\ntrusted_proxies = [\"10.0.0.2\"]\n".into(),
            &["`auth` is external, which needs `auth_header`"],
        ),
        (
            "external without proxies",
            "[web]\nauth = \"external\"\nauth_header = \"Remote-User\"\n".into(),
            &["`auth` is external, which needs `trusted_proxies`"],
        ),
        (
            "a header that is not a name",
            "[web]\nauth_header = \"Remote User\"\n".into(),
            &["`auth_header` is `Remote User`"],
        ),
        (
            "a proxy that is not an address",
            "[web]\ntrusted_proxies = [\"proxy\"]\n".into(),
            &["in [web], trusted_proxies:", "`proxy` is not an IP address"],
        ),
        (
            "a network with a long prefix",
            "[web]\nlocal_networks = [\"10.0.0.0/33\"]\n".into(),
            &["in [web], local_networks:", "prefix length"],
        ),
        (
            "an allowed host with a port",
            "[web]\nallowed_hosts = [\"tower:7272\"]\n".into(),
            &["in [web], allowed_hosts:"],
        ),
        (
            "an allowed host that is everything",
            "[web]\nallowed_hosts = [\"*\"]\n".into(),
            &["in [web], allowed_hosts:"],
        ),
        (
            "two keys for one secret",
            "[web]\napi_key = \"a\"\napi_key_env = \"X\"\n".into(),
            &["in [web]:", "`api_key` and `api_key_env` are both set"],
        ),
        (
            "a key file and an env",
            "[web]\nfeed_key_env = \"X\"\nfeed_key_file = \"/x\"\n".into(),
            &["`feed_key_env` and `feed_key_file` are both set"],
        ),
        (
            "a password hash that is a password",
            "[web]\npassword_hash = \"hunter2\"\n".into(),
            &[
                "`password_hash` is not a password hash",
                "fusenet auth set-password",
            ],
        ),
        (
            "an unquoted key",
            "[web]\napi_key = 12345\n".into(),
            &["line 2", "`api_key` must be a quoted string"],
        ),
        (
            "a pp out of range",
            "[downloads]\ndefault_pp = 4\n".into(),
            &["in [downloads]:", "`default_pp` is 4; it must be 0 to 3"],
        ),
        (
            "a size in bits",
            "[downloads]\ndownload_free = \"10Gb\"\n".into(),
            &["in [downloads], download_free:", "gigabits"],
        ),
        (
            "a rate that is not one",
            "[downloads]\nbandwidth_max = \"lots\"\n".into(),
            &["in [downloads], bandwidth_max:"],
        ),
        (
            "a mode that is not octal",
            "[downloads]\npermissions = \"rwx\"\n".into(),
            &["in [downloads], permissions:"],
        ),
        (
            "a mode with no folder access",
            "[downloads]\npermissions = \"0644\"\n".into(),
            &["owner read, write and execute"],
        ),
        (
            "an unknown no_dupes",
            "[downloads]\nno_dupes = \"maybe\"\n".into(),
            &["`no_dupes` is `maybe`; it must be off, discard, pause, fail, tag"],
        ),
        (
            "a retention of no days",
            "[downloads]\nhistory_retention = \"days:0\"\n".into(),
            &["`history_retention` is `days:0`"],
        ),
        (
            "a retention that is not one",
            "[downloads]\nhistory_retention = \"forever\"\n".into(),
            &["all, days:N or number:N"],
        ),
        (
            "a script timeout past a day",
            "[downloads]\nscript_timeout = \"25h\"\n".into(),
            &[
                "[downloads]",
                "`script_timeout` is `25h`; it must be 1s to 24h",
            ],
        ),
        (
            "a script timeout under a second",
            "[downloads]\nscript_timeout = \"500ms\"\n".into(),
            &["`script_timeout` is `500ms`; it must be 1s to 24h"],
        ),
        (
            "a script timeout with no unit",
            "[downloads]\nscript_timeout = \"60\"\n".into(),
            &["script_timeout", "not a duration like 15s"],
        ),
        (
            "a series category with a slash",
            "[series]\ncategory = \"tv/shows\"\n".into(),
            &["in [series]:", "`category` cannot hold"],
        ),
        (
            "a series category with a space at its end",
            "[series]\ncategory = \"tv \"\n".into(),
            &["in [series]:", "`category` starts or ends with a space"],
        ),
        (
            "a series category that is dots",
            "[series]\ncategory = \"..\"\n".into(),
            &["in [series]:", "`category` cannot be . or .."],
        ),
        (
            "a series category too long",
            format!("[series]\ncategory = \"{}\"\n", "a".repeat(65)),
            &["in [series]:", "`category` is longer than 64 characters"],
        ),
        (
            "a series feed interval under five minutes",
            "[series]\nrss_every = \"299s\"\n".into(),
            &[
                "in [series]:",
                "`rss_every` is `299s`; it must be 5m to 24h",
            ],
        ),
        (
            "a series feed interval past a day",
            "[series]\nrss_every = \"25h\"\n".into(),
            &["in [series]:", "`rss_every` is `25h`; it must be 5m to 24h"],
        ),
        (
            "a series feed interval with no unit",
            "[series]\nrss_every = \"15\"\n".into(),
            &["in [series], rss_every:", "not a duration like 15s"],
        ),
        (
            "a series metadata url that is not http",
            "[series]\nmetadata_url = \"ftp://tvmaze.test\"\n".into(),
            &["in [series], metadata_url:", "not an http or https URL"],
        ),
        (
            "a series metadata url with a query",
            "[series]\nmetadata_url = \"http://127.0.0.1:1?key=x\"\n".into(),
            &["in [series], metadata_url:", "query or a fragment"],
        ),
        (
            "a movies category with a slash",
            "[movies]\ncategory = \"tv/films\"\n".into(),
            &["in [movies]:", "`category` cannot hold"],
        ),
        (
            "a movies feed interval under five minutes",
            "[movies]\nrss_every = \"1m\"\n".into(),
            &["in [movies]:", "`rss_every` is `1m`; it must be 5m to 24h"],
        ),
        (
            "a movies region that is not a country code",
            "[movies]\nregion = \"usa\"\n".into(),
            &[
                "in [movies]:",
                "`region` is `usa`; it must be a country's two letters, like US",
            ],
        ),
        (
            "a movies metadata url with a query",
            "[movies]\nmetadata_url = \"http://127.0.0.1:1?api_key=x\"\n".into(),
            &["in [movies], metadata_url:", "query or a fragment"],
        ),
        (
            "a TMDB key given twice",
            "[movies]\napi_key = \"a\"\napi_key_env = \"B\"\n".into(),
            &["in [movies]:", "`api_key` and `api_key_env` are both set"],
        ),
        (
            "a TMDB key that is no string",
            "[movies]\napi_key = 12345\n".into(),
            &["`api_key` must be a quoted string"],
        ),
        (
            "an unknown movies key",
            "[movies]\nlibrary = \"/media/films\"\n".into(),
            &["unknown field `library`"],
        ),
        (
            "a destination with no name",
            "[[notify]]\nname = \" \"\nkind = \"pushover\"\n".into(),
            &["in [[notify]] number 1:", "`name` is empty"],
        ),
        (
            "a destination of a kind there is none of",
            "[[notify]]\nname = \"Phone\"\nkind = \"pager\"\n".into(),
            &[
                "in [[notify]] number 1:",
                "`kind` is `pager`; it must be pushover",
            ],
        ),
        (
            "a Pushover destination with no user key",
            format!("[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\napp_token = \"{TOKEN}\"\n"),
            &[
                "in [[notify]] number 1:",
                "there is no `user_key`, `user_key_env` or `user_key_file`",
            ],
        ),
        (
            "a Pushover destination with no application token",
            format!("[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\nuser_key = \"{USER}\"\n"),
            &["there is no `app_token`, `app_token_env` or `app_token_file`"],
        ),
        (
            "two destinations of one name",
            format!("{0}{0}", pushover("")),
            &[
                "in [[notify]] number 2:",
                "`name` Phone is also used by [[notify]] number 1",
            ],
        ),
        (
            "an event there is none of",
            pushover("events = [\"episode\", \"weather\"]\n"),
            &[
                "in [[notify]] number 1:",
                "`events` is `weather`; it must be episode, movie, failed, stopped, attention, finished",
            ],
        ),
        (
            "a device name with a space",
            pushover("device = \"my phone\"\n"),
            &["`device` is `my phone`; it must be device names of letters, digits, - and _"],
        ),
        (
            "a sound with a space",
            pushover("sound = \"big ben\"\n"),
            &["`sound` is `big ben`; it must be the name of a sound, like magic"],
        ),
        (
            "a notification address with a query",
            "[pushover]\nurl = \"http://127.0.0.1:1?a=b\"\n".into(),
            &["in [pushover], url:", "query or a fragment"],
        ),
        (
            "an unknown series key",
            "[series]\nlibary = \"/media/tv\"\n".into(),
            &["unknown field `libary`"],
        ),
        (
            "a series library, which is the folder of the series category",
            "[series]\nlibrary = \"/media/tv\"\n".into(),
            &["unknown field `library`"],
        ),
        (
            "a relative local root",
            "[downloads]\nlocal_roots = [\"media\"]\n".into(),
            &["`local_roots` holds `media`", "not an absolute path"],
        ),
        (
            "a category with no name",
            "[[category]]\nname = \"\"\n".into(),
            &["in [[category]] number 1:", "`name` is empty"],
        ),
        (
            "a category name with a slash",
            "[[category]]\nname = \"a/b\"\n".into(),
            &["`name` cannot hold"],
        ),
        (
            "a category name that is long",
            format!("[[category]]\nname = \"{}\"\n", "x".repeat(65)),
            &["longer than 64"],
        ),
        (
            "a category name with spaces around",
            "[[category]]\nname = \" tv\"\n".into(),
            &["starts or ends with a space"],
        ),
        (
            "two categories of one name",
            "[[category]]\nname = \"tv\"\n[[category]]\nname = \"TV\"\n".into(),
            &[
                "in [[category]] number 2:",
                "`name` TV is also used by [[category]] number 1",
            ],
        ),
        (
            "a category folder that climbs",
            "[[category]]\nname = \"a\"\ndir = \"../x\"\n".into(),
            &["`dir` is `../x`"],
        ),
        (
            "a category folder with a dot",
            "[[category]]\nname = \"a\"\ndir = \"./x\"\n".into(),
            &["`dir` is `./x`"],
        ),
        (
            "an absolute category folder that climbs",
            "[[category]]\nname = \"a\"\ndir = \"/x/../y\"\n".into(),
            &["`dir` is `/x/../y`"],
        ),
        (
            "an empty folder for a category",
            "[[category]]\nname = \"a\"\ndir = \"\"\n".into(),
            &["`dir` is empty"],
        ),
        (
            "a category pp out of range",
            "[[category]]\nname = \"a\"\npp = 9\n".into(),
            &["`pp` is 9; it must be 0 to 3"],
        ),
        (
            "an unknown priority",
            "[[category]]\nname = \"a\"\npriority = \"urgent\"\n".into(),
            &["`priority` is `urgent`; it must be default, low, normal, high, force"],
        ),
        (
            "a script with a path",
            "[[category]]\nname = \"a\"\nscript = \"../sh\"\n".into(),
            &["`script` is `../sh`"],
        ),
        (
            "a newznab number that is small",
            "[[category]]\nname = \"a\"\nnewznab = [5]\n".into(),
            &["`newznab` is 5; it must be 1000 to 999999"],
        ),
        (
            "an indexer id of 0",
            indexer("id = 0"),
            &["in [[indexer]] number 1:", "`id` is 0; it must be 1 to 999"],
        ),
        (
            "an indexer id of 1000",
            indexer("id = 1000"),
            &["`id` is 1000; it must be 1 to 999"],
        ),
        ("an indexer id below 0", indexer("id = -4"), &["`id` is -4"]),
        (
            "two indexers of one id",
            format!("{}\n{}", indexer("id = 4"), indexer("id = 4")),
            &[
                "in [[indexer]] number 2:",
                "`id` 4 is also used by [[indexer]] number 1",
            ],
        ),
        (
            "an indexer with no name",
            indexer("name = \" \""),
            &["`name` is empty"],
        ),
        (
            "an indexer url with a key in it",
            indexer("url = \"https://x?apikey=1\""),
            &["in [[indexer]] number 1, url:", "query"],
        ),
        (
            "an indexer api path without a slash",
            indexer("api_path = \"api\""),
            &["`api_path` is `api`"],
        ),
        (
            "an indexer priority of 51",
            indexer("priority = 51"),
            &["`priority` is 51; it must be 1 to 50"],
        ),
        (
            "an indexer limit of 0",
            indexer("query_limit = 0"),
            &["`query_limit` is 0; leave it out for no limit"],
        ),
        (
            "an indexer timeout of an hour",
            indexer("timeout = \"1h\""),
            &["`timeout` is `1h`; it must be at most 10m"],
        ),
        (
            "an indexer timeout with no unit",
            indexer("timeout = \"15\""),
            &[
                "in [[indexer]] number 1, timeout:",
                "not a duration like 15s",
            ],
        ),
        (
            "an indexer unit of fortnights",
            indexer("limits_unit = \"fortnight\""),
            &["`limits_unit` is `fortnight`; it must be day, hour"],
        ),
        (
            "an indexer download mode",
            indexer("download = \"tunnel\""),
            &["`download` is `tunnel`; it must be proxy, redirect"],
        ),
        (
            "indexer parameters with a space",
            indexer("additional_parameters = \"&a=1 &b=2\""),
            &["`additional_parameters`"],
        ),
        (
            "an indexer key in two places",
            indexer("api_key = \"a\"\napi_key_file = \"/x\""),
            &["`api_key` and `api_key_file` are both set"],
        ),
        (
            "an app of an unknown kind",
            app("kind = \"readarr\""),
            &[
                "in [[app]] number 1:",
                "`kind` is `readarr`; it must be sonarr, radarr, lidarr",
            ],
        ),
        (
            "an app url that is not one",
            app("url = \"sonarr\""),
            &["in [[app]] number 1, url:"],
        ),
        (
            "an app sync of maybe",
            app("sync = \"maybe\""),
            &["`sync` is `maybe`; it must be full, off"],
        ),
        (
            "an app with no category",
            app("category = \"\""),
            &["`category` is empty"],
        ),
        (
            "two apps of one name",
            format!("{}\n{}", app("name = \"a\""), app("name = \"A\"")),
            &[
                "in [[app]] number 2:",
                "`name` A is also used by [[app]] number 1",
            ],
        ),
    ];
    for (case, text, wants) in &cases {
        let message = refusal(text);
        for want in *wants {
            assert!(message.contains(want), "{case}: {message}");
        }
    }
}

fn indexer(change: &str) -> String {
    table_with(
        "[[indexer]]",
        "id = 1\nname = \"geek\"\nurl = \"https://geek.example\"\n",
        change,
    )
}

fn app(change: &str) -> String {
    table_with(
        "[[app]]",
        "name = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n",
        change,
    )
}

/// A table with the lines of `base`, where `change` replaces the line that starts with the
/// same key, or is added.
fn table_with(header: &str, base: &str, change: &str) -> String {
    let keys: Vec<&str> = change
        .lines()
        .filter_map(|line| line.split(" = ").next())
        .collect();
    let mut lines: Vec<&str> = base
        .lines()
        .filter(|line| {
            !keys
                .iter()
                .any(|key| line.starts_with(&format!("{key} = ")))
        })
        .collect();
    lines.extend(change.lines());
    format!("{header}\n{}\n", lines.join("\n"))
}

#[test]
fn the_unknown_key_message_lists_the_server_keys_including_the_new_ones() {
    let message = refusal(&format!("{SERVER}conections = 3\n"));
    assert_eq!(
        message,
        "invalid config, line 3: unknown field `conections`, expected one of `name`, `enabled`, `host`, `port`, `tls`, `username`, `password`, `password_env`, `password_file`, `connections`, `priority`, `pipeline_depth`, `ca_file`"
    );
}

#[test]
fn a_fault_toml_finds_has_a_line_and_one_the_settings_find_has_a_place() {
    assert_eq!(
        refusal("[[server\n"),
        "invalid config, line 1: unclosed array table, expected `]]`"
    );
    assert_eq!(
        refusal(&format!("{SERVER}connections = 0\n")),
        "invalid config: in [[server]] number 1: `connections` is 0; it must be at least 1"
    );
    let error = Settings::parse("[web]\nlisten = 1\n").unwrap_err();
    assert!(
        matches!(error, ConfigError::Invalid(ref invalid) if invalid.line == Some(2)),
        "{error}"
    );
}

#[test]
fn a_secret_is_never_in_the_debug_output_of_the_settings() {
    let settings = parse(
        r#"
[[server]]
host = "a"
username = "user-name"
password = "hunter2-server"

[web]
api_key = "apikey-secret-value"
nzb_key = "nzbkey-secret-value"
password_hash = "pbkdf2-sha256$600000$salt-secret$hash-secret"

[[indexer]]
id = 1
name = "i"
url = "https://i.example"
api_key = "indexer-secret-value"

[[app]]
name = "a"
kind = "sonarr"
url = "http://a"
api_key = "app-secret-value"
fusenet_url = "http://f"
category = "tv"
"#,
    );
    for shown in [format!("{settings:?}"), format!("{settings:#?}")] {
        for secret in [
            "hunter2",
            "apikey-secret",
            "nzbkey-secret",
            "salt-secret",
            "hash-secret",
            "indexer-secret",
            "app-secret",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(shown.contains(MASK), "{shown}");
        assert!(shown.contains("user-name"), "only secrets are hidden");
    }
}

#[test]
fn a_value_that_is_not_a_string_is_refused_without_being_shown() {
    for (key, table) in [
        ("password", "[[server]]\nhost = \"a\"\nusername = \"u\"\n"),
        ("api_key", "[web]\n"),
        ("nzb_key", "[web]\n"),
        ("feed_key", "[web]\n"),
        ("calendar_key", "[web]\n"),
        ("api_key", "[movies]\n"),
        (
            "user_key",
            "[[notify]]\nname = \"P\"\nkind = \"pushover\"\n",
        ),
        (
            "app_token",
            "[[notify]]\nname = \"P\"\nkind = \"pushover\"\n",
        ),
        ("prowlarr_api_key", "[web]\n"),
        ("password_hash", "[web]\n"),
    ] {
        for value in [
            "90817263",
            "true",
            "90817.263",
            "1979-05-27T07:32:00Z",
            "[9081, 7263]",
            "{ secret = 90817263 }",
        ] {
            let message = refusal(&format!("{table}{key} = {value}\n"));
            assert!(
                message.contains(&format!("`{key}` must be a quoted string")),
                "{key} {value}: {message}"
            );
            for secret in ["90817263", "true", "90817.263", "1979", "9081", "7263"] {
                assert!(
                    !message.contains(secret),
                    "{key} {value} shows {secret}: {message}"
                );
            }
        }
    }
}

#[test]
fn a_script_may_run_an_hour_unless_the_file_says_otherwise_from_a_second_to_a_day() {
    assert_eq!(
        parse("").downloads.script_timeout,
        Duration::from_secs(3_600)
    );
    for (text, secs) in [("1s", 1), ("90s", 90), ("2h", 7_200), ("24h", 86_400)] {
        let settings = parse(&format!("[downloads]\nscript_timeout = \"{text}\"\n"));
        assert_eq!(
            settings.downloads.script_timeout,
            Duration::from_secs(secs),
            "{text}"
        );
    }
    assert_eq!(
        parse("[downloads]\nscript_timeout = \"\"\n")
            .downloads
            .script_timeout,
        Duration::from_secs(3_600),
        "an empty value is the default"
    );
}

#[test]
fn a_file_without_a_series_table_watches_nothing_and_has_the_defaults() {
    let defaults = Series::default();
    for settings in [parse(""), parse("[series]\n")] {
        assert_eq!(settings.series.category, "series");
        assert_eq!(settings.series.rss_every, Duration::from_secs(15 * 60));
        assert_eq!(settings.series.metadata_url, "https://api.tvmaze.com");
        assert_eq!(settings.series, defaults);
    }
    assert_eq!(defaults.category, "series");
    assert_eq!(defaults.rss_every, Duration::from_secs(900));
    assert_eq!(defaults.metadata_url, "https://api.tvmaze.com");
}

#[test]
fn the_series_table_from_the_plan_parses_into_the_values_it_shows() {
    let settings = parse(
        r#"
[series]
category = "series"
rss_every = "15m"
metadata_url = "https://api.tvmaze.com"
"#,
    );
    assert_eq!(settings.series.category, "series");
    assert_eq!(settings.series.rss_every, Duration::from_secs(900));
    assert_eq!(settings.series.metadata_url, "https://api.tvmaze.com");
}

#[test]
fn a_series_table_beside_the_other_tables_changes_nothing_else() {
    let settings = parse(&format!(
        "{SERVER}[downloads]\nscript_timeout = \"2h\"\n[series]\ncategory = \"tv\"\n"
    ));
    assert_eq!(settings.series.category, "tv");
    assert_eq!(
        settings.downloads.script_timeout,
        Duration::from_secs(7_200)
    );
    assert_eq!(settings.servers.len(), 1);
}

#[test]
fn the_series_feed_interval_runs_from_five_minutes_to_a_day() {
    for (text, secs) in [
        ("5m", 300),
        ("300s", 300),
        ("301s", 301),
        ("1h", 3_600),
        ("24h", 86_400),
        ("1440m", 86_400),
    ] {
        let settings = parse(&format!("[series]\nrss_every = \"{text}\"\n"));
        assert_eq!(
            settings.series.rss_every,
            Duration::from_secs(secs),
            "{text}"
        );
    }
    for text in ["299s", "4m", "1s", "86401s", "1441m", "25h"] {
        let message = refusal(&format!("[series]\nrss_every = \"{text}\"\n"));
        assert!(
            message.contains(&format!("`rss_every` is `{text}`; it must be 5m to 24h")),
            "{text}: {message}"
        );
    }
    assert_eq!(
        parse("[series]\nrss_every = \"\"\n").series.rss_every,
        Duration::from_secs(900),
        "an empty value is the default"
    );
}

#[test]
fn the_series_category_follows_the_rule_of_a_categorys_name() {
    for name in ["series", "tv", "TV Shows", "a.b", &"a".repeat(64)] {
        assert_eq!(
            parse(&format!("[series]\ncategory = \"{name}\"\n"))
                .series
                .category,
            *name
        );
    }
    assert_eq!(
        parse("[series]\ncategory = \"\"\n").series.category,
        "series",
        "an empty value is the default"
    );
    for (name, why) in [
        ("a\\\\b", "cannot hold"),
        (" tv", "starts or ends with a space"),
        (".", "cannot be . or .."),
        ("a\\u0007b", "cannot hold"),
    ] {
        let message = refusal(&format!("[series]\ncategory = \"{name}\"\n"));
        assert!(message.contains(why), "{name:?}: {message}");
    }
}

#[test]
fn the_series_metadata_url_is_http_or_https_and_keeps_no_trailing_slash() {
    for (text, kept) in [
        ("http://127.0.0.1:4242", "http://127.0.0.1:4242"),
        ("http://127.0.0.1:4242/", "http://127.0.0.1:4242"),
        ("HTTPS://api.tvmaze.com//", "https://api.tvmaze.com"),
        (
            "https://proxy.example/tvmaze/",
            "https://proxy.example/tvmaze",
        ),
    ] {
        assert_eq!(
            parse(&format!("[series]\nmetadata_url = \"{text}\"\n"))
                .series
                .metadata_url,
            kept,
            "{text}"
        );
    }
    assert_eq!(
        parse("[series]\nmetadata_url = \"\"\n").series.metadata_url,
        "https://api.tvmaze.com",
        "an empty value is the default"
    );
    for text in [
        "api.tvmaze.com",
        "file:///tmp/x",
        "http://",
        "http://u:p@host",
    ] {
        let message = refusal(&format!("[series]\nmetadata_url = \"{text}\"\n"));
        assert!(
            message.contains("in [series], metadata_url:"),
            "{text}: {message}"
        );
    }
}

#[test]
fn a_refused_series_url_does_not_quote_a_password() {
    let message = refusal("[series]\nmetadata_url = \"http://user:hunter2@host\"\n");
    assert!(!message.contains("hunter2"), "{message}");
}

const USER: &str = "uuuuuuuuuuuuuuuuuuuuuuuuuuuuuu";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// A Pushover destination called Phone, with `more` lines.
fn pushover(more: &str) -> String {
    format!(
        "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\nuser_key = \"{USER}\"\napp_token = \"{TOKEN}\"\n{more}"
    )
}

#[test]
fn the_movies_table_is_optional_and_its_defaults_leave_the_movies_category_to_radarr() {
    let movies = parse("").movies;
    assert_eq!(movies.category, "films");
    assert_eq!(movies.rss_every, Duration::from_secs(900));
    assert_eq!(movies.region, "US");
    assert_eq!(movies.metadata_url, "https://api.themoviedb.org");
    assert!(movies.api_key.is_none());
}

#[test]
fn the_movies_table_says_where_movies_go_and_where_they_are_known_from() {
    let movies = parse(
        r#"
[movies]
category = "movies"
rss_every = "1h"
region = "gb"
api_key_env = "TMDB_KEY"
metadata_url = "http://127.0.0.1:8080/"
"#,
    )
    .movies;
    assert_eq!(movies.category, "movies");
    assert_eq!(movies.rss_every, Duration::from_secs(3600));
    assert_eq!(movies.region, "GB");
    assert_eq!(movies.metadata_url, "http://127.0.0.1:8080");
    assert!(matches!(&movies.api_key, Some(SecretSource::Env(name)) if name == "TMDB_KEY"));
    assert!(
        parse("[movies]\napi_key = \"\"\n").movies.api_key.is_none(),
        "an empty key is none"
    );
}

#[test]
fn a_destination_wants_what_is_ready_what_failed_and_what_stopped_unless_it_says_otherwise() {
    let notify = parse(&pushover("")).notify;
    assert_eq!(notify.len(), 1);
    assert_eq!(notify[0].name, "Phone");
    assert!(notify[0].enabled);
    assert_eq!(
        notify[0].events,
        [
            NoticeKind::Episode,
            NoticeKind::Movie,
            NoticeKind::Failed,
            NoticeKind::Stopped
        ]
    );
    let Transport::Pushover(to) = &notify[0].transport else {
        panic!("expected Pushover")
    };
    assert!(matches!(&to.user_key, SecretSource::Inline(key) if key.expose() == USER));
    assert!(matches!(&to.app_token, SecretSource::Inline(token) if token.expose() == TOKEN));
    assert_eq!((&to.device, &to.sound), (&None, &None));
    assert!(!format!("{notify:?}").contains(USER));
}

#[test]
fn a_destination_names_its_events_once_each_and_may_name_none() {
    let some = parse(&pushover(
        "enabled = false\nevents = [\"finished\", \"episode\", \"finished\"]\ndevice = \"phone,tab-let_2\"\nsound = \"magic\"\n",
    ))
    .notify;
    assert!(!some[0].enabled);
    assert_eq!(some[0].events, [NoticeKind::Episode, NoticeKind::Finished]);
    let Transport::Pushover(to) = &some[0].transport else {
        panic!("expected Pushover")
    };
    assert_eq!(to.device.as_deref(), Some("phone,tab-let_2"));
    assert_eq!(to.sound.as_deref(), Some("magic"));
    let none = parse(&pushover("events = []\n")).notify;
    assert!(none[0].events.is_empty());
}

#[test]
fn where_pushover_is_is_the_files_to_say_once_for_every_destination() {
    assert_eq!(parse("").pushover.url, "https://api.pushover.net");
    let own = parse("[pushover]\nurl = \"http://127.0.0.1:9/\"\n");
    assert_eq!(own.pushover.url, "http://127.0.0.1:9");
    let error = refusal(&pushover("url = \"http://127.0.0.1:9\"\n"));
    assert!(error.contains("unknown field `url`"), "{error}");
}

#[test]
fn notification_services_keep_their_credentials_in_secret_sources_and_plex_only_refreshes_media() {
    let text = r#"
[[notify]]
name = "Hook"
kind = "webhook"
endpoint_env = "HOOK_URL"
[[notify]]
name = "Chat"
kind = "discord"
endpoint_file = "private/url"
[[notify]]
name = "Bot"
kind = "telegram"
bot_token = "1224:bot-secret"
chat_id = "-123456789"
[[notify]]
name = "Library"
kind = "plex"
server_url = "http://my-server:32400"
section = 3
plex_token = "plex-secret"
"#;
    let settings = parse(text);
    let names: Vec<_> = settings
        .notify
        .iter()
        .map(|target| {
            target
                .transport
                .secrets()
                .map(|(k, _)| k)
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        names,
        [
            vec!["endpoint"],
            vec!["endpoint"],
            vec!["bot_token", "chat_id"],
            vec!["plex_token"]
        ]
    );
    assert_eq!(
        settings.notify[3].events,
        [NoticeKind::Episode, NoticeKind::Movie]
    );
    for key in ["bot-secret", "-123456789", "plex-secret"] {
        assert!(!format!("{:?}", settings.notify).contains(key));
    }
    for extra in [
        "events = [\"failed\"]",
        "endpoint = \"secret\"",
        "device = \"phone\"",
    ] {
        assert!(Settings::parse(&format!("{text}{extra}\n")).is_err());
    }
    assert!(Settings::parse(&text.replace("section = 3", "section = 0")).is_err());
    assert!(
        Settings::parse(&text.replace("bot_token =", "bot_token_env = \"TOKEN\"\nbot_token ="))
            .is_err()
    );
}

#[test]
fn destination_times_need_a_quiet_interval_or_a_daily_utc_minute() {
    parse(&pushover(
        "quiet_start = \"22:45\"\nquiet_end = \"06:30\"\ndigest_at = \"09:00\"\nsnooze_until = 1700000000\n",
    ));
    for invalid in [
        "quiet_start = \"06:00\"",
        "quiet_end = \"00:00\"",
        "quiet_start = \"00:00\"\nquiet_end = \"00:00\"",
        "quiet_start = \"23:60\"\nquiet_end = \"00:00\"",
        "digest_at = \"08:10:00\"",
        "digest_at = \"24:00\"",
        "digest_at = \"8:30\"",
        "snooze_until = -1",
    ] {
        let reason = refusal(&pushover(invalid));
        assert!(reason.contains("[[notify]] number 1"), "{reason}");
    }
}
