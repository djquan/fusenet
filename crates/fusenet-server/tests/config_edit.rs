//! `config_edit::apply` on settings documents, and on a real file through the config writer: what
//! each change writes, what it leaves alone, and that a document it makes still parses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::sync::Arc;

use common::TempDir;
use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{
    ConfigFile, Env, HistoryRetention, NoDupes, Pp, Priority, Settings, WriteError,
};
use fusenet_server::config_edit::{
    CategorySet, ConfigChange, Deletable, Field, NoCount, RelativeDir, Resettable, RetentionChange,
    RetentionKind, apply,
};
use fusenet_server::config_writer::{ConfigWriter, ConfigWriterError};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{DataDirLock, Store};

fn set(name: &str) -> CategorySet {
    CategorySet {
        name: name.to_owned(),
        dir: None,
        pp: Field::Keep,
        priority: None,
        newznab: None,
    }
}

fn applied(text: &str, change: ConfigChange) -> String {
    applied_to(text, HistoryRetention::All, change).unwrap()
}

/// The document `change` makes of `text` when the file's retention is `now`.
fn applied_to(text: &str, now: HistoryRetention, change: ConfigChange) -> Result<String, NoCount> {
    let mut document: DocumentMut = text.parse().unwrap();
    apply(&mut document, now, &change)?;
    let after = document.to_string();
    Settings::parse(&after).unwrap_or_else(|error| panic!("{error}\n{after}"));
    Ok(after)
}

const FILE: &str = "\
# kept
[web]
listen = \"127.0.0.1:7272\"

# the tv one
[[category]]
name = \"tv\"   # sonarr
dir = \"tv\"
script = \"post.sh\"   # not ours to touch
pp = 2
priority = \"high\"
newznab = [5000]

[[category]]
name = \"Movies\"
";

mod relative_dir {
    use super::*;

    #[test]
    fn plain_names_joined_by_slashes_are_taken() {
        for dir in [
            "a",
            "a/b",
            "a b/c",
            "...",
            "a.b",
            ".hidden/x",
            "テレビ/シリーズ",
        ] {
            assert_eq!(RelativeDir::new(dir).unwrap().as_str(), dir, "{dir}");
        }
        let long = "n".repeat(255);
        assert!(RelativeDir::new(&long).is_some());
        assert!(RelativeDir::new(&format!("{long}/{long}")).is_some());
    }

    #[test]
    fn anything_that_could_leave_complete_dir_or_mean_another_folder_is_refused() {
        for dir in [
            "", "/", "/a", "a/", "a//b", ".", "..", "./a", "a/.", "a/./b", "../a", "a/..",
            "a/../b", "a\\b", "\\a", "C:\\a", "a\0b", "a\nb", "a\tb", "a\u{7f}b", "a\u{85}b",
        ] {
            assert!(RelativeDir::new(dir).is_none(), "{dir:?}");
        }
        assert!(RelativeDir::new(&"n".repeat(256)).is_none());
        assert!(RelativeDir::new(&format!("a/{}", "n".repeat(256))).is_none());
    }
}

#[test]
fn the_default_category_cannot_be_named_for_deletion() {
    assert!(Deletable::new("*").is_none());
    for name in ["tv", "TV", "**", "* ", ""] {
        assert!(Deletable::new(name).is_some(), "{name:?}");
    }
}

mod set_category {
    use super::*;

    #[test]
    fn a_field_in_place_keeps_its_place_and_the_comment_after_it_and_every_other_line() {
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Download),
            ..set("tv")
        });
        let after = applied(FILE, change);
        assert_eq!(after, FILE.replace("pp = 2\n", "pp = 0\n"));

        let change = ConfigChange::SetCategory(CategorySet {
            dir: Some(RelativeDir::new("series").unwrap()),
            ..set("TV")
        });
        let after = applied(FILE, change);
        assert_eq!(after, FILE.replace("dir = \"tv\"", "dir = \"series\""));
    }

    #[test]
    fn setting_what_is_there_already_changes_no_byte() {
        let change = ConfigChange::SetCategory(CategorySet {
            dir: Some(RelativeDir::new("tv").unwrap()),
            pp: Field::Set(Pp::Unpack),
            priority: Some(Priority::High),
            newznab: Some(vec![5000]),
            ..set("tv")
        });
        assert_eq!(applied(FILE, change), FILE);
    }

    #[test]
    fn a_key_that_is_not_there_is_added_after_the_others_of_its_table() {
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Repair),
            priority: Some(Priority::Low),
            newznab: Some(vec![2000, 2040]),
            dir: Some(RelativeDir::new("films").unwrap()),
            ..set("movies")
        });
        let after = applied(FILE, change);
        assert!(
            after.ends_with(
                "[[category]]\nname = \"Movies\"\ndir = \"films\"\npp = 1\npriority = \"low\"\nnewznab = [2000, 2040]\n"
            ),
            "{after}"
        );
        assert!(after.starts_with(FILE));
    }

    #[test]
    fn clear_takes_the_key_out_and_an_empty_newznab_list_takes_that_out() {
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Clear,
            newznab: Some(vec![]),
            ..set("tv")
        });
        let after = applied(FILE, change);
        assert!(
            !after.contains("pp = 2") && !after.contains("newznab"),
            "{after}"
        );
        assert!(after.contains("script = \"post.sh\"   # not ours to touch"));
        assert!(after.contains("priority = \"high\""));
        let settings = Settings::parse(&after).unwrap();
        assert_eq!(settings.categories[0].pp, None);
        assert!(settings.categories[0].newznab.is_empty());
    }

    #[test]
    fn a_new_category_is_stored_in_lower_case_and_an_old_one_keeps_the_case_it_has() {
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Unpack),
            ..set("Anime")
        });
        let after = applied(FILE, change);
        assert!(
            after.ends_with("[[category]]\nname = \"anime\"\npp = 2\n"),
            "{after}"
        );
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Unpack),
            ..set("MOVIES")
        });
        let after = applied(FILE, change);
        assert_eq!(after.matches("name = \"Movies\"").count(), 1);
        assert_eq!(after.matches("name = ").count(), 2);
    }

    #[test]
    fn a_file_with_no_category_gets_the_first_one_after_everything_else() {
        let text = "# kept\n[web]\nlisten = \"127.0.0.1:7272\"\n";
        let change = ConfigChange::SetCategory(CategorySet {
            dir: Some(RelativeDir::new("tv").unwrap()),
            ..set("tv")
        });
        let after = applied(text, change);
        assert!(after.starts_with(text));
        assert!(
            after.ends_with("[[category]]\nname = \"tv\"\ndir = \"tv\"\n"),
            "{after}"
        );
    }

    #[test]
    fn categories_written_inline_are_edited_in_place_and_an_empty_list_takes_the_first() {
        let inline = "category = [{ name = \"tv\", dir = \"tv\" }, { name = \"docs\" }]\n";
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Repair),
            ..set("docs")
        });
        let settings = Settings::parse(&applied(inline, change)).unwrap();
        let found: Vec<_> = settings
            .categories
            .iter()
            .map(|c| (c.name.as_str(), c.pp))
            .collect();
        assert_eq!(found, [("tv", None), ("docs", Some(Pp::Repair))]);

        let change = ConfigChange::SetCategory(set("new"));
        let settings = Settings::parse(&applied("category = []\n", change)).unwrap();
        assert_eq!(settings.categories[0].name, "new");
    }

    #[test]
    fn the_edit_of_a_name_the_file_refuses_is_a_document_settings_parse_refuses() {
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            " a",
            "a ",
            "a\nb",
            &"n".repeat(65),
        ] {
            let mut document: DocumentMut = FILE.parse().unwrap();
            apply(
                &mut document,
                HistoryRetention::All,
                &ConfigChange::SetCategory(set(name)),
            )
            .unwrap();
            assert!(Settings::parse(&document.to_string()).is_err(), "{name:?}");
        }
    }
}

mod delete_category {
    use super::*;

    fn delete(name: &str) -> ConfigChange {
        ConfigChange::DeleteCategory(Deletable::new(name).unwrap())
    }

    #[test]
    fn a_category_goes_with_its_table_and_nothing_else_does() {
        let after = applied(FILE, delete("MOVIES"));
        assert_eq!(
            after,
            FILE.replace("\n[[category]]\nname = \"Movies\"\n", "")
        );
        let after = applied(FILE, delete("tv"));
        assert!(!after.contains("the tv one") && !after.contains("post.sh"));
        assert!(after.starts_with("# kept\n[web]\nlisten = \"127.0.0.1:7272\"\n"));
        assert_eq!(Settings::parse(&after).unwrap().categories.len(), 1);
    }

    #[test]
    fn deleting_every_category_leaves_a_file_with_none() {
        let once = applied(FILE, delete("tv"));
        let twice = applied(&once, delete("movies"));
        assert!(Settings::parse(&twice).unwrap().categories.is_empty());
        assert!(twice.contains("[web]"));
    }

    #[test]
    fn a_category_that_is_not_there_and_a_file_with_no_categories_are_left_alone() {
        assert_eq!(applied(FILE, delete("nope")), FILE);
        let text = "[web]\nlisten = \"127.0.0.1:7272\"\n";
        assert_eq!(applied(text, delete("tv")), text);
    }

    #[test]
    fn a_category_written_inline_is_deleted_too() {
        let inline = "category = [{ name = \"tv\" }, { name = \"docs\" }]\n";
        let settings = Settings::parse(&applied(inline, delete("TV"))).unwrap();
        let names: Vec<_> = settings
            .categories
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["docs"]);
    }
}

const DOWNLOADS: &str = "\
# kept
[downloads]
complete_dir = \"/c\"   # the big disk
# how long
history_retention = \"days:30\"   # a month
no_dupes = \"pause\"
";

mod downloads {
    use super::*;

    fn downloads_of(text: &str) -> fusenet_config::Downloads {
        Settings::parse(text).unwrap().downloads
    }

    #[test]
    fn a_key_in_place_keeps_its_comment_and_a_key_that_is_not_there_is_added_to_the_table() {
        let after = applied(DOWNLOADS, ConfigChange::SetNoDupes(NoDupes::Fail));
        assert_eq!(after, DOWNLOADS.replace("\"pause\"", "\"fail\""));
        let after = applied(DOWNLOADS, ConfigChange::SetDefaultPp(Pp::Repair));
        assert_eq!(after, format!("{DOWNLOADS}default_pp = 1\n"));
        assert_eq!(downloads_of(&after).default_pp, Pp::Repair);
    }

    #[test]
    fn a_table_that_is_not_there_is_made_after_everything_else() {
        let text = "# kept\n[web]\nlisten = \"127.0.0.1:7272\"\n";
        let after = applied(text, ConfigChange::SetNoDupes(NoDupes::Tag));
        assert!(after.starts_with(text));
        assert!(
            after.ends_with("[downloads]\nno_dupes = \"tag\"\n"),
            "{after}"
        );
    }

    #[test]
    fn setting_what_is_there_already_changes_no_byte() {
        for change in [
            ConfigChange::SetNoDupes(NoDupes::Pause),
            ConfigChange::SetRetention(RetentionChange::Whole(HistoryRetention::Days(30))),
            ConfigChange::SetRetention(RetentionChange::Count(30)),
            ConfigChange::SetRetention(RetentionChange::Kind(RetentionKind::Days)),
            ConfigChange::SetDownloadFree(None),
            ConfigChange::SetBandwidthMax(None),
        ] {
            let now = HistoryRetention::Days(30);
            assert_eq!(
                applied_to(DOWNLOADS, now, change.clone()).unwrap(),
                DOWNLOADS,
                "{change:?}"
            );
        }
    }

    #[test]
    fn sizes_and_rates_are_written_as_whole_bytes_and_none_takes_the_key_out() {
        let size = fusenet_config::parse_size("10GiB").unwrap();
        let rate = fusenet_config::parse_rate("50MB/s").unwrap();
        let after = applied(DOWNLOADS, ConfigChange::SetDownloadFree(Some(size)));
        assert!(
            after.ends_with("download_free = \"10737418240\"\n"),
            "{after}"
        );
        let after = applied(&after, ConfigChange::SetBandwidthMax(Some(rate)));
        assert!(after.ends_with("bandwidth_max = \"50000000\"\n"), "{after}");
        let settings = downloads_of(&after);
        assert_eq!(settings.download_free, Some(size));
        assert_eq!(settings.bandwidth_max, Some(rate));
        let after = applied(&after, ConfigChange::SetDownloadFree(None));
        let after = applied(&after, ConfigChange::SetBandwidthMax(None));
        assert_eq!(after, DOWNLOADS);
    }

    #[test]
    fn taking_a_key_out_of_a_file_with_no_downloads_table_makes_none() {
        let text = "[web]\nlisten = \"127.0.0.1:7272\"\n";
        assert_eq!(applied(text, ConfigChange::SetDownloadFree(None)), text);
    }

    #[test]
    fn a_retention_is_the_kind_and_the_count_the_file_has_and_all_has_no_count() {
        use HistoryRetention::{All, Days, Number};
        let text = |now: HistoryRetention| match now {
            All => "[downloads]\nhistory_retention = \"all\"\n".to_owned(),
            Days(n) => format!("[downloads]\nhistory_retention = \"days:{n}\"\n"),
            Number(n) => format!("[downloads]\nhistory_retention = \"number:{n}\"\n"),
        };
        let kind = |kind| ConfigChange::SetRetention(RetentionChange::Kind(kind));
        let count = |n| ConfigChange::SetRetention(RetentionChange::Count(n));
        let whole = |r| ConfigChange::SetRetention(RetentionChange::Whole(r));
        for (now, change, then) in [
            (Days(30), kind(RetentionKind::All), Ok(All)),
            (Number(5), kind(RetentionKind::All), Ok(All)),
            (All, kind(RetentionKind::All), Ok(All)),
            (Days(30), kind(RetentionKind::Number), Ok(Number(30))),
            (Number(5), kind(RetentionKind::Days), Ok(Days(5))),
            (Days(30), kind(RetentionKind::Days), Ok(Days(30))),
            (Days(30), count(7), Ok(Days(7))),
            (Number(5), count(7), Ok(Number(7))),
            (All, whole(Days(12)), Ok(Days(12))),
            (Days(30), whole(Number(500)), Ok(Number(500))),
            (Number(5), whole(Days(1)), Ok(Days(1))),
            (All, kind(RetentionKind::Days), Err(NoCount)),
            (All, kind(RetentionKind::Number), Err(NoCount)),
            (All, count(7), Err(NoCount)),
        ] {
            let before = text(now);
            let after = applied_to(&before, now, change.clone());
            match then {
                Ok(retention) => {
                    let after = after.unwrap();
                    assert_eq!(
                        downloads_of(&after).history_retention,
                        retention,
                        "{now:?} {change:?}"
                    );
                }
                Err(NoCount) => {
                    assert_eq!(after, Err(NoCount), "{now:?} {change:?}");
                }
            }
        }
    }

    #[test]
    fn a_change_that_is_refused_leaves_the_document_as_it_was() {
        let mut document: DocumentMut = "[downloads]\nhistory_retention = \"all\"\n"
            .parse()
            .unwrap();
        let before = document.to_string();
        let change = ConfigChange::SetRetention(RetentionChange::Count(7));
        assert_eq!(
            apply(&mut document, HistoryRetention::All, &change),
            Err(NoCount)
        );
        assert_eq!(document.to_string(), before);
    }

    #[test]
    fn the_downloads_table_written_dotted_or_inline_is_edited_where_it_is() {
        let dotted = "downloads.no_dupes = \"pause\"\n";
        let after = applied(dotted, ConfigChange::SetNoDupes(NoDupes::Discard));
        assert_eq!(after, "downloads.no_dupes = \"discard\"\n");
        let inline = "downloads = { no_dupes = \"pause\" }\n";
        let after = applied(inline, ConfigChange::SetDefaultPp(Pp::Download));
        let settings = downloads_of(&after);
        assert_eq!(
            (settings.no_dupes, settings.default_pp),
            (NoDupes::Pause, Pp::Download)
        );
    }
}

mod reset {
    use super::*;

    /// Every setting a reset takes out, with a comment above one of them and after two, and
    /// settings of the table that a reset must leave.
    const FILE: &str = "\
# kept
work_dir = \"/w\"

[web]
listen = \"127.0.0.1:7272\"   # where

# where finished jobs go
[downloads]
complete_dir = \"/c\"   # the big disk
# how long
history_retention = \"days:30\"   # a month
no_dupes = \"pause\"   # the arrs
download_free = \"1073741824\"
bandwidth_max = \"100000000\"   # the line
default_pp = 1
watch_dir = \"/watch\"

[[category]]
name = \"tv\"
pp = 2
";

    fn reset(keys: &[Resettable]) -> ConfigChange {
        ConfigChange::Reset(keys.to_vec())
    }

    fn after(text: &str, keys: &[Resettable]) -> String {
        applied_to(text, HistoryRetention::Days(30), reset(keys)).unwrap()
    }

    const EACH: [(Resettable, &str); 5] = [
        (Resettable::NoDupes, "no_dupes = \"pause\"   # the arrs\n"),
        (
            Resettable::HistoryRetention,
            "# how long\nhistory_retention = \"days:30\"   # a month\n",
        ),
        (Resettable::DownloadFree, "download_free = \"1073741824\"\n"),
        (
            Resettable::BandwidthMax,
            "bandwidth_max = \"100000000\"   # the line\n",
        ),
        (Resettable::DefaultPp, "default_pp = 1\n"),
    ];

    #[test]
    fn a_reset_takes_the_key_its_comment_above_and_the_comment_after_it_and_no_other_line() {
        for (key, gone) in EACH {
            assert!(FILE.contains(gone), "{key:?}");
            assert_eq!(after(FILE, &[key]), FILE.replacen(gone, "", 1), "{key:?}");
        }
    }

    #[test]
    fn the_settings_that_are_reset_are_what_a_file_that_does_not_say_has() {
        let all: Vec<Resettable> = EACH.iter().map(|(key, _)| *key).collect();
        let text = after(FILE, &all);
        let (now, default) = (downloads_of(&text), downloads_of(""));
        assert_eq!(
            (
                now.no_dupes,
                now.history_retention,
                now.download_free,
                now.bandwidth_max,
                now.default_pp
            ),
            (
                default.no_dupes,
                default.history_retention,
                default.download_free,
                default.bandwidth_max,
                default.default_pp
            )
        );
        assert_ne!(downloads_of(FILE).no_dupes, default.no_dupes);
        assert_ne!(
            downloads_of(FILE).history_retention,
            default.history_retention
        );
        assert_ne!(downloads_of(FILE).default_pp, default.default_pp);
        assert_eq!(now.complete_dir, downloads_of(FILE).complete_dir);
        assert_eq!(now.watch_dir, downloads_of(FILE).watch_dir);
        for line in [
            "# kept\n",
            "listen = \"127.0.0.1:7272\"   # where\n",
            "# where finished jobs go\n[downloads]\n",
            "complete_dir = \"/c\"   # the big disk\n",
            "watch_dir = \"/watch\"\n",
            "[[category]]\nname = \"tv\"\npp = 2\n",
        ] {
            assert!(text.contains(line), "{line:?} is not in\n{text}");
        }
    }

    fn downloads_of(text: &str) -> fusenet_config::Downloads {
        Settings::parse(text).unwrap().downloads
    }

    #[test]
    fn a_key_that_is_not_there_and_a_list_with_nothing_in_it_change_no_byte() {
        let bare = "# kept\n[downloads]\ncomplete_dir = \"/c\"   # the big disk\n";
        for (key, _) in EACH {
            assert_eq!(after(bare, &[key]), bare, "{key:?}");
        }
        let all: Vec<Resettable> = EACH.iter().map(|(key, _)| *key).collect();
        assert_eq!(after(bare, &all), bare);
        assert_eq!(after(FILE, &[]), FILE);
    }

    #[test]
    fn a_file_with_no_downloads_table_gets_none_and_loses_nothing() {
        let text = "# kept\n[web]\nlisten = \"127.0.0.1:7272\"\n";
        let all: Vec<Resettable> = EACH.iter().map(|(key, _)| *key).collect();
        assert_eq!(after(text, &all), text);
        assert_eq!(after("", &all), "");
    }

    #[test]
    fn resetting_twice_and_naming_a_key_twice_is_one_reset() {
        let once = after(FILE, &[Resettable::NoDupes]);
        assert_eq!(after(&once, &[Resettable::NoDupes]), once);
        assert_eq!(
            after(
                FILE,
                &[
                    Resettable::NoDupes,
                    Resettable::DefaultPp,
                    Resettable::NoDupes
                ]
            ),
            after(FILE, &[Resettable::DefaultPp, Resettable::NoDupes])
        );
    }

    #[test]
    fn the_order_of_a_reset_does_not_matter() {
        let all: Vec<Resettable> = EACH.iter().map(|(key, _)| *key).collect();
        let mut backwards = all.clone();
        backwards.reverse();
        assert_eq!(after(FILE, &all), after(FILE, &backwards));
    }

    #[test]
    fn the_downloads_table_written_dotted_or_inline_is_reset_where_it_is() {
        let dotted =
            "downloads.no_dupes = \"pause\"   # the arrs\ndownloads.complete_dir = \"/c\"\n";
        assert_eq!(
            after(dotted, &[Resettable::NoDupes]),
            "downloads.complete_dir = \"/c\"\n"
        );
        let inline =
            "downloads = { complete_dir = \"/c\", no_dupes = \"pause\", default_pp = 0 }\n";
        let text = after(inline, &[Resettable::NoDupes, Resettable::DefaultPp]);
        let settings = downloads_of(&text);
        assert_eq!(settings.complete_dir, downloads_of(inline).complete_dir);
        assert_eq!(settings.no_dupes, downloads_of("").no_dupes);
        assert_eq!(settings.default_pp, downloads_of("").default_pp);
        assert!(
            !text.contains("no_dupes") && !text.contains("default_pp"),
            "{text}"
        );
        let only = "downloads = { no_dupes = \"pause\" }\n";
        assert_eq!(
            downloads_of(&after(only, &[Resettable::NoDupes])).no_dupes,
            downloads_of("").no_dupes
        );
    }

    #[test]
    fn the_retention_is_all_once_its_one_key_is_out_whatever_it_held() {
        for held in ["days:30", "number:500", "all"] {
            let text = format!("[downloads]\nhistory_retention = \"{held}\"\n");
            let reset = applied_to(
                &text,
                HistoryRetention::Days(30),
                reset(&[Resettable::HistoryRetention]),
            )
            .unwrap();
            assert_eq!(reset, "[downloads]\n");
            assert_eq!(
                downloads_of(&reset).history_retention,
                HistoryRetention::All
            );
        }
    }

    #[test]
    fn a_reset_is_not_a_change_that_can_be_refused() {
        let mut document: DocumentMut = FILE.parse().unwrap();
        let all: Vec<Resettable> = EACH.iter().map(|(key, _)| *key).collect();
        assert_eq!(
            apply(&mut document, HistoryRetention::All, &reset(&all)),
            Ok(())
        );
    }
}

mod on_a_real_file {
    use super::*;

    struct Rig {
        dir: TempDir,
        writer: ConfigWriter,
        live: Arc<Live>,
    }

    fn rig(text: &str) -> Rig {
        let dir = TempDir::new("config-edit");
        let path = dir.path().join("config.toml");
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(&path, env, text).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let writer = ConfigWriter::spawn(file, Arc::clone(&live), store).unwrap();
        Rig { dir, writer, live }
    }

    fn text(rig: &Rig) -> String {
        std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap()
    }

    async fn edit(rig: &Rig, change: ConfigChange) -> Result<(), ConfigWriterError> {
        rig.writer
            .edit(move |document| apply(document, HistoryRetention::All, &change).unwrap())
            .await
    }

    #[tokio::test]
    async fn a_change_is_live_when_the_writer_answers() {
        let rig = rig(FILE);
        let change = ConfigChange::SetCategory(CategorySet {
            pp: Field::Set(Pp::Repair),
            priority: Some(Priority::Force),
            ..set("tv")
        });
        edit(&rig, change).await.unwrap();
        let live = rig.live.snapshot();
        let tv = &live.settings.categories[0];
        assert_eq!((tv.pp, tv.priority), (Some(Pp::Repair), Priority::Force));
        edit(
            &rig,
            ConfigChange::DeleteCategory(Deletable::new("tv").unwrap()),
        )
        .await
        .unwrap();
        let names: Vec<_> = rig
            .live
            .snapshot()
            .settings
            .categories
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, ["Movies"]);
    }

    #[tokio::test]
    async fn a_change_the_file_refuses_is_refused_whole_and_the_file_and_the_live_settings_stay() {
        let rig = rig(FILE);
        let before = text(&rig);
        for change in [
            ConfigChange::SetCategory(CategorySet {
                pp: Field::Set(Pp::Repair),
                ..set(&"n".repeat(65))
            }),
            ConfigChange::SetCategory(CategorySet {
                newznab: Some(vec![5]),
                ..set("tv")
            }),
            ConfigChange::SetCategory(CategorySet {
                newznab: Some(vec![5000, 1_000_000]),
                pp: Field::Set(Pp::Repair),
                ..set("tv")
            }),
        ] {
            let refused = edit(&rig, change).await;
            assert!(
                matches!(
                    refused,
                    Err(ConfigWriterError::Write(WriteError::Invalid(_)))
                ),
                "{refused:?}"
            );
            assert_eq!(text(&rig), before);
        }
        let live = rig.live.snapshot();
        assert_eq!(live.settings.categories[0].pp, Some(Pp::Unpack));
        assert_eq!(live.settings.categories[0].newznab, [5000]);
    }

    #[tokio::test]
    async fn a_reset_is_live_when_the_writer_answers_and_one_that_finds_nothing_writes_nothing() {
        use std::os::unix::fs::MetadataExt;
        let rig = rig(
            "[downloads]\nno_dupes = \"fail\"   # the arrs\ndefault_pp = 0\nhistory_retention = \"number:5\"\n",
        );
        let live = rig.live.snapshot();
        assert_eq!(live.settings.downloads.no_dupes, NoDupes::Fail);
        edit(
            &rig,
            ConfigChange::Reset(vec![Resettable::NoDupes, Resettable::DefaultPp]),
        )
        .await
        .unwrap();
        let live = rig.live.snapshot();
        assert_eq!(live.settings.downloads.no_dupes, NoDupes::default());
        assert_eq!(live.settings.downloads.default_pp, Pp::UnpackDelete);
        assert_eq!(
            live.settings.downloads.history_retention,
            HistoryRetention::Number(5)
        );
        assert!(text(&rig).contains("history_retention = \"number:5\""));
        assert!(!text(&rig).contains("no_dupes"));

        let path = rig.dir.path().join("config.toml");
        let before = (std::fs::metadata(&path).unwrap(), text(&rig));
        edit(
            &rig,
            ConfigChange::Reset(vec![Resettable::NoDupes, Resettable::DownloadFree]),
        )
        .await
        .unwrap();
        let now = std::fs::metadata(&path).unwrap();
        assert_eq!(text(&rig), before.1);
        assert_eq!(
            (now.ino(), now.mtime(), now.mtime_nsec()),
            (before.0.ino(), before.0.mtime(), before.0.mtime_nsec()),
            "nothing was written"
        );
    }

    #[tokio::test]
    async fn thirty_two_changes_of_different_categories_all_land() {
        let rig = rig(FILE);
        let mut tasks = Vec::new();
        for n in 0..32 {
            let writer = rig.writer.clone();
            tasks.push(tokio::spawn(async move {
                let change = ConfigChange::SetCategory(CategorySet {
                    pp: Field::Set(Pp::from_number(n % 4).unwrap()),
                    ..set(&format!("c{n}"))
                });
                writer
                    .edit(move |document| apply(document, HistoryRetention::All, &change).unwrap())
                    .await
            }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        let live = rig.live.snapshot();
        assert_eq!(live.settings.categories.len(), 34);
        assert!(text(&rig).starts_with("# kept\n"));
    }
}
