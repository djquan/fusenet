//! Choosing the series category, whose folder is the library: what is written to the file, and
//! what is refused without writing anything.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::series_kit;

use fusenet_server::series::SeriesError;
use series_kit::{OFFICE, Rig, office};

const CATEGORIES: &str =
    "\n[[category]]\nname = \"*\"\n\n[[category]]\nname = \"TV\"\ndir = \"tv\"\n";

async fn rig() -> Rig {
    let rig = Rig::with_settings(Vec::new(), CATEGORIES).await;
    rig.tvmaze.set_shows(vec![office(rig.now())]);
    rig
}

fn category_of(rig: &Rig) -> (String, String) {
    (
        rig.on_disk().series.category,
        rig.live.snapshot().settings.series.category.clone(),
    )
}

#[tokio::test]
async fn a_category_of_the_file_is_written_as_the_file_spells_it_and_is_live_at_once() {
    let rig = rig().await;
    assert_eq!(category_of(&rig), ("series".into(), "series".into()));
    rig.series.set_category(" tv ").await.unwrap();
    assert_eq!(category_of(&rig), ("TV".into(), "TV".into()));
    let complete = rig.live.snapshot().dirs.complete.clone();
    assert_eq!(rig.series.library().root(), complete.join("tv"));
    let text = std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap();
    assert!(
        text.contains("metadata_url"),
        "what the file had stays: {text}"
    );

    rig.add_all(OFFICE).await;
    let names: Vec<String> = rig
        .on_disk()
        .categories
        .into_iter()
        .map(|category| category.name)
        .collect();
    assert_eq!(names, ["*", "TV"], "no category is made for a show");
}

#[tokio::test]
async fn a_name_that_is_no_category_or_the_default_one_is_refused_and_nothing_is_written() {
    let rig = rig().await;
    let before = std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap();
    for name in ["movies", "*", "", "series"] {
        assert!(
            matches!(
                rig.series.set_category(name).await,
                Err(SeriesError::NoCategory)
            ),
            "{name:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(rig.dir.path().join("config.toml")).unwrap(),
        before
    );
    assert_eq!(category_of(&rig), ("series".into(), "series".into()));
}
