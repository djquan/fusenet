//! A key rotated by the config writer, which is what `config&name=set_apikey` and `set_nzbkey` run:
//! the new key lands where the old one was written and is the live one before the writer answers,
//! every session ends, a key whose source is the environment or a file is refused and nothing
//! changes, thirty rotations at once leave one working key, and the live settings say, once, which
//! of the keys that apps and clients hold changed (the seam where app re-sync will sit).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use common::TempDir;
use fusenet_config::{ConfigFile, Env, Secret, WebSecret, WriteError};
use fusenet_server::admin::Key;
use fusenet_server::config_writer::{ConfigWriter, ConfigWriterError};
use fusenet_server::domain::Timestamp;
use fusenet_server::http::key::{KeyLevel, KeySource};
use fusenet_server::redact::{MASK, Redactor};
use fusenet_server::settings::{KeysChanged, Live};
use fusenet_server::store::{MetaKey, Store};

const ENV_KEY: &str = "0123456789abcdef0123456789abcdef";
const HEADER: &str = "# my notes, kept\n\n[web]\nlisten = \"127.0.0.1:7272\"\n";

struct Rig {
    dir: TempDir,
    path: PathBuf,
    env: Env,
    writer: ConfigWriter,
    live: Arc<Live>,
    store: Store,
    redactor: Redactor,
}

impl Rig {
    fn secrets(&self) -> PathBuf {
        self.dir.path().join("secrets.toml")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }

    fn key(&self, which: Key) -> String {
        let keys = &self.live.snapshot().keys;
        match which {
            Key::Api => keys.api_key(),
            Key::Nzb => keys.nzb_key(),
            Key::Feed => keys.feed_key(),
        }
        .to_owned()
    }

    fn opens(&self, key: &str) -> Option<KeyLevel> {
        self.live.snapshot().keys.level(key, KeySource::Param)
    }
}

fn rig(text: &str) -> Rig {
    rig_with(text, |env| env)
}

/// A rig whose environment is changed by `env`, which can set the variables a `_env` key names.
fn rig_with(text: &str, env: impl FnOnce(Env) -> Env) -> Rig {
    let dir = TempDir::new("key-rotation");
    let path = dir.path().join("config.toml");
    let env = env(Env::fixed(Some(dir.path().to_owned()), None, None));
    let mut file = ConfigFile::create(&path, env.clone(), text).unwrap();
    file.ensure_keys().unwrap();
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    let redactor = Redactor::new();
    let live = Arc::new(Live::start(&file, redactor.clone()).unwrap());
    let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone()).unwrap();
    Rig {
        dir,
        path,
        env,
        writer,
        live,
        store,
        redactor,
    }
}

/// What the key `which` opens when it is shown as `apikey=`.
fn level_of(which: Key) -> KeyLevel {
    match which {
        Key::Api => KeyLevel::Full,
        Key::Nzb => KeyLevel::Nzb,
        Key::Feed => KeyLevel::Feed,
    }
}

fn is_hex_key(key: &str) -> bool {
    key.len() == 32
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

mod where_the_new_key_goes {
    use super::*;

    #[tokio::test]
    async fn the_new_key_replaces_the_old_in_the_file_and_is_live_when_the_writer_answers() {
        for which in [Key::Api, Key::Nzb, Key::Feed] {
            let rig = rig(HEADER);
            let others: Vec<(Key, String)> = [Key::Api, Key::Nzb, Key::Feed]
                .into_iter()
                .filter(|other| *other != which)
                .map(|other| (other, rig.key(other)))
                .collect();
            let old = rig.key(which);
            let new = rig.writer.rotate_key(which).await.unwrap();
            let new = new.expose();

            assert!(is_hex_key(new), "{which:?}: {new}");
            assert_ne!(new, old, "{which:?}");
            assert_eq!(rig.key(which), new, "{which:?}: live");
            assert_eq!(rig.opens(new), Some(level_of(which)), "{which:?}");
            assert_eq!(rig.opens(&old), None, "{which:?}: the old key is refused");
            let text = rig.text();
            assert!(text.contains(new) && !text.contains(&old), "{which:?}");
            assert!(
                text.starts_with("# my notes, kept\n\n[web]\n"),
                "{which:?}: comments and order survive"
            );
            for (other, key) in &others {
                assert_eq!(&rig.key(*other), key, "{which:?} left {other:?} alone");
            }
            assert!(!rig.secrets().exists(), "{which:?}: nothing needed it");
            assert_eq!(
                std::fs::metadata(&rig.path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[tokio::test]
    async fn each_key_keeps_the_level_it_has() {
        let rig = rig(HEADER);
        let api = rig.writer.rotate_key(Key::Api).await.unwrap();
        let nzb = rig.writer.rotate_key(Key::Nzb).await.unwrap();
        let feed = rig.writer.rotate_key(Key::Feed).await.unwrap();
        let level = |key: &Secret, source| rig.live.snapshot().keys.level(key.expose(), source);
        assert_eq!(level(&api, KeySource::Header), Some(KeyLevel::Full));
        assert_eq!(level(&nzb, KeySource::Param), Some(KeyLevel::Nzb));
        assert_eq!(level(&nzb, KeySource::Header), None);
        assert_eq!(level(&feed, KeySource::Header), Some(KeyLevel::Feed));
        assert_eq!(level(&feed, KeySource::Bearer), None);
    }

    #[tokio::test]
    async fn a_prowlarr_key_goes_on_working_when_the_full_key_changes() {
        let imported = "ab".repeat(16);
        let rig = rig(&format!("{HEADER}prowlarr_api_key = \"{imported}\"\n"));
        let old = rig.key(Key::Api);
        rig.writer.rotate_key(Key::Api).await.unwrap();
        assert_eq!(rig.opens(&imported), Some(KeyLevel::Full));
        assert_eq!(rig.opens(&old), None);
    }

    #[tokio::test]
    async fn a_key_kept_in_secrets_toml_is_replaced_there_and_the_config_file_is_not_touched() {
        let rig = rig_with(
            &format!("{HEADER}api_key_env = \"FUSENET_TEST_KEY\"\n"),
            |env| env,
        );
        assert!(
            rig.secrets().exists(),
            "an unset variable leaves it to the secrets file"
        );
        let before = rig.text();
        let old = rig.key(Key::Api);
        let new = rig.writer.rotate_key(Key::Api).await.unwrap();
        assert_eq!(rig.key(Key::Api), new.expose());
        assert_eq!(rig.opens(&old), None);
        assert_eq!(rig.text(), before, "config.toml was not written");
        let secrets = std::fs::read_to_string(rig.secrets()).unwrap();
        assert!(secrets.contains(new.expose()) && !secrets.contains(&old));
        assert_eq!(
            std::fs::metadata(rig.secrets())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn a_variable_that_is_set_and_empty_is_no_source_and_the_secrets_file_has_the_key() {
        let rig = rig_with(
            &format!("{HEADER}api_key_env = \"FUSENET_TEST_KEY\"\n"),
            |env| env.with_var("FUSENET_TEST_KEY", ""),
        );
        let new = rig.writer.rotate_key(Key::Api).await.unwrap();
        assert_eq!(rig.key(Key::Api), new.expose());
    }

    #[tokio::test]
    async fn a_restart_reads_the_new_key() {
        let rig = rig(HEADER);
        let new = rig.writer.rotate_key(Key::Api).await.unwrap();
        let file = ConfigFile::open(&rig.path, rig.env.clone()).unwrap();
        let restarted = Live::start(&file, Redactor::new()).unwrap();
        assert_eq!(restarted.snapshot().keys.api_key(), new.expose());
    }
}

mod a_key_that_comes_from_outside_the_file {
    use super::*;

    #[tokio::test]
    async fn a_variable_that_is_set_refuses_the_rotation_and_nothing_changes() {
        let rig = rig_with(
            &format!("{HEADER}api_key_env = \"FUSENET_TEST_KEY\"\n"),
            |env| env.with_var("FUSENET_TEST_KEY", ENV_KEY),
        );
        assert_eq!(rig.key(Key::Api), ENV_KEY);
        rig.store
            .create_session([5; 32], Timestamp::now(), [0; 32])
            .await
            .unwrap();
        let before = rig.text();

        let refused = rig.writer.rotate_key(Key::Api).await;
        assert!(
            matches!(
                &refused,
                Err(ConfigWriterError::Write(WriteError::FromEnv { key: "api_key", variable }))
                    if variable == "FUSENET_TEST_KEY"
            ),
            "{refused:?}"
        );
        assert_eq!(rig.key(Key::Api), ENV_KEY, "the live key is the variable's");
        assert_eq!(rig.opens(ENV_KEY), Some(KeyLevel::Full));
        assert_eq!(rig.text(), before);
        assert!(
            !rig.secrets().exists(),
            "no key was put where the variable hides it"
        );
        assert!(
            rig.store.session([5; 32]).await.unwrap().is_some(),
            "nothing changed, so no session ended"
        );
    }

    #[tokio::test]
    async fn a_file_that_holds_the_key_refuses_it_too() {
        let rig = rig_with(&format!("{HEADER}nzb_key_file = \"nzb.key\"\n"), |env| env);
        std::fs::write(rig.dir.path().join("nzb.key"), format!("{ENV_KEY}\n")).unwrap();
        // The writer reads the file when it applies a change, so a reload makes it the key.
        rig.writer.reload().await.unwrap();
        assert_eq!(rig.key(Key::Nzb), ENV_KEY);
        let refused = rig.writer.rotate_key(Key::Nzb).await;
        assert!(
            matches!(
                &refused,
                Err(ConfigWriterError::Write(WriteError::FromFile {
                    key: "nzb_key",
                    ..
                }))
            ),
            "{refused:?}"
        );
        assert_eq!(rig.key(Key::Nzb), ENV_KEY);
    }

    #[tokio::test]
    async fn the_refusal_names_the_variable_and_never_the_key() {
        let rig = rig_with(
            &format!("{HEADER}api_key_env = \"FUSENET_TEST_KEY\"\n"),
            |env| env.with_var("FUSENET_TEST_KEY", ENV_KEY),
        );
        let error = rig.writer.rotate_key(Key::Api).await.unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(text.contains("FUSENET_TEST_KEY"), "{text}");
        assert!(!text.contains(ENV_KEY), "{text}");
    }

    #[tokio::test]
    async fn the_other_keys_of_the_same_file_still_rotate() {
        let rig = rig_with(
            &format!("{HEADER}api_key_env = \"FUSENET_TEST_KEY\"\n"),
            |env| env.with_var("FUSENET_TEST_KEY", ENV_KEY),
        );
        let old = rig.key(Key::Feed);
        let new = rig.writer.rotate_key(Key::Feed).await.unwrap();
        assert_ne!(new.expose(), old);
        assert_eq!(rig.key(Key::Api), ENV_KEY);
    }
}

mod what_a_rotation_ends_and_hides {
    use super::*;

    #[tokio::test]
    async fn every_session_ends_and_the_digest_of_the_credentials_follows() {
        for which in [Key::Api, Key::Nzb, Key::Feed] {
            let rig = rig(HEADER);
            for n in 1..=3u8 {
                rig.store
                    .create_session([n; 32], Timestamp::now(), [0; 32])
                    .await
                    .unwrap();
            }
            rig.writer.rotate_key(which).await.unwrap();
            for n in 1..=3u8 {
                assert_eq!(rig.store.session([n; 32]).await.unwrap(), None, "{which:?}");
            }
            let remembered = rig.store.meta(MetaKey::CredentialsDigest).await.unwrap();
            assert_eq!(
                remembered.as_deref(),
                Some(&rig.live.snapshot().credentials_digest()[..]),
                "{which:?}"
            );
            rig.store
                .create_session([9; 32], Timestamp::now(), [0; 32])
                .await
                .unwrap();
            assert!(rig.store.session([9; 32]).await.unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn the_new_key_is_in_the_redactors_set_before_the_writer_answers() {
        let rig = rig(HEADER);
        for which in [Key::Api, Key::Nzb, Key::Feed] {
            let new = rig.writer.rotate_key(which).await.unwrap();
            let line = format!("GET /x?foo={}&bar=z", new.expose());
            assert_eq!(
                rig.redactor.redact(&line),
                format!("GET /x?foo={MASK}&bar=z"),
                "{which:?}"
            );
        }
    }
}

mod many_rotations_at_once {
    use super::*;

    #[tokio::test]
    async fn thirty_rotations_leave_one_working_key_which_is_the_one_in_the_file() {
        let rig = rig(HEADER);
        let first = rig.key(Key::Api);
        let mut tasks = Vec::new();
        for _ in 0..30 {
            let writer = rig.writer.clone();
            tasks.push(tokio::spawn(async move {
                writer.rotate_key(Key::Api).await.unwrap()
            }));
        }
        let mut answered = Vec::new();
        for task in tasks {
            answered.push(task.await.unwrap().expose().to_owned());
        }
        let mut distinct = answered.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 30, "every rotation made a key of its own");

        let working: Vec<&String> = answered
            .iter()
            .filter(|key| rig.opens(key).is_some())
            .collect();
        assert_eq!(working.len(), 1, "one key works: {working:?}");
        assert_eq!(rig.opens(&first), None);
        let file = ConfigFile::open(&rig.path, rig.env.clone()).unwrap();
        assert_eq!(
            file.web_secret(WebSecret::ApiKey)
                .unwrap()
                .unwrap()
                .expose(),
            working[0].as_str(),
            "and it is the one the file has"
        );
        assert_eq!(rig.key(Key::Api), working[0].as_str());
    }

    #[tokio::test]
    async fn each_answer_was_the_live_key_when_it_was_made_and_the_last_is_still() {
        // Each rotation runs on the writer's thread, one at a time, so the key it answers is the
        // key of the settings at that moment: a task that rotates and then reads the live key
        // before anyone else rotates again sees its own, and no rotation answers a key that was
        // not live.
        let rig = rig(HEADER);
        for _ in 0..10 {
            let new = rig.writer.rotate_key(Key::Api).await.unwrap();
            assert_eq!(rig.key(Key::Api), new.expose());
        }
    }

    #[tokio::test]
    async fn rotations_of_different_keys_at_once_each_land() {
        let rig = rig(HEADER);
        let (a, n, f) = tokio::join!(
            rig.writer.rotate_key(Key::Api),
            rig.writer.rotate_key(Key::Nzb),
            rig.writer.rotate_key(Key::Feed),
        );
        assert_eq!(rig.key(Key::Api), a.unwrap().expose());
        assert_eq!(rig.key(Key::Nzb), n.unwrap().expose());
        assert_eq!(rig.key(Key::Feed), f.unwrap().expose());
    }
}

mod a_file_changed_behind_the_writers_back {
    use super::*;

    #[tokio::test]
    async fn refuses_a_rotation_until_it_reloads_and_changes_no_key() {
        let rig = rig(HEADER);
        let old = rig.key(Key::Api);
        let mut text = rig.text();
        text.push_str("\n# edited by hand\n");
        std::fs::write(&rig.path, text).unwrap();

        let refused = rig.writer.rotate_key(Key::Api).await;
        assert!(
            matches!(
                refused,
                Err(ConfigWriterError::Write(WriteError::Changed { .. }))
            ),
            "{refused:?}"
        );
        assert_eq!(rig.key(Key::Api), old);
        rig.writer.reload().await.unwrap();
        let new = rig.writer.rotate_key(Key::Api).await.unwrap();
        assert_eq!(rig.key(Key::Api), new.expose());
        assert!(rig.text().contains("# edited by hand"));
    }

    #[tokio::test]
    async fn a_key_the_command_line_rotated_and_a_reload_took_up_ends_the_sessions_once() {
        let rig = rig(HEADER);
        rig.store
            .create_session([4; 32], Timestamp::now(), [0; 32])
            .await
            .unwrap();
        let mut other = ConfigFile::open(&rig.path, rig.env.clone()).unwrap();
        let new = fusenet_config::generate_key().unwrap();
        other
            .store_secrets(vec![(WebSecret::ApiKey, new.clone())])
            .unwrap();
        assert_ne!(
            rig.key(Key::Api),
            new.expose(),
            "the server has not read it yet"
        );
        rig.writer.reload().await.unwrap();
        assert_eq!(rig.key(Key::Api), new.expose());
        assert_eq!(rig.store.session([4; 32]).await.unwrap(), None);
    }
}

mod which_keys_a_change_of_the_file_changed {
    use super::*;

    /// A live settings on a file with the three keys, and the file, which a test changes and
    /// applies by hand.
    fn live_on_file() -> (TempDir, ConfigFile, Live) {
        let dir = TempDir::new("keys-changed");
        let path = dir.path().join("config.toml");
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(&path, env, HEADER).unwrap();
        file.ensure_keys().unwrap();
        let live = Live::start(&file, Redactor::new()).unwrap();
        (dir, file, live)
    }

    fn new_key() -> Secret {
        fusenet_config::generate_key().unwrap()
    }

    fn changes(
        file: &mut ConfigFile,
        live: &Live,
        items: Vec<(WebSecret, Secret)>,
    ) -> (KeysChanged, bool) {
        file.store_secrets(items).unwrap();
        let applied = live.apply(file).unwrap();
        (applied.keys, applied.credentials_changed)
    }

    const NONE: KeysChanged = KeysChanged {
        full: false,
        nzb: false,
        feed: false,
    };

    #[test]
    fn an_apply_that_changes_no_key_says_none() {
        let (_dir, file, live) = live_on_file();
        let applied = live.apply(&file).unwrap();
        assert_eq!(applied.keys, NONE);
        assert!(!applied.keys.any());
        assert!(!applied.credentials_changed);
    }

    #[test]
    fn each_key_changed_is_said_once_by_the_apply_that_saw_it() {
        let (_dir, mut file, live) = live_on_file();
        for (which, want) in [
            (WebSecret::ApiKey, KeysChanged { full: true, ..NONE }),
            (WebSecret::NzbKey, KeysChanged { nzb: true, ..NONE }),
            (WebSecret::FeedKey, KeysChanged { feed: true, ..NONE }),
        ] {
            let (keys, credentials) = changes(&mut file, &live, vec![(which, new_key())]);
            assert_eq!(keys, want, "{which:?}");
            assert!(keys.any() && credentials, "{which:?}");
            let again = live.apply(&file).unwrap();
            assert_eq!(again.keys, NONE, "{which:?}: said once");
            assert!(!again.credentials_changed, "{which:?}");
        }
    }

    #[test]
    fn two_keys_changed_together_are_both_said_in_the_one_apply() {
        let (_dir, mut file, live) = live_on_file();
        let (keys, _) = changes(
            &mut file,
            &live,
            vec![
                (WebSecret::ApiKey, new_key()),
                (WebSecret::FeedKey, new_key()),
            ],
        );
        assert_eq!(
            keys,
            KeysChanged {
                full: true,
                nzb: false,
                feed: true
            }
        );
    }

    #[test]
    fn a_key_stored_with_the_value_it_has_is_no_change() {
        let (_dir, mut file, live) = live_on_file();
        let same = Secret::new(live.snapshot().keys.api_key());
        let (keys, credentials) = changes(&mut file, &live, vec![(WebSecret::ApiKey, same)]);
        assert_eq!(keys, NONE);
        assert!(!credentials);
    }

    #[test]
    fn the_password_and_the_imported_key_end_sessions_but_are_not_keys_that_apps_hold() {
        let (_dir, mut file, live) = live_on_file();
        let hash = Secret::new("pbkdf2-sha256$600000$aa$bb");
        let (keys, credentials) = changes(&mut file, &live, vec![(WebSecret::PasswordHash, hash)]);
        assert_eq!((keys, credentials), (NONE, true), "the password");
        let (keys, credentials) = changes(
            &mut file,
            &live,
            vec![(WebSecret::ProwlarrApiKey, new_key())],
        );
        assert_eq!((keys, credentials), (NONE, true), "the prowlarr key");
    }

    #[test]
    fn a_change_to_something_else_says_none() {
        let (_dir, mut file, live) = live_on_file();
        file.edit(|document| {
            document["web"]["listen"] = fusenet_config::toml_edit::value("127.0.0.1:7273");
        })
        .unwrap();
        let applied = live.apply(&file).unwrap();
        assert_eq!(applied.keys, NONE);
        assert!(!applied.credentials_changed);
    }
}
