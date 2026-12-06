//! What an `[[app]]` is synced from, as the live settings say it: the keys of the apps wherever
//! their sources put them, and, with each apply, whether anything an app holds changed, which is
//! what makes the syncer look at the apps again (HP15: a key, an app or an indexer changes, the
//! apps follow). The rest of the file changes nothing there.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use common::TempDir;
use fusenet_config::toml_edit::{DocumentMut, value};
use fusenet_config::{ConfigFile, Env, Secret, WebSecret};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;

const FILE: &str = "[web]\nlisten = \"127.0.0.1:7272\"\n\n\
    [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n\
    [[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"http://indexer.test\"\npriority = 25\n\n\
    [[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key = \"inline-app-key\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n\n\
    [[app]]\nname = \"radarr\"\nkind = \"radarr\"\nurl = \"http://radarr:7878\"\napi_key_env = \"RADARR_KEY_FOR_TEST\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"movies\"\n\n\
    [[app]]\nname = \"lidarr\"\nkind = \"lidarr\"\nurl = \"http://lidarr:8686\"\napi_key_env = \"LIDARR_KEY_NOT_SET\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"music\"\n";

fn rig() -> (TempDir, ConfigFile, Live) {
    let dir = TempDir::new("app-inputs");
    let path = dir.path().join("config.toml");
    let env = Env::fixed(Some(dir.path().to_owned()), None, None)
        .with_var("RADARR_KEY_FOR_TEST", "env-app-key");
    let mut file = ConfigFile::create(&path, env, FILE).unwrap();
    file.ensure_keys().unwrap();
    let live = Live::start(&file, Redactor::new()).unwrap();
    (dir, file, live)
}

fn apps_changed_by(change: impl FnOnce(&mut DocumentMut)) -> bool {
    let (_dir, mut file, live) = rig();
    file.edit(change).unwrap();
    live.apply(&file).unwrap().apps
}

#[test]
fn the_key_of_each_app_is_read_from_where_its_source_puts_it_and_an_app_with_none_has_none() {
    let (_dir, _file, live) = rig();
    let snapshot = live.snapshot();
    assert_eq!(
        snapshot.app_keys.get("sonarr").map(Secret::expose),
        Some("inline-app-key")
    );
    assert_eq!(
        snapshot.app_keys.get("radarr").map(Secret::expose),
        Some("env-app-key"),
        "an environment variable"
    );
    assert!(
        !snapshot.app_keys.contains_key("lidarr"),
        "a variable that is not set gives no key"
    );
    assert_eq!(snapshot.app_inputs.len(), 3, "one digest for each app");
}

#[test]
fn an_apply_that_changes_nothing_says_the_apps_did_not_change() {
    let (_dir, file, live) = rig();
    assert!(!live.apply(&file).unwrap().apps);
}

#[test]
fn a_new_full_key_or_feed_key_changes_what_the_apps_hold_and_the_nzb_key_does_not() {
    for (which, want) in [
        (WebSecret::ApiKey, true),
        (WebSecret::FeedKey, true),
        (WebSecret::NzbKey, false),
        (WebSecret::ProwlarrApiKey, false),
    ] {
        let (_dir, mut file, live) = rig();
        file.store_secrets(vec![(which, fusenet_config::generate_key().unwrap())])
            .unwrap();
        assert_eq!(live.apply(&file).unwrap().apps, want, "{which:?}");
    }
}

#[test]
fn an_app_added_removed_or_edited_changes_what_the_apps_hold() {
    assert!(apps_changed_by(|document| {
        let apps = document["app"].as_array_of_tables_mut().unwrap();
        apps.get_mut(0).unwrap()["url"] = value("http://moved:8989");
    }));
    assert!(apps_changed_by(|document| {
        let apps = document["app"].as_array_of_tables_mut().unwrap();
        apps.get_mut(0).unwrap()["api_key"] = value("another-key");
    }));
    assert!(apps_changed_by(|document| {
        let apps = document["app"].as_array_of_tables_mut().unwrap();
        apps.get_mut(0).unwrap()["category"] = value("shows");
    }));
    assert!(apps_changed_by(|document| {
        let apps = document["app"].as_array_of_tables_mut().unwrap();
        apps.get_mut(0).unwrap()["sync"] = value("off");
    }));
    assert!(apps_changed_by(|document| {
        document["app"].as_array_of_tables_mut().unwrap().remove(2);
    }));
}

#[test]
fn an_indexer_s_number_name_state_or_priority_changes_what_the_apps_hold_and_its_upstream_does_not()
{
    for (key, new) in [
        ("name", value("Renamed")),
        ("enabled", value(false)),
        ("priority", value(30)),
    ] {
        assert!(
            apps_changed_by(|document| {
                let indexers = document["indexer"].as_array_of_tables_mut().unwrap();
                indexers.get_mut(0).unwrap()[key] = new;
            }),
            "{key}"
        );
    }
    for (key, new) in [
        ("url", value("http://elsewhere.test")),
        ("timeout", value("30s")),
        ("allow_private", value(true)),
    ] {
        assert!(
            !apps_changed_by(|document| {
                let indexers = document["indexer"].as_array_of_tables_mut().unwrap();
                indexers.get_mut(0).unwrap()[key] = new;
            }),
            "{key}"
        );
    }
}

#[test]
fn a_category_a_setting_and_a_server_change_nothing_the_apps_hold() {
    assert!(!apps_changed_by(|document| {
        let categories = document["category"].as_array_of_tables_mut().unwrap();
        categories.get_mut(0).unwrap()["newznab"] = value(fusenet_config::toml_edit::Array::new());
    }));
    assert!(!apps_changed_by(|document| {
        document["web"]["listen"] = value("127.0.0.1:7273");
    }));
}
