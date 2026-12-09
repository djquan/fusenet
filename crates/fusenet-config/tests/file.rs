//! `ConfigFile`: finding and reading the file, resolving the secrets it names, and building the
//! engine's config from it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use fusenet::TlsMode;
use fusenet_config::{ConfigFile, Env, Secret, SecretSource, WebSecret};
use support::{Scratch, mode};

fn env(home: &str) -> Env {
    Env::fixed(Some(home.into()), None, None)
}

fn open(scratch: &Scratch, text: &str, env: Env) -> ConfigFile {
    let path = scratch.write("config.toml", text);
    ConfigFile::open(path, env).unwrap()
}

#[test]
fn the_config_path_is_the_flag_then_fusenet_config_then_xdg_then_home() {
    let env = Env::fixed(Some("/home/me".into()), Some("/xdg/config".into()), None);
    assert_eq!(
        env.config_path(Some("/flag.toml".as_ref())).unwrap(),
        PathBuf::from("/flag.toml")
    );
    assert_eq!(
        env.config_path(None).unwrap(),
        PathBuf::from("/xdg/config/fusenet/config.toml")
    );
    let with_variable = env.clone().with_config("/etc/fusenet.toml");
    assert_eq!(
        with_variable.config_path(None).unwrap(),
        PathBuf::from("/etc/fusenet.toml")
    );
    assert_eq!(
        with_variable
            .config_path(Some("/flag.toml".as_ref()))
            .unwrap(),
        PathBuf::from("/flag.toml"),
        "the flag wins over the variable"
    );
    assert_eq!(
        Env::fixed(Some("/home/me".into()), None, None)
            .config_path(None)
            .unwrap(),
        PathBuf::from("/home/me/.config/fusenet/config.toml")
    );
    let nowhere = Env::fixed(None, None, None);
    assert_eq!(
        nowhere.config_path(None).unwrap_err().to_string(),
        "cannot find the config file: neither HOME nor XDG_CONFIG_HOME is set"
    );
    assert!(
        nowhere.with_config("/x.toml").config_path(None).is_ok(),
        "the variable needs no home"
    );
}

#[test]
fn a_missing_file_and_an_invalid_one_say_which_file_and_why() {
    let scratch = Scratch::new("errors");
    let missing = scratch.path("absent.toml");
    let error = ConfigFile::open(&missing, env("/home/me"))
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        format!(
            "cannot read the config file {}: No such file or directory (os error 2)",
            missing.display()
        )
    );
    let path = scratch.write("bad.toml", "[[server]]\nhost = \"a\"\nconections = 3\n");
    let error = ConfigFile::open(&path, env("/home/me"))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with(&format!(
            "invalid config file {}, line 3: unknown field `conections`",
            path.display()
        )),
        "{error}"
    );
    let path = scratch.write("worse.toml", "[[server]]\nhost = \"a\"\nconnections = 0\n");
    assert_eq!(
        ConfigFile::open(&path, env("/home/me"))
            .unwrap_err()
            .to_string(),
        format!(
            "invalid config file {}: in [[server]] number 1: `connections` is 0; it must be at least 1",
            path.display()
        )
    );
    let path = scratch.write("binary.toml", "");
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    let error = ConfigFile::open(&path, env("/home/me"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("not UTF-8"), "{error}");
}

#[test]
fn a_web_secret_comes_from_the_file_then_its_source_then_secrets_toml() {
    let scratch = Scratch::new("order");
    scratch.write("secrets.toml", "[web]\napi_key = \"from-secrets\"\nnzb_key = \"nzb-from-secrets\"\nfeed_key = \"feed-from-secrets\"\n");
    scratch.write("key.txt", "from-file\n\n");
    let file = open(
        &scratch,
        "[web]\napi_key = \"inline\"\nnzb_key_env = \"NZB\"\nfeed_key_file = \"key.txt\"\n",
        env("/h").with_var("NZB", "from-env"),
    );
    let key = |which| {
        file.web_secret(which)
            .unwrap()
            .map(|secret| secret.expose().to_owned())
    };
    assert_eq!(
        key(WebSecret::ApiKey).as_deref(),
        Some("inline"),
        "config.toml first"
    );
    assert_eq!(
        key(WebSecret::NzbKey).as_deref(),
        Some("from-env"),
        "then the variable"
    );
    assert_eq!(
        key(WebSecret::FeedKey).as_deref(),
        Some("from-file"),
        "then the file, without its newline"
    );
    assert_eq!(key(WebSecret::ProwlarrApiKey), None);
    assert_eq!(key(WebSecret::PasswordHash), None);
}

#[test]
fn a_source_that_gives_nothing_falls_through_to_secrets_toml() {
    let scratch = Scratch::new("fall-through");
    scratch.write(
        "secrets.toml",
        "[web]\napi_key = \"a-secrets\"\nnzb_key = \"n-secrets\"\nfeed_key = \"f-secrets\"\n",
    );
    scratch.write("empty.txt", "\n");
    let file = open(
        &scratch,
        "[web]\napi_key_env = \"UNSET\"\nnzb_key_env = \"EMPTY\"\nfeed_key_file = \"empty.txt\"\n",
        env("/h").with_var("EMPTY", ""),
    );
    let key = |which| file.web_secret(which).unwrap().unwrap().expose().to_owned();
    assert_eq!(key(WebSecret::ApiKey), "a-secrets", "an unset variable");
    assert_eq!(key(WebSecret::NzbKey), "n-secrets", "an empty variable");
    assert_eq!(key(WebSecret::FeedKey), "f-secrets", "an empty file");
    let file = open(
        &scratch,
        "[web]\nfeed_key_file = \"absent.txt\"\n",
        env("/h"),
    );
    assert_eq!(
        key_of(&file, WebSecret::FeedKey),
        "f-secrets",
        "a file that is missing"
    );
}

fn key_of(file: &ConfigFile, which: WebSecret) -> String {
    file.web_secret(which).unwrap().unwrap().expose().to_owned()
}

#[test]
fn an_unreadable_key_file_is_an_error_and_not_a_missing_key() {
    let scratch = Scratch::new("unreadable");
    scratch.write("dir/placeholder", "");
    let file = open(&scratch, "[web]\napi_key_file = \"dir\"\n", env("/h"));
    let error = file.web_secret(WebSecret::ApiKey).unwrap_err().to_string();
    assert!(
        error.contains("in [web]") && error.contains("cannot read `api_key_file`"),
        "{error}"
    );
}

#[test]
fn secrets_toml_lives_in_the_data_dir_which_is_the_config_dir_unless_the_file_says_otherwise() {
    let scratch = Scratch::new("data-dir");
    let file = open(&scratch, "", env("/h"));
    assert_eq!(file.data_dir(), scratch.path("").as_path());
    assert_eq!(file.secrets_path(), scratch.path("secrets.toml"));
    let file = open(&scratch, "[web]\ndata_dir = \"state\"\n", env("/h"));
    assert_eq!(
        file.data_dir(),
        scratch.path("state"),
        "relative to the config file"
    );
    let file = open(&scratch, "[web]\ndata_dir = \"/srv/fusenet\"\n", env("/h"));
    assert_eq!(file.data_dir(), PathBuf::from("/srv/fusenet"));
    let file = open(
        &scratch,
        "[web]\ndata_dir = \"~/fusenet\"\n",
        env("/home/me"),
    );
    assert_eq!(file.data_dir(), PathBuf::from("/home/me/fusenet"));
    scratch.write("state/secrets.toml", "[web]\nfeed_key = \"in-data-dir\"\n");
    let file = open(&scratch, "[web]\ndata_dir = \"state\"\n", env("/h"));
    assert_eq!(key_of(&file, WebSecret::FeedKey), "in-data-dir");
}

#[test]
fn a_bad_secrets_file_names_itself() {
    let scratch = Scratch::new("bad-secrets");
    let secrets = scratch.write("secrets.toml", "[web]\napi_kee = \"x\"\n");
    let path = scratch.write("config.toml", "");
    let error = ConfigFile::open(&path, env("/h")).unwrap_err().to_string();
    assert!(
        error.starts_with(&format!(
            "invalid secrets file {}, line 2: unknown field `api_kee`",
            secrets.display()
        )),
        "{error}"
    );
    scratch.write("secrets.toml", "[web]\npassword_hash = \"hunter2\"\n");
    let error = ConfigFile::open(&path, env("/h")).unwrap_err().to_string();
    assert!(
        error.contains("invalid secrets file") && error.contains("password hash"),
        "{error}"
    );
}

#[test]
fn the_engine_config_has_the_enabled_servers_their_logins_and_where_each_came_from() {
    let scratch = Scratch::new("engine");
    let file = open(
        &scratch,
        "work_dir = \"~/work\"\nrate_limit = \"50MB/s\"\n\n[[server]]\nname = \"off\"\nenabled = false\nhost = \"off.example\"\n\n[[server]]\nhost = \"a.example\"\nport = 5119\ntls = false\nusername = \"user\"\npassword_env = \"NEWS\"\nconnections = 7\npriority = 2\npipeline_depth = 4\n\n[[server]]\nhost = \"b.example\"\nusername = \"u2\"\npassword = \"literal\"\n",
        env("/home/me").with_var("NEWS", "from-env"),
    );
    let engine = file.engine_config().unwrap();
    assert_eq!(
        engine.servers,
        [1, 2],
        "the disabled first table leaves a gap"
    );
    let config = &engine.config;
    assert_eq!(config.work_dir, PathBuf::from("/home/me/work"));
    assert_eq!(config.rate_limit.unwrap().bytes_per_second(), 50_000_000);
    let first = &config.servers[0];
    assert_eq!(
        (
            first.host.as_str(),
            first.port,
            first.tls,
            first.max_connections,
            first.priority,
            first.pipeline_depth
        ),
        ("a.example", 5119, TlsMode::None, 7, 2, 4)
    );
    let login = first.credentials.as_ref().unwrap();
    assert_eq!(
        (login.username.as_str(), login.password.as_str()),
        ("user", "from-env")
    );
    let second = &config.servers[1];
    assert_eq!(
        (second.port, second.tls, second.max_connections),
        (563, TlsMode::Implicit, 10)
    );
    assert_eq!(second.credentials.as_ref().unwrap().password, "literal");
}

#[test]
fn work_dir_is_where_the_engine_would_work_before_any_server_exists() {
    let scratch = Scratch::new("work-dir-alone");
    let file = open(&scratch, "work_dir = \"~/jobs\"\n", env("/home/me"));
    assert_eq!(file.work_dir().unwrap(), PathBuf::from("/home/me/jobs"));
    let file = open(&scratch, "work_dir = \"relative/jobs\"\n", env("/home/me"));
    assert_eq!(
        file.work_dir().unwrap(),
        PathBuf::from("relative/jobs"),
        "relative to the working directory, as the README says"
    );
    let file = open(&scratch, "", env("/home/me"));
    assert_eq!(
        file.work_dir().unwrap(),
        PathBuf::from("/home/me/.local/state/fusenet/work")
    );
}

#[test]
fn the_default_work_dir_is_under_the_state_directory_and_needs_a_home() {
    let scratch = Scratch::new("work-dir");
    let file = open(&scratch, "[[server]]\nhost = \"a\"\n", env("/home/me"));
    assert_eq!(
        file.engine_config().unwrap().config.work_dir,
        PathBuf::from("/home/me/.local/state/fusenet/work")
    );
    let xdg = Env::fixed(Some("/home/me".into()), None, Some("/xdg/state".into()));
    let file = open(&scratch, "[[server]]\nhost = \"a\"\n", xdg);
    assert_eq!(
        file.engine_config().unwrap().config.work_dir,
        PathBuf::from("/xdg/state/fusenet/work")
    );
    let homeless = Env::fixed(None, None, None);
    let file = open(&scratch, "[[server]]\nhost = \"a\"\n", homeless.clone());
    assert_eq!(
        file.engine_config().unwrap_err().to_string(),
        "cannot choose a work directory: set work_dir in the config"
    );
    let file = open(&scratch, "work_dir = \"~/work\"\n", homeless);
    let error = file.engine_config().unwrap_err().to_string();
    assert_eq!(
        error,
        format!(
            "invalid config file {}: in work_dir: ~/work needs HOME, which is not set",
            scratch.path("config.toml").display()
        )
    );
}

#[test]
fn a_password_that_cannot_be_found_is_an_error_at_the_server_that_names_it() {
    let scratch = Scratch::new("passwords");
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"a\"\n[[server]]\nhost = \"b\"\nusername = \"u\"\npassword_env = \"FUSENET_UNSET\"\n",
        env("/h"),
    );
    let error = file.engine_config().unwrap_err().to_string();
    assert!(
        error.ends_with("in [[server]] number 2: the environment variable FUSENET_UNSET named by `password_env` is not set"),
        "{error}"
    );
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"b\"\nusername = \"u\"\npassword_file = \"absent\"\n",
        env("/h"),
    );
    let error = file.engine_config().unwrap_err().to_string();
    assert!(
        error.contains(
            "in [[server]] number 1: `password_file` names a file that is missing or empty"
        ),
        "{error}"
    );
    scratch.write("pw", "from-file\n");
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"b\"\nusername = \"u\"\npassword_file = \"pw\"\n",
        env("/h"),
    );
    let config = file.engine_config().unwrap().config;
    assert_eq!(
        config.servers[0].credentials.as_ref().unwrap().password,
        "from-file"
    );
}

#[test]
fn a_ca_file_is_relative_to_the_config_and_replaces_the_platform_roots() {
    let scratch = Scratch::new("ca");
    let pem = include_bytes!("../../../fixtures/nntp/tls/ca.pem");
    std::fs::write(scratch.path("ca.pem"), pem).unwrap();
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"a\"\nca_file = \"ca.pem\"\n",
        env("/h"),
    );
    let config = file.engine_config().unwrap().config;
    assert!(
        matches!(config.servers[0].tls_roots, fusenet::TlsRoots::Custom(ref roots) if roots.len() == 1)
    );
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"a\"\nca_file = \"absent.pem\"\n",
        env("/h"),
    );
    let error = file.engine_config().unwrap_err().to_string();
    assert!(
        error.contains("in [[server]] number 1: cannot read ca_file")
            && error.contains("absent.pem"),
        "{error}"
    );
    std::fs::write(scratch.path("junk.pem"), "not a certificate").unwrap();
    let file = open(
        &scratch,
        "work_dir = \"/w\"\n[[server]]\nhost = \"a\"\nca_file = \"junk.pem\"\n",
        env("/h"),
    );
    let error = file.engine_config().unwrap_err().to_string();
    assert!(
        error.contains("junk.pem: the PEM text holds no certificate"),
        "{error}"
    );
}

#[test]
fn the_tls_files_are_relative_to_the_config_and_a_tilde_is_the_home() {
    let scratch = Scratch::new("tls-files");
    let file = open(
        &scratch,
        "[web]\ntls_cert_file = \"certs/fullchain.pem\"\ntls_key_file = \"~/privkey.pem\"\n",
        env("/h"),
    );
    let tls = file.web_tls().unwrap().unwrap();
    assert_eq!(tls.cert_file, scratch.path("certs/fullchain.pem"));
    assert_eq!(tls.key_file, PathBuf::from("/h/privkey.pem"));
    let file = open(&scratch, "[web]\n", env("/h"));
    assert_eq!(file.web_tls().unwrap(), None);
}

#[test]
fn a_tls_key_that_others_can_read_earns_a_warning() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("tls-warning");
    let key = scratch.write("key.pem", "not read here");
    let path = scratch.write(
        "config.toml",
        "[web]\ntls_cert_file = \"cert.pem\"\ntls_key_file = \"key.pem\"\n",
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let warnings = || {
        ConfigFile::open(&path, env("/h"))
            .unwrap()
            .warnings()
            .to_vec()
    };
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(
        warnings(),
        [format!(
            "`tls_key_file` {} holds a private key and other users can read it; run `chmod 600` on it",
            key.display()
        )]
    );
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(warnings().is_empty());
}

#[test]
fn a_config_with_an_inline_secret_that_others_can_read_earns_a_warning() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("warnings");
    let path = scratch.write(
        "config.toml",
        "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = \"p\"\n",
    );
    let set =
        |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    let warnings = |env: Env| ConfigFile::open(&path, env).unwrap().warnings().to_vec();
    set(0o644);
    let warned = warnings(env("/h"));
    assert_eq!(
        warned,
        [format!(
            "{} holds a password and other users can read it; run `chmod 600` on it",
            path.display()
        )]
    );
    set(0o640);
    assert_eq!(warnings(env("/h")).len(), 1);
    set(0o600);
    assert!(warnings(env("/h")).is_empty());
    std::fs::write(
        &path,
        "[[server]]\nhost = \"a\"\nusername = \"u\"\npassword_env = \"X\"\n",
    )
    .unwrap();
    set(0o644);
    assert!(
        warnings(env("/h")).is_empty(),
        "a password in the environment is not in the file"
    );
    std::fs::write(&path, "[web]\napi_key = \"k\"\n").unwrap();
    set(0o644);
    assert_eq!(
        warnings(env("/h")),
        [format!(
            "{} holds a key and other users can read it; run `chmod 600` on it",
            path.display()
        )]
    );
    std::fs::write(&path, "").unwrap();
    let secrets = scratch.write("secrets.toml", "[web]\napi_key = \"k\"\n");
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        warnings(env("/h")),
        [format!(
            "{} holds keys and other users can read it; run `chmod 600` on it",
            secrets.display()
        )]
    );
    assert_eq!(mode(&secrets), 0o644, "reading a file does not change it");
}

#[test]
fn an_inline_secret_is_a_source_and_never_a_value_in_debug_output() {
    let scratch = Scratch::new("debug");
    let file = open(&scratch, "[web]\napi_key = \"hunter2-key\"\n", env("/h"));
    assert!(matches!(
        &file.settings().web.api_key,
        Some(SecretSource::Inline(_))
    ));
    let shown = format!("{file:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
}

/// The server moves a `ConfigFile` into `spawn_blocking` and shares snapshots of `Settings`.
#[test]
fn the_file_and_the_settings_can_cross_threads() {
    fn send_and_share<T: Send + Sync>() {}
    send_and_share::<ConfigFile>();
    send_and_share::<fusenet_config::Settings>();
    send_and_share::<fusenet_config::Secret>();
    send_and_share::<fusenet_config::ConfigError>();
    send_and_share::<fusenet_config::WriteError>();
}

fn tmdb_of(file: &ConfigFile) -> Option<String> {
    file.tmdb_api_key()
        .unwrap()
        .map(|secret| secret.expose().to_owned())
}

#[test]
fn the_media_key_follows_the_file_then_its_source_then_secrets_toml() {
    let scratch = Scratch::new("tmdb-order");
    scratch.write("secrets.toml", "[media]\ntmdb_api_key = \"from-secrets\"\n");
    let inline = open(
        &scratch,
        "[media]\ntmdb_api_key = \"from-inline\"\n",
        env("/h").with_var("TMDB_API_KEY", "from-env"),
    );
    assert_eq!(tmdb_of(&inline).as_deref(), Some("from-inline"));

    let from_env = open(
        &scratch,
        "[media]\ntmdb_api_key_env = \"TMDB_API_KEY\"\n",
        env("/h").with_var("TMDB_API_KEY", "from-env"),
    );
    assert_eq!(tmdb_of(&from_env).as_deref(), Some("from-env"));

    let mut unset = open(
        &scratch,
        "[media]\ntmdb_api_key_env = \"TMDB_API_KEY\"\n",
        env("/h"),
    );
    assert_eq!(
        tmdb_of(&unset).as_deref(),
        Some("from-secrets"),
        "an unset variable falls through"
    );
    unset.reload().unwrap();
    assert_eq!(
        tmdb_of(&unset).as_deref(),
        Some("from-secrets"),
        "a reload keeps a key that was never required"
    );

    scratch.write("tmdb.key", "from-file\n");
    let from_file = open(
        &scratch,
        "[media]\ntmdb_api_key_file = \"tmdb.key\"\n",
        env("/h"),
    );
    assert_eq!(tmdb_of(&from_file).as_deref(), Some("from-file"));

    scratch.write("tmdb.key", "\n");
    let empty = open(
        &scratch,
        "[media]\ntmdb_api_key_file = \"tmdb.key\"\n",
        env("/h"),
    );
    assert_eq!(tmdb_of(&empty).as_deref(), Some("from-secrets"));

    let missing = open(
        &scratch,
        "[media]\ntmdb_api_key_file = \"absent.key\"\n",
        env("/h"),
    );
    assert_eq!(tmdb_of(&missing).as_deref(), Some("from-secrets"));

    scratch.write("dir/placeholder", "");
    let unreadable = open(
        &scratch,
        "[media]\ntmdb_api_key_file = \"dir\"\n",
        env("/h"),
    );
    let error = unreadable.tmdb_api_key().unwrap_err().to_string();
    assert!(
        error.contains("in [media]") && error.contains("cannot read `tmdb_api_key_file`"),
        "{error}"
    );
    assert!(!error.contains("from-secrets"), "{error}");

    let none = open(&scratch, "", env("/h"));
    // The secrets file still holds a key, and a file with no [media] uses it.
    assert_eq!(tmdb_of(&none).as_deref(), Some("from-secrets"));
    let scratch = Scratch::new("tmdb-absent");
    let mut none = open(&scratch, "", env("/h"));
    assert_eq!(tmdb_of(&none), None);
    none.reload().unwrap();
}

#[test]
fn rewriting_a_web_key_keeps_the_media_key_in_secrets_toml() {
    let scratch = Scratch::new("tmdb-kept");
    scratch.write(
        "secrets.toml",
        "[web]\n\n[media]\ntmdb_api_key = \"tmdb-secret-key-value\"\n",
    );
    let mut file = open(
        &scratch,
        "[web]\napi_key_env = \"NO_SUCH_KEY\"\n",
        env("/h"),
    );
    assert_eq!(tmdb_of(&file).as_deref(), Some("tmdb-secret-key-value"));
    file.store_secrets(vec![(WebSecret::ApiKey, Secret::new("generated-api-key"))])
        .unwrap();
    assert_eq!(tmdb_of(&file).as_deref(), Some("tmdb-secret-key-value"));
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "generated-api-key"
    );
    let text = scratch.read("secrets.toml");
    assert!(text.contains("tmdb-secret-key-value"), "{text}");
    assert!(text.contains("generated-api-key"), "{text}");
    let shown = format!("{file:?}");
    assert!(!shown.contains("tmdb-secret-key-value"), "{shown}");
    assert!(!shown.contains("generated-api-key"), "{shown}");
}

#[test]
fn a_world_readable_file_warns_about_an_inline_media_key() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("tmdb-mode");
    let path = scratch.write(
        "config.toml",
        "[media]\ntmdb_api_key = \"tmdb-secret-key-value\"\n",
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let warnings = ConfigFile::open(&path, env("/h"))
        .unwrap()
        .warnings()
        .to_vec();
    assert_eq!(
        warnings,
        [format!(
            "{} holds a key and other users can read it; run `chmod 600` on it",
            path.display()
        )]
    );
}
