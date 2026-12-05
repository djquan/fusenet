//! What an add asks for, resolved against the settings (plan HP13, HP4's layout and the M3
//! deliverables): the category, where its jobs go, the priority and the post-processing level.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use fusenet_config::Settings;
use fusenet_server::add::Wanted;
use fusenet_server::add::choice::{category, choose, output_dir_of};
use fusenet_server::domain::{CategoryName, Pp, Priority};

const COMPLETE: &str = "/data/complete";

fn settings(extra: &str) -> Settings {
    Settings::parse(&format!(
        "{extra}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n\
         [[category]]\nname = \"Movies\"\ndir = \"films\"\n\n\
         [[category]]\nname = \"music\"\ndir = \"/music\"\n"
    ))
    .unwrap()
}

fn wanted(cat: Option<&str>) -> Wanted {
    Wanted {
        cat: cat.map(str::to_owned),
        ..Wanted::default()
    }
}

fn choice(settings: &Settings, wanted: &Wanted) -> (String, std::path::PathBuf) {
    let chosen = choose(settings, Path::new(COMPLETE), wanted, None);
    (chosen.category.to_string(), chosen.output_dir)
}

#[test]
fn a_category_names_its_folder_below_the_complete_folder() {
    let settings = settings("");
    assert_eq!(
        choice(&settings, &wanted(Some("tv"))),
        ("tv".to_owned(), "/data/complete/tv".into())
    );
    assert_eq!(
        choice(&settings, &wanted(Some("Movies"))),
        ("Movies".to_owned(), "/data/complete/films".into())
    );
}

#[test]
fn an_absolute_dir_is_itself_and_the_default_category_is_no_subfolder() {
    let settings = settings("");
    assert_eq!(
        choice(&settings, &wanted(Some("music"))).1,
        Path::new("/music")
    );
    let flat = choice(&settings, &wanted(None)).1;
    assert_eq!(flat, Path::new(COMPLETE));
    assert_eq!(flat.to_str().unwrap(), COMPLETE, "no trailing separator");
}

#[test]
fn a_category_is_matched_without_regard_to_case_and_kept_as_the_settings_spell_it() {
    let settings = settings("");
    for cat in ["MOVIES", "movies", "Movies", " movies "] {
        assert_eq!(
            choice(&settings, &wanted(Some(cat))),
            ("Movies".to_owned(), "/data/complete/films".into()),
            "{cat:?}"
        );
    }
}

#[test]
fn an_unknown_or_empty_category_is_the_default_one_and_not_an_error() {
    let settings = settings("");
    for cat in [
        None,
        Some(""),
        Some("  "),
        Some("*"),
        Some("nosuchcat"),
        Some("tv2"),
    ] {
        assert_eq!(
            choice(&settings, &wanted(cat)),
            ("*".to_owned(), COMPLETE.into()),
            "{cat:?}"
        );
    }
}

#[test]
fn the_default_category_has_the_folder_its_own_entry_says() {
    let settings = Settings::parse("[[category]]\nname = \"*\"\ndir = \"misc\"\n").unwrap();
    assert_eq!(
        choice(&settings, &wanted(Some("nosuchcat"))),
        ("*".to_owned(), "/data/complete/misc".into())
    );
}

#[test]
fn the_category_of_the_nzb_picks_when_the_client_named_none() {
    let settings = settings("");
    let by_nzb = |cat: Option<&str>, nzb: Option<&str>| {
        let chosen = choose(&settings, Path::new(COMPLETE), &wanted(cat), nzb);
        chosen.category.to_string()
    };
    assert_eq!(by_nzb(None, Some("tv")), "tv");
    assert_eq!(by_nzb(Some(""), Some("movies")), "Movies");
    assert_eq!(by_nzb(Some("music"), Some("tv")), "music");
    assert_eq!(by_nzb(None, Some("nosuchcat")), "*");
    assert_eq!(by_nzb(Some("nosuchcat"), Some("tv")), "*");
    assert_eq!(by_nzb(None, None), "*");
}

#[test]
fn a_job_that_has_a_category_goes_where_it_goes_now() {
    let settings = settings("");
    let tv = CategoryName::new("tv").unwrap();
    assert_eq!(
        output_dir_of(&settings, Path::new(COMPLETE), &tv),
        Path::new("/data/complete/tv")
    );
    assert_eq!(
        output_dir_of(&settings, Path::new(COMPLETE), &CategoryName::none()),
        Path::new(COMPLETE)
    );
    let gone = CategoryName::new("deleted").unwrap();
    assert_eq!(
        output_dir_of(&settings, Path::new(COMPLETE), &gone),
        Path::new(COMPLETE)
    );
    assert_eq!(category(&settings, Some("tv")).0, tv);
}

#[test]
fn a_priority_is_normal_unless_a_client_names_one_of_the_four_or_pauses_the_job() {
    let settings = settings("");
    let priority = |number: Option<i64>| {
        let chosen = choose(
            &settings,
            Path::new(COMPLETE),
            &Wanted {
                priority: number,
                ..Wanted::default()
            },
            None,
        );
        (chosen.priority, chosen.paused)
    };
    for (number, expected) in [
        (None, (Priority::Normal, false)),
        (Some(-100), (Priority::Normal, false)),
        (Some(-2), (Priority::Normal, true)),
        (Some(-1), (Priority::Low, false)),
        (Some(0), (Priority::Normal, false)),
        (Some(1), (Priority::High, false)),
        (Some(2), (Priority::Force, false)),
        (Some(3), (Priority::Normal, false)),
        (Some(-3), (Priority::Normal, false)),
        (Some(-4), (Priority::Normal, false)),
        (Some(i64::MAX), (Priority::Normal, false)),
        (Some(i64::MIN), (Priority::Normal, false)),
    ] {
        assert_eq!(priority(number), expected, "{number:?}");
    }
}

/// A star category that says low and `pp` 1, a category that says high and 2, one that says
/// nothing, one that only says force, and one that says normal and 0 against the star's low.
const INHERITING: &str = "\
    [downloads]\ndefault_pp = 3\n\n\
    [[category]]\nname = \"*\"\npp = 1\npriority = \"low\"\n\n\
    [[category]]\nname = \"tv\"\ndir = \"tv\"\npp = 2\npriority = \"high\"\n\n\
    [[category]]\nname = \"plain\"\ndir = \"plain\"\n\n\
    [[category]]\nname = \"music\"\ndir = \"music\"\npriority = \"force\"\n\n\
    [[category]]\nname = \"docs\"\ndir = \"docs\"\npp = 0\npriority = \"normal\"\n";

fn resolved(
    settings: &Settings,
    cat: Option<&str>,
    priority: Option<i64>,
    pp: Option<i64>,
) -> (Pp, Priority, bool) {
    let wanted = Wanted {
        cat: cat.map(str::to_owned),
        priority,
        pp,
        ..Wanted::default()
    };
    let chosen = choose(settings, Path::new(COMPLETE), &wanted, None);
    (chosen.pp, chosen.priority, chosen.paused)
}

#[test]
fn a_job_takes_the_pp_and_priority_of_its_category_then_of_the_star_category() {
    let settings = Settings::parse(INHERITING).unwrap();
    for (cat, expected) in [
        (Some("tv"), (Pp::Unpack, Priority::High)),
        (Some("TV"), (Pp::Unpack, Priority::High)),
        (Some("plain"), (Pp::Repair, Priority::Low)),
        (Some("music"), (Pp::Repair, Priority::Force)),
        (Some("docs"), (Pp::Download, Priority::Normal)),
        (None, (Pp::Repair, Priority::Low)),
        (Some("*"), (Pp::Repair, Priority::Low)),
        (Some("nosuchcat"), (Pp::Repair, Priority::Low)),
    ] {
        for priority in [None, Some(-100)] {
            let (pp, priority, paused) = resolved(&settings, cat, priority, None);
            assert_eq!((pp, priority), expected, "{cat:?}");
            assert!(!paused);
        }
    }
}

#[test]
fn what_a_client_sends_wins_over_every_category() {
    let settings = Settings::parse(INHERITING).unwrap();
    assert_eq!(
        resolved(&settings, Some("tv"), Some(0), Some(0)),
        (Pp::Download, Priority::Normal, false)
    );
    assert_eq!(
        resolved(&settings, Some("docs"), Some(2), Some(3)),
        (Pp::UnpackDelete, Priority::Force, false)
    );
    assert_eq!(
        resolved(&settings, None, Some(-1), Some(2)),
        (Pp::Unpack, Priority::Low, false)
    );
    // A number that is no priority is Normal and does not ask the category, and a pp that is no
    // pp is none, which does.
    assert_eq!(
        resolved(&settings, Some("tv"), Some(9), Some(9)),
        (Pp::Unpack, Priority::Normal, false)
    );
    // A pause is the flag and leaves the priority Normal, whatever the category says.
    assert_eq!(
        resolved(&settings, Some("tv"), Some(-2), None),
        (Pp::Unpack, Priority::Normal, true)
    );
}

#[test]
fn where_the_star_category_says_nothing_default_pp_and_normal_decide() {
    let nothing = Settings::parse(
        "[downloads]\ndefault_pp = 2\n\n[[category]]\nname = \"tv\"\ndir = \"tv\"\n",
    )
    .unwrap();
    assert_eq!(
        resolved(&nothing, Some("tv"), None, None),
        (Pp::Unpack, Priority::Normal, false)
    );
    assert_eq!(
        resolved(&nothing, None, Some(-100), None),
        (Pp::Unpack, Priority::Normal, false)
    );
    let star_default = Settings::parse(
        "[downloads]\ndefault_pp = 2\n\n[[category]]\nname = \"*\"\npriority = \"default\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\npriority = \"default\"\n",
    )
    .unwrap();
    assert_eq!(
        resolved(&star_default, Some("tv"), None, None),
        (Pp::Unpack, Priority::Normal, false)
    );
}

#[test]
fn pp_is_the_clients_when_it_is_0_to_3_and_the_default_otherwise() {
    let default_is_3 = settings("");
    let default_is_1 = settings("[downloads]\ndefault_pp = 1\n");
    let pp = |settings: &Settings, number: Option<i64>| {
        choose(
            settings,
            Path::new(COMPLETE),
            &Wanted {
                pp: number,
                ..Wanted::default()
            },
            None,
        )
        .pp
    };
    assert_eq!(pp(&default_is_3, None), Pp::UnpackDelete);
    assert_eq!(pp(&default_is_1, None), Pp::Repair);
    for (number, expected) in [
        (0, Pp::Download),
        (1, Pp::Repair),
        (2, Pp::Unpack),
        (3, Pp::UnpackDelete),
    ] {
        assert_eq!(pp(&default_is_1, Some(number)), expected);
    }
    for number in [-1, 4, 100, i64::MIN] {
        assert_eq!(pp(&default_is_1, Some(number)), Pp::Repair, "{number}");
    }
}
