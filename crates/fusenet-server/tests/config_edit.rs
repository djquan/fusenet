//! `config_edit::apply` on settings documents, and on a real file through the config writer: what
//! each change writes, what it leaves alone, and that a document it makes still parses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::TempDir;
use fusenet_config::toml_edit::DocumentMut;
use fusenet_config::{ConfigFile, Env, Pp, Priority, Settings, WriteError};
use fusenet_server::config_edit::{
    CategorySet, ConfigChange, Deletable, Field, RelativeDir, apply,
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
    let mut document: DocumentMut = text.parse().unwrap();
    apply(&mut document, &change);
    let after = document.to_string();
    Settings::parse(&after).unwrap_or_else(|error| panic!("{error}\n{after}"));
    after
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
            apply(&mut document, &ConfigChange::SetCategory(set(name)));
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
            .edit(move |document| apply(document, &change))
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
                writer.edit(move |document| apply(document, &change)).await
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
