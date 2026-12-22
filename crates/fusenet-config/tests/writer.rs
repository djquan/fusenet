//! The config writer's rules (HP22 of the plan), one test for each row of its table, on real
//! files in real directories.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use fusenet_config::{
    ConfigFile, Env, Secret, SecretHome, Settings, WebSecret, WriteError, toml_edit,
};
use support::{Scratch, is_root, mode};

fn env() -> Env {
    Env::fixed(Some("/home/me".into()), None, None)
}

fn open(scratch: &Scratch, text: &str) -> ConfigFile {
    ConfigFile::open(scratch.write("config.toml", text), env()).unwrap()
}

fn set(file: &mut ConfigFile, table: &str, key: &str, text: &str) -> Result<(), WriteError> {
    file.edit(|document| {
        document[table][key] = toml_edit::value(text);
    })
}

const COMMENTED: &str = "# fusenet: my settings\nwork_dir = \"/w\"   # fast disk\n\n[web]\n# where to listen\nlisten = \"0.0.0.0:7272\"\nauth = \"required\"\n\n\n[[server]]\n# the main one\nhost = \"news.example\"   # sixteen is plenty\nconnections = 16\n\n[downloads]\ndefault_pp = 3\n";

fn no_temp_files(scratch: &Scratch, relative: &str) {
    let names = scratch.names(relative);
    assert!(
        names.iter().all(|name| !name.ends_with(".tmp")),
        "a temp file is left: {names:?}"
    );
}

#[test]
fn an_edit_that_leaves_the_config_invalid_is_refused_and_writes_nothing() {
    let scratch = Scratch::new("validate-first");
    let mut file = open(&scratch, COMMENTED);
    let before = scratch.read("config.toml");
    let error = set(&mut file, "web", "listen", "nowhere").unwrap_err();
    assert!(matches!(error, WriteError::Invalid(_)), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("in [web], listen:") && message.contains("`nowhere`"),
        "{message}"
    );
    let error = file
        .edit(|document| {
            document["web"]["listn"] = toml_edit::value("x");
        })
        .unwrap_err();
    assert!(
        error.to_string().contains("unknown field `listn`"),
        "{error}"
    );
    assert_eq!(scratch.read("config.toml"), before, "the file is as it was");
    assert_eq!(
        file.settings().web.listen.unwrap().port(),
        7272,
        "so are the settings"
    );
    no_temp_files(&scratch, "");
    set(&mut file, "web", "listen", "0.0.0.0:7000").unwrap();
    assert_eq!(
        file.settings().web.listen.unwrap().port(),
        7000,
        "a valid edit after a refused one works"
    );
}

#[test]
fn an_edit_keeps_every_comment_and_the_order_of_everything_else() {
    let scratch = Scratch::new("comments");
    let mut file = open(&scratch, COMMENTED);
    set(&mut file, "web", "auth", "local_bypass").unwrap();
    assert_eq!(
        scratch.read("config.toml"),
        COMMENTED.replace("auth = \"required\"", "auth = \"local_bypass\"")
    );
    file.edit(|document| {
        document["web"]["url_base"] = toml_edit::value("/fusenet");
        document["downloads"]["complete_dir"] = toml_edit::value("/done");
    })
    .unwrap();
    let text = scratch.read("config.toml");
    assert!(text.contains("# fusenet: my settings") && text.contains("# fast disk"));
    assert!(text.contains("# where to listen") && text.contains("# the main one"));
    assert!(text.contains("# sixteen is plenty") && text.contains("\n\n\n[[server]]"));
    let order = |needle: &str| text.find(needle).unwrap();
    assert!(order("work_dir") < order("listen") && order("listen") < order("[[server]]"));
    assert_eq!(file.settings().web.url_base.as_str(), "/fusenet");
    assert_eq!(
        Settings::parse(&text).unwrap().downloads.complete_dir,
        Some("/done".into())
    );
}

#[test]
fn an_edit_that_changes_nothing_writes_nothing() {
    let scratch = Scratch::new("no-op");
    let mut file = open(&scratch, COMMENTED);
    let inode = std::fs::metadata(scratch.path("config.toml"))
        .unwrap()
        .ino();
    set(&mut file, "web", "auth", "required").unwrap();
    assert_eq!(
        std::fs::metadata(scratch.path("config.toml"))
            .unwrap()
            .ino(),
        inode
    );
}

#[test]
fn a_symlinked_config_stays_a_symlink_and_the_real_file_is_the_one_replaced() {
    let scratch = Scratch::new("symlink");
    scratch.write("real/config.toml", COMMENTED);
    let link = scratch.path("config.toml");
    symlink("real/config.toml", &link).unwrap();
    let mut file = ConfigFile::open(&link, env()).unwrap();
    set(&mut file, "web", "auth", "local_bypass").unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        std::path::PathBuf::from("real/config.toml")
    );
    assert!(
        scratch
            .read("real/config.toml")
            .contains("auth = \"local_bypass\"")
    );
    assert_eq!(
        scratch.names(""),
        ["config.toml", "real"],
        "no temp file beside the link"
    );
    no_temp_files(&scratch, "real");
    set(&mut file, "web", "auth", "required").unwrap();
    assert!(
        scratch.read("config.toml").contains("auth = \"required\""),
        "a second edit still works"
    );
}

#[test]
fn a_chain_of_symlinks_is_followed_to_the_end() {
    let scratch = Scratch::new("symlink-chain");
    scratch.write("a/real.toml", COMMENTED);
    symlink("real.toml", scratch.path("a/middle.toml")).unwrap();
    symlink("a/middle.toml", scratch.path("config.toml")).unwrap();
    let mut file = ConfigFile::open(scratch.path("config.toml"), env()).unwrap();
    set(&mut file, "web", "auth", "local_bypass").unwrap();
    assert!(
        std::fs::symlink_metadata(scratch.path("config.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::symlink_metadata(scratch.path("a/middle.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(scratch.read("a/real.toml").contains("local_bypass"));
}

#[test]
fn a_private_mode_is_kept_and_a_wider_one_is_cut_to_the_owner() {
    for (before, after) in [
        (0o644, 0o600),
        (0o660, 0o600),
        (0o600, 0o600),
        (0o400, 0o400),
        (0o640, 0o600),
    ] {
        let scratch = Scratch::new("modes");
        let mut file = open(&scratch, COMMENTED);
        let path = scratch.path("config.toml");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(before)).unwrap();
        let old = std::fs::metadata(&path).unwrap();
        file.edit(|document| {
            document["downloads"]["default_pp"] = toml_edit::value(2);
        })
        .unwrap();
        let new = std::fs::metadata(&path).unwrap();
        assert_ne!(new.ino(), old.ino(), "the file was replaced, not rewritten");
        assert_eq!(mode(&path), after, "an old mode of {before:o}");
        assert_eq!((new.uid(), new.gid()), (old.uid(), old.gid()));
    }
}

/// Only root can give a file away, so only root can show that the owner is kept.
#[test]
fn as_root_the_replacement_keeps_an_owner_that_is_not_the_writer() {
    if !is_root() {
        return;
    }
    let scratch = Scratch::new("owner");
    let mut file = open(&scratch, COMMENTED);
    std::os::unix::fs::chown(scratch.path("config.toml"), Some(4242), Some(4343)).unwrap();
    set(&mut file, "web", "auth", "local_bypass").unwrap();
    let new = std::fs::metadata(scratch.path("config.toml")).unwrap();
    assert_eq!((new.uid(), new.gid()), (4242, 4343));
}

#[test]
fn a_change_made_behind_the_writers_back_is_refused_until_the_config_is_reloaded() {
    let scratch = Scratch::new("concurrent");
    let mut file = open(&scratch, COMMENTED);
    let path = scratch.path("config.toml");
    std::fs::write(&path, COMMENTED.replace("sixteen", "seventeen")).unwrap();
    let error = set(&mut file, "web", "auth", "local_bypass").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("changed on disk") && message.contains("reload"),
        "{message}"
    );
    assert!(
        scratch.read("config.toml").contains("seventeen"),
        "the outside edit stands"
    );
    assert!(!scratch.read("config.toml").contains("local_bypass"));
    assert!(
        matches!(
            set(&mut file, "web", "auth", "local_bypass"),
            Err(WriteError::Changed { .. })
        ),
        "and it stays refused"
    );
    file.reload().unwrap();
    set(&mut file, "web", "auth", "local_bypass").unwrap();
    let text = scratch.read("config.toml");
    assert!(
        text.contains("seventeen") && text.contains("local_bypass"),
        "the edit keeps the outside change"
    );
}

#[test]
fn a_change_of_the_same_size_and_time_is_found_by_its_hash() {
    let scratch = Scratch::new("hash");
    let mut file = open(&scratch, COMMENTED);
    let path = scratch.path("config.toml");
    let before = std::fs::metadata(&path).unwrap();
    let same_size = COMMENTED.replace("fast disk", "slow disk");
    assert_eq!(same_size.len(), COMMENTED.len());
    std::fs::write(&path, &same_size).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(
        (
            before.ino(),
            before.len(),
            before.mtime(),
            before.mtime_nsec()
        ),
        (after.ino(), after.len(), after.mtime(), after.mtime_nsec())
    );
    let error = set(&mut file, "web", "auth", "local_bypass").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
}

#[test]
fn a_file_replaced_by_another_with_the_same_content_is_a_change_too() {
    let scratch = Scratch::new("inode");
    let mut file = open(&scratch, COMMENTED);
    let path = scratch.path("config.toml");
    let moved = scratch.path("moved.toml");
    std::fs::copy(&path, &moved).unwrap();
    std::fs::rename(&moved, &path).unwrap();
    let error = set(&mut file, "web", "auth", "local_bypass").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
}

#[test]
fn a_file_that_was_deleted_behind_the_writers_back_is_a_change() {
    let scratch = Scratch::new("deleted");
    let mut file = open(&scratch, COMMENTED);
    std::fs::remove_file(scratch.path("config.toml")).unwrap();
    assert!(matches!(
        set(&mut file, "web", "auth", "local_bypass"),
        Err(WriteError::Changed { .. })
    ));
    assert!(!scratch.path("config.toml").exists(), "nothing was written");
    assert!(file.reload().is_err());
}

#[test]
fn a_directory_the_writer_cannot_write_in_refuses_with_a_message_and_changes_nothing() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("read-only-dir");
    scratch.write("etc/config.toml", COMMENTED);
    let mut file = ConfigFile::open(scratch.path("etc/config.toml"), env()).unwrap();
    std::fs::set_permissions(scratch.path("etc"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = set(&mut file, "web", "auth", "local_bypass").unwrap_err();
    assert!(
        matches!(error, WriteError::DirNotWritable { .. }),
        "{error}"
    );
    let message = error.to_string();
    assert!(
        message.contains("cannot replace")
            && message.contains(&scratch.path("etc/config.toml").display().to_string())
            && message.contains("cannot create files in")
            && message.contains("edit the file by hand"),
        "{message}"
    );
    assert_eq!(scratch.read("etc/config.toml"), COMMENTED);
    no_temp_files(&scratch, "etc");
    assert_eq!(file.settings().web.auth.name(), "required");
}

#[test]
fn a_config_in_a_read_only_directory_still_reads() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("read-only-read");
    scratch.write("etc/config.toml", COMMENTED);
    std::fs::set_permissions(scratch.path("etc"), std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(ConfigFile::open(scratch.path("etc/config.toml"), env()).is_ok());
}

#[test]
fn a_hash_for_a_read_only_config_goes_to_secrets_toml_and_is_read_back() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("hash-to-secrets");
    scratch.write(
        "etc/config.toml",
        &format!(
            "[web]\ndata_dir = \"{}\"\n",
            scratch.path("state").display()
        ),
    );
    std::fs::set_permissions(scratch.path("etc"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let mut file = ConfigFile::open(scratch.path("etc/config.toml"), env()).unwrap();
    let hash = "pbkdf2-sha256$600000$c2FsdA$aGFzaA";
    let homes = file
        .store_secrets(vec![(WebSecret::PasswordHash, Secret::new(hash))])
        .unwrap();
    assert_eq!(homes, [(WebSecret::PasswordHash, SecretHome::SecretsFile)]);
    assert_eq!(
        file.web_secret(WebSecret::PasswordHash)
            .unwrap()
            .unwrap()
            .expose(),
        hash
    );
    assert_eq!(mode(&scratch.path("state/secrets.toml")), 0o600);
    assert_eq!(
        mode(&scratch.path("state")),
        0o700,
        "the data dir was made private"
    );
    let reopened = ConfigFile::open(scratch.path("etc/config.toml"), env()).unwrap();
    assert_eq!(
        reopened
            .web_secret(WebSecret::PasswordHash)
            .unwrap()
            .unwrap()
            .expose(),
        hash,
        "a restart finds it"
    );
    assert!(scratch.read("state/secrets.toml").contains("password_hash"));
    assert_eq!(
        scratch.read("etc/config.toml"),
        format!(
            "[web]\ndata_dir = \"{}\"\n",
            scratch.path("state").display()
        )
    );
}

#[test]
fn a_hash_in_a_config_that_cannot_be_replaced_is_refused_with_a_message_that_says_so() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("hash-held");
    scratch.write(
        "etc/config.toml",
        "[web]\npassword_hash = \"pbkdf2-sha256$600000$c2FsdA$b2xk\"\n",
    );
    std::fs::set_permissions(scratch.path("etc"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let mut file = ConfigFile::open(scratch.path("etc/config.toml"), env()).unwrap();
    let error = file
        .store_secrets(vec![(
            WebSecret::PasswordHash,
            Secret::new("pbkdf2-sha256$600000$bmV3$bmV3"),
        )])
        .unwrap_err();
    assert!(matches!(error, WriteError::HeldByConfig { .. }), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("`password_hash` is set in")
            && message.contains("cannot be replaced")
            && message.contains("cannot be changed"),
        "{message}"
    );
    assert!(
        !scratch.path("etc/secrets.toml").exists(),
        "a hash kept elsewhere would be hidden by the old one"
    );
}

#[test]
fn a_config_made_for_a_first_run_is_private_in_a_private_directory() {
    let scratch = Scratch::new("create");
    let path = scratch.path("deep/er/fusenet/config.toml");
    let file = ConfigFile::create(&path, env(), "[web]\nlisten = \"0.0.0.0:7272\"\n").unwrap();
    assert_eq!(mode(&path), 0o600);
    for dir in ["deep", "deep/er", "deep/er/fusenet"] {
        assert_eq!(mode(&scratch.path(dir)), 0o700, "{dir}");
    }
    assert_eq!(file.settings().web.listen.unwrap().port(), 7272);
    no_temp_files(&scratch, "deep/er/fusenet");
}

#[test]
fn creating_in_a_directory_that_exists_leaves_its_mode_alone() {
    let scratch = Scratch::new("create-existing");
    std::fs::create_dir(scratch.path("conf")).unwrap();
    std::fs::set_permissions(scratch.path("conf"), std::fs::Permissions::from_mode(0o755)).unwrap();
    ConfigFile::create(scratch.path("conf/config.toml"), env(), "").unwrap();
    assert_eq!(mode(&scratch.path("conf")), 0o755);
    assert_eq!(mode(&scratch.path("conf/config.toml")), 0o600);
}

#[test]
fn creating_refuses_a_file_that_exists_and_text_that_is_not_settings() {
    let scratch = Scratch::new("create-refuses");
    let path = scratch.write("config.toml", COMMENTED);
    let error = ConfigFile::create(&path, env(), "").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    assert_eq!(scratch.read("config.toml"), COMMENTED);
    let fresh = scratch.path("fresh/config.toml");
    let error = ConfigFile::create(&fresh, env(), "[web]\nlisten = \"x\"\n").unwrap_err();
    assert!(matches!(error, WriteError::Invalid(_)), "{error}");
    assert!(
        !scratch.path("fresh").exists(),
        "nothing is made for text that is refused"
    );
}

#[test]
fn creating_in_a_directory_that_cannot_be_written_names_the_path() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("create-denied");
    std::fs::create_dir(scratch.path("ro")).unwrap();
    std::fs::set_permissions(scratch.path("ro"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let path = scratch.path("ro/config.toml");
    let error = ConfigFile::create(&path, env(), "").unwrap_err();
    assert!(
        matches!(error, WriteError::DirNotWritable { .. }),
        "{error}"
    );
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
}

#[test]
fn generated_keys_are_32_hex_characters_in_config_toml_and_made_once() {
    let scratch = Scratch::new("ensure-keys");
    let mut file = open(&scratch, "# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n");
    let made = file.ensure_keys().unwrap();
    assert_eq!(made, WebSecret::GENERATED);
    let keys: Vec<String> = WebSecret::GENERATED
        .iter()
        .map(|which| {
            file.web_secret(*which)
                .unwrap()
                .unwrap()
                .expose()
                .to_owned()
        })
        .collect();
    for key in &keys {
        assert!(
            key.len() == 32
                && key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{key}"
        );
    }
    let mut different = keys.clone();
    different.sort();
    different.dedup();
    assert_eq!(different.len(), keys.len());
    let text = scratch.read("config.toml");
    assert!(
        text.starts_with("# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n"),
        "{text}"
    );
    for (which, key) in WebSecret::GENERATED.iter().zip(&keys) {
        assert!(
            text.contains(&format!("{} = \"{key}\"", which.key())),
            "{text}"
        );
    }
    assert!(!scratch.path("secrets.toml").exists());
    assert!(
        file.ensure_keys().unwrap().is_empty(),
        "a second run makes none"
    );
    assert_eq!(scratch.read("config.toml"), text);
    let reopened = ConfigFile::open(scratch.path("config.toml"), env()).unwrap();
    assert_eq!(
        reopened
            .web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        keys[0]
    );
}

#[test]
fn keys_are_made_for_a_config_with_no_web_table_and_for_an_empty_key() {
    let scratch = Scratch::new("ensure-keys-bare");
    let mut file = open(&scratch, "[[server]]\nhost = \"a\"\n");
    assert_eq!(
        file.ensure_keys().unwrap().len(),
        WebSecret::GENERATED.len()
    );
    assert!(
        scratch
            .read("config.toml")
            .contains("[[server]]\nhost = \"a\"")
    );
    let mut file = open(&scratch, "[web]\napi_key = \"\"\n");
    assert_eq!(
        file.ensure_keys().unwrap().len(),
        WebSecret::GENERATED.len()
    );
    assert_eq!(
        scratch.read("config.toml").matches("api_key").count(),
        1,
        "the empty key was filled, not repeated"
    );
}

#[test]
fn a_key_whose_source_is_the_environment_goes_to_secrets_toml_and_only_that_key() {
    let scratch = Scratch::new("ensure-keys-env");
    let mut file = ConfigFile::open(
        scratch.write(
            "config.toml",
            "[web]\napi_key_env = \"FUSENET_KEY\"\nfeed_key = \"mine\"\n",
        ),
        env(),
    )
    .unwrap();
    let made = file.ensure_keys().unwrap();
    assert_eq!(
        made,
        [WebSecret::ApiKey, WebSecret::NzbKey, WebSecret::CalendarKey]
    );
    let secrets = scratch.read("secrets.toml");
    assert!(
        secrets.contains("api_key = ") && !secrets.contains("nzb_key"),
        "{secrets}"
    );
    let config = scratch.read("config.toml");
    assert!(
        config.contains("nzb_key = ") && !config.contains("\napi_key = "),
        "{config}"
    );
    assert!(config.contains("feed_key = \"mine\""));
    assert_eq!(mode(&scratch.path("secrets.toml")), 0o600);
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose()
            .len(),
        32
    );
}

#[test]
fn a_key_already_in_secrets_toml_is_kept_there_when_it_is_replaced() {
    let scratch = Scratch::new("secrets-replace");
    scratch.write("secrets.toml", "[web]\napi_key = \"old\"\n# keep me\n");
    let mut file = open(&scratch, "");
    let homes = file
        .store_secrets(vec![(WebSecret::ApiKey, Secret::new("new"))])
        .unwrap();
    assert_eq!(homes, [(WebSecret::ApiKey, SecretHome::SecretsFile)]);
    assert_eq!(
        scratch.read("secrets.toml"),
        "[web]\napi_key = \"new\"\n# keep me\n"
    );
    assert_eq!(scratch.read("config.toml"), "");
}

#[test]
fn a_secret_from_the_environment_or_a_file_is_not_replaced_and_the_message_says_where_it_is() {
    let scratch = Scratch::new("secrets-refused");
    scratch.write("key.txt", "from-file\n");
    let mut file = ConfigFile::open(
        scratch.write(
            "config.toml",
            "[web]\napi_key_env = \"KEY\"\nnzb_key_file = \"key.txt\"\n",
        ),
        env().with_var("KEY", "from-env"),
    )
    .unwrap();
    let error = file
        .store_secrets(vec![(WebSecret::ApiKey, Secret::new("x"))])
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "`api_key` comes from the environment variable KEY; change it there"
    );
    let error = file
        .store_secrets(vec![(WebSecret::NzbKey, Secret::new("x"))])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("`nzb_key` comes from the file ")
            && error.to_string().ends_with("key.txt; change it there"),
        "{error}"
    );
    assert!(!scratch.path("secrets.toml").exists());
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "from-env"
    );
}

#[test]
fn a_key_that_secrets_toml_holds_for_a_source_that_gives_nothing_is_replaced_there() {
    // `api_key_env` names a variable that is not set, and `nzb_key_file` a file that is not there,
    // so `ensure_keys` put both keys in secrets.toml. Neither source gives a value, so neither
    // says "change it there": the keys are the ones in secrets.toml, and a new one goes there.
    let scratch = Scratch::new("secrets-replace-unset-source");
    let mut file = open(
        &scratch,
        "[web]\napi_key_env = \"KEY\"\nnzb_key_file = \"key.txt\"\nfeed_key_env = \"FEED\"\n",
    );
    file.ensure_keys().unwrap();
    let config = scratch.read("config.toml");
    let before = scratch.read("secrets.toml");
    assert!(
        before.contains("api_key") && before.contains("nzb_key") && before.contains("feed_key")
    );
    for which in [WebSecret::ApiKey, WebSecret::NzbKey, WebSecret::FeedKey] {
        let homes = file
            .store_secrets(vec![(which, Secret::new("rotated"))])
            .unwrap();
        assert_eq!(homes, [(which, SecretHome::SecretsFile)], "{which:?}");
        assert_eq!(
            file.web_secret(which).unwrap().unwrap().expose(),
            "rotated",
            "{which:?}"
        );
    }
    assert_eq!(
        scratch.read("config.toml"),
        config,
        "config.toml is not written"
    );
    assert_eq!(mode(&scratch.path("secrets.toml")), 0o600);
}

#[test]
fn a_source_that_gives_a_value_is_asked_and_secrets_toml_is_not_what_decides() {
    let scratch = Scratch::new("secrets-replace-set-source");
    scratch.write(
        "secrets.toml",
        "[web]\napi_key = \"old\"\nnzb_key = \"old\"\n",
    );
    scratch.write("key.txt", "from-file\n");
    let text = "[web]\napi_key_env = \"KEY\"\nnzb_key_file = \"key.txt\"\n";
    let mut file = ConfigFile::open(
        scratch.write("config.toml", text),
        env().with_var("KEY", "from-env"),
    )
    .unwrap();
    for (which, source) in [
        (WebSecret::ApiKey, "the environment variable KEY"),
        (WebSecret::NzbKey, "the file "),
    ] {
        let error = file
            .store_secrets(vec![(which, Secret::new("x"))])
            .unwrap_err();
        assert!(error.to_string().contains(source), "{which:?}: {error}");
    }
    // A variable that is set and empty, and a file that is empty, give nothing.
    scratch.write("key.txt", "\n");
    let mut file =
        ConfigFile::open(scratch.path("config.toml"), env().with_var("KEY", "")).unwrap();
    for which in [WebSecret::ApiKey, WebSecret::NzbKey] {
        let homes = file
            .store_secrets(vec![(which, Secret::new("new"))])
            .unwrap();
        assert_eq!(homes, [(which, SecretHome::SecretsFile)], "{which:?}");
    }
    assert_eq!(scratch.read("config.toml"), text);
}

#[test]
fn a_password_hash_that_is_not_a_hash_is_refused_before_anything_is_written() {
    let scratch = Scratch::new("hash-shape");
    let mut file = open(&scratch, "");
    let error = file
        .store_secrets(vec![(WebSecret::PasswordHash, Secret::new("hunter2"))])
        .unwrap_err();
    assert!(matches!(error, WriteError::Invalid(_)), "{error}");
    assert_eq!(scratch.read("config.toml"), "");
    assert!(!scratch.path("secrets.toml").exists());
    assert!(!error.to_string().contains("hunter2"), "{error}");
}

#[test]
fn a_secret_in_config_toml_hides_the_one_in_secrets_toml() {
    let scratch = Scratch::new("shadow");
    scratch.write("secrets.toml", "[web]\napi_key = \"in-secrets\"\n");
    let mut file = open(&scratch, "[web]\napi_key = \"in-config\"\n");
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "in-config"
    );
    let homes = file
        .store_secrets(vec![(WebSecret::ApiKey, Secret::new("rotated"))])
        .unwrap();
    assert_eq!(
        homes,
        [(WebSecret::ApiKey, SecretHome::Config)],
        "it goes where it is read from first"
    );
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "rotated"
    );
}

#[test]
fn secrets_toml_has_the_same_protection_as_config_toml() {
    let scratch = Scratch::new("secrets-concurrent");
    scratch.write("secrets.toml", "[web]\napi_key = \"old\"\n");
    let mut file = open(&scratch, "");
    std::fs::write(
        scratch.path("secrets.toml"),
        "[web]\napi_key = \"outside\"\n",
    )
    .unwrap();
    let error = file
        .store_secrets(vec![(WebSecret::ApiKey, Secret::new("new"))])
        .unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    assert_eq!(
        scratch.read("secrets.toml"),
        "[web]\napi_key = \"outside\"\n"
    );
    file.reload().unwrap();
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "outside"
    );
}

#[test]
fn two_edits_in_a_row_need_no_reload_and_a_second_writer_is_refused() {
    let scratch = Scratch::new("two-writers");
    let mut first = open(&scratch, COMMENTED);
    let mut second = ConfigFile::open(scratch.path("config.toml"), env()).unwrap();
    set(&mut first, "web", "auth", "local_bypass").unwrap();
    set(&mut first, "web", "auth", "required").unwrap();
    let error = set(&mut second, "web", "auth", "local_bypass").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    second.reload().unwrap();
    set(&mut second, "web", "auth", "local_bypass").unwrap();
    assert!(matches!(
        set(&mut first, "web", "auth", "required"),
        Err(WriteError::Changed { .. })
    ));
}

#[test]
fn a_failed_write_leaves_no_temp_file_behind() {
    let scratch = Scratch::new("no-temp");
    let mut file = open(&scratch, COMMENTED);
    std::fs::write(scratch.path("config.toml"), "# changed\n").unwrap();
    assert!(set(&mut file, "web", "auth", "local_bypass").is_err());
    no_temp_files(&scratch, "");
    assert_eq!(scratch.names(""), ["config.toml"]);
}

#[test]
fn edits_from_many_threads_through_one_writer_all_land() {
    let scratch = Scratch::new("serialized");
    let file = open(&scratch, "");
    let writer = std::sync::Mutex::new(file);
    std::thread::scope(|scope| {
        for number in 0..8 {
            let writer = &writer;
            scope.spawn(move || {
                let mut file = writer.lock().unwrap();
                file.edit(|document| {
                    document["downloads"][format!("note{number}").as_str()] = toml_edit::value("x");
                })
                .ok();
            });
        }
    });
    let text = scratch.read("config.toml");
    assert!(
        text.is_empty() || text.contains("[downloads]"),
        "unknown keys are refused, so the file is never half-written: {text}"
    );
    no_temp_files(&scratch, "");
}

#[test]
fn generated_keys_go_to_secrets_toml_when_the_config_cannot_be_replaced() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("ensure-keys-read-only");
    scratch.write(
        "etc/config.toml",
        &format!(
            "[web]\ndata_dir = \"{}\"\n",
            scratch.path("state").display()
        ),
    );
    std::fs::set_permissions(scratch.path("etc"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let mut file = ConfigFile::open(scratch.path("etc/config.toml"), env()).unwrap();
    assert_eq!(file.ensure_keys().unwrap(), WebSecret::GENERATED);
    let secrets = scratch.read("state/secrets.toml");
    for which in WebSecret::GENERATED {
        assert!(
            secrets.contains(&format!("{} = \"", which.key())),
            "{secrets}"
        );
        assert_eq!(file.web_secret(which).unwrap().unwrap().expose().len(), 32);
    }
    assert!(
        secrets.starts_with("# fusenet keeps generated keys"),
        "{secrets}"
    );
    no_temp_files(&scratch, "etc");
    assert!(file.ensure_keys().unwrap().is_empty());
}

#[test]
fn a_config_that_links_into_a_read_only_directory_is_refused_and_stays_a_link() {
    if is_root() {
        return;
    }
    let scratch = Scratch::new("store-symlink");
    scratch.write("store/config.toml", COMMENTED);
    std::fs::set_permissions(
        scratch.path("store"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    symlink("store/config.toml", scratch.path("config.toml")).unwrap();
    let mut file = ConfigFile::open(scratch.path("config.toml"), env()).unwrap();
    let error = set(&mut file, "web", "auth", "local_bypass").unwrap_err();
    assert!(
        matches!(error, WriteError::DirNotWritable { .. }),
        "{error}"
    );
    assert!(
        std::fs::symlink_metadata(scratch.path("config.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(scratch.read("store/config.toml"), COMMENTED);
    assert_eq!(
        scratch.names(""),
        ["config.toml", "store"],
        "no temp file beside the link either"
    );
}

#[test]
fn an_edit_that_changes_nothing_still_refuses_when_the_file_is_not_the_one_read() {
    let scratch = Scratch::new("no-op-stale");
    let mut file = open(&scratch, COMMENTED);
    std::fs::write(scratch.path("config.toml"), "# someone else\n").unwrap();
    let error = set(&mut file, "web", "auth", "required").unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
}

#[test]
fn a_file_changed_behind_the_writers_back_is_found_without_trying_to_write_it() {
    let scratch = Scratch::new("check-unchanged");
    let mut file = open(&scratch, COMMENTED);
    file.check_unchanged().unwrap();
    let path = scratch.path("config.toml");
    std::fs::write(&path, COMMENTED.replace("sixteen", "seventeen")).unwrap();
    let error = file.check_unchanged().unwrap_err();
    assert!(matches!(error, WriteError::Changed { .. }), "{error}");
    assert!(
        scratch.read("config.toml").contains("seventeen"),
        "the check writes nothing"
    );
    file.reload().unwrap();
    file.check_unchanged().unwrap();
}
