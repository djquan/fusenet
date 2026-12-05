//! The category a release goes to when the user picked none (plan HP13, "Grab default"): the
//! `[[category]]` whose `newznab` list holds the release's number exactly, else the one that
//! holds its thousand (5040 to 5000), else `*`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_config::Settings;
use fusenet_server::add::choice::grab_category;

fn settings(categories: &str) -> Settings {
    Settings::parse(categories).unwrap()
}

/// What `tv`, `movies` and `music` have when the first run writes them.
fn first_run() -> Settings {
    settings(
        "[[category]]\nname = \"tv\"\nnewznab = [5000]\n\n\
         [[category]]\nname = \"movies\"\nnewznab = [2000]\n\n\
         [[category]]\nname = \"music\"\nnewznab = [3000]\n",
    )
}

#[test]
fn a_release_in_a_child_category_goes_to_the_category_that_holds_its_thousand() {
    let settings = first_run();
    for (number, expected) in [
        (5040, Some("tv")),
        (5030, Some("tv")),
        (5000, Some("tv")),
        (2045, Some("movies")),
        (2000, Some("movies")),
        (3010, Some("music")),
    ] {
        assert_eq!(grab_category(&settings, Some(number)), expected, "{number}");
    }
}

#[test]
fn an_exact_number_beats_the_thousand() {
    let settings = settings(
        "[[category]]\nname = \"tv\"\nnewznab = [5000]\n\n\
         [[category]]\nname = \"anime\"\nnewznab = [5070]\n\n\
         [[category]]\nname = \"uhd\"\nnewznab = [5045]\n",
    );
    assert_eq!(grab_category(&settings, Some(5070)), Some("anime"));
    assert_eq!(grab_category(&settings, Some(5045)), Some("uhd"));
    assert_eq!(
        grab_category(&settings, Some(5040)),
        Some("tv"),
        "no list holds 5040, so the thousand does"
    );
}

#[test]
fn an_exact_number_wins_whatever_the_order_of_the_categories() {
    let settings = settings(
        "[[category]]\nname = \"anime\"\nnewznab = [5070]\n\n\
         [[category]]\nname = \"tv\"\nnewznab = [5000]\n",
    );
    assert_eq!(grab_category(&settings, Some(5070)), Some("anime"));
    assert_eq!(grab_category(&settings, Some(5020)), Some("tv"));
}

#[test]
fn when_two_categories_hold_a_number_the_first_in_the_file_is_the_one() {
    let settings = settings(
        "[[category]]\nname = \"a\"\nnewznab = [5000, 2000]\n\n\
         [[category]]\nname = \"b\"\nnewznab = [5000]\n",
    );
    assert_eq!(grab_category(&settings, Some(5040)), Some("a"));
    assert_eq!(grab_category(&settings, Some(2040)), Some("a"));
}

#[test]
fn a_number_no_category_holds_is_the_default_category() {
    let settings = first_run();
    for number in [
        Some(7020),
        Some(8010),
        Some(1000),
        Some(100_001),
        Some(0),
        None,
    ] {
        assert_eq!(grab_category(&settings, number), None, "{number:?}");
    }
}

#[test]
fn the_default_category_is_never_named_even_when_it_lists_numbers() {
    let settings = settings(
        "[[category]]\nname = \"*\"\nnewznab = [7000]\n\n\
         [[category]]\nname = \"tv\"\nnewznab = [5000]\n",
    );
    assert_eq!(grab_category(&settings, Some(7020)), None);
    assert_eq!(grab_category(&settings, Some(5040)), Some("tv"));
}

#[test]
fn a_file_with_no_categories_gives_the_default_to_every_release() {
    let settings = settings("");
    assert_eq!(grab_category(&settings, Some(5040)), None);
}

#[test]
fn the_name_is_the_one_the_settings_spell() {
    let settings = settings("[[category]]\nname = \"TV Shows\"\nnewznab = [5000]\n");
    assert_eq!(grab_category(&settings, Some(5040)), Some("TV Shows"));
}
