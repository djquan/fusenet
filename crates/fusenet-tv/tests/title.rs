//! `title::key`: the key two spellings of one show share, and the keys of two shows do not.

#![allow(clippy::unwrap_used)]

use fusenet_tv::title::{Name, Worth, key, worth};

#[test]
fn the_plans_example_gives_one_key_from_both_spellings() {
    assert_eq!(
        key("Marvel's Agents of S.H.I.E.L.D. (2013)"),
        "marvelsagentsofshield"
    );
    assert_eq!(
        key("Marvels.Agents.of.S.H.I.E.L.D"),
        "marvelsagentsofshield"
    );
}

#[test]
fn a_title_and_the_way_a_release_writes_it_have_one_key() {
    for (title, release, expected) in [
        ("The Office", "the.office", "theoffice"),
        ("Doctor Who (2005)", "Doctor.Who.2005", "doctorwho"),
        ("Doctor Who", "Doctor.Who.2005", "doctorwho"),
        ("Mr. Robot", "Mr.Robot", "mrrobot"),
        (
            "Brooklyn Nine-Nine",
            "Brooklyn.Nine-Nine",
            "brooklynninenine",
        ),
        (
            "Brooklyn Nine-Nine",
            "Brooklyn Nine Nine",
            "brooklynninenine",
        ),
        ("Grey's Anatomy", "Greys.Anatomy", "greysanatomy"),
        ("Grey\u{2019}s Anatomy", "Greys_Anatomy", "greysanatomy"),
        ("Law & Order", "Law.and.Order", "lawandorder"),
        ("Law & Order", "Law.&.Order", "lawandorder"),
        ("Tom and Jerry", "TOM.AND.JERRY", "tomandjerry"),
        ("The 100", "The.100", "the100"),
        ("9-1-1", "9.1.1", "911"),
        ("S.W.A.T. (2017)", "S.W.A.T.2017", "swat"),
        ("Страшна сила", "СТРАШНА.СИЛА", "страшнасила"),
        ("Café Society", "café.society", "cafesociety"),
        ("Shōgun", "Shogun", "shogun"),
        ("Shōgun (2024)", "Shogun.2024", "shogun"),
        ("  The   Office  ", "The_Office", "theoffice"),
    ] {
        assert_eq!(key(title), expected, "{title}");
        assert_eq!(key(release), expected, "{release}");
    }
}

#[test]
fn the_latin_letters_with_marks_are_the_letters_without() {
    for (marked, plain) in [
        ("Shōgun", "shogun"),
        ("Pokémon", "pokemon"),
        ("Zoë", "zoe"),
        ("Jürgen Klopp", "jurgenklopp"),
        ("Señor Líder", "senorlider"),
        ("Škoda Škoda", "skodaskoda"),
        ("Łódź", "lodz"),
        ("Çağrı", "cagri"),
        ("Dvořák", "dvorak"),
        ("Ångström", "angstrom"),
        ("Ñandú", "nandu"),
        ("Þór", "thor"),
        ("Straße", "strasse"),
        ("Æon Flux", "aeonflux"),
        ("Cœur de Pirate", "coeurdepirate"),
        ("Ørnen", "ornen"),
        ("Đorđe", "dorde"),
        ("ŌSAKA", "osaka"),
        ("ŸÝ", "yy"),
        ("Ĳsselmeer", "ijsselmeer"),
    ] {
        assert_eq!(key(marked), plain, "{marked}");
        assert_eq!(key(plain), plain, "{plain}");
    }
}

#[test]
fn a_mark_written_as_its_own_character_is_dropped_too() {
    assert_eq!(key("Sho\u{304}gun"), "shogun");
    assert_eq!(key("Cafe\u{301} Society"), "cafesociety");
}

#[test]
fn no_letter_of_latin_1_or_latin_extended_a_is_left_with_a_mark() {
    let mut left = Vec::new();
    for c in ('\u{c0}'..='\u{17f}').filter(|c| !matches!(c, '\u{d7}' | '\u{f7}')) {
        let made = key(&c.to_string());
        if !made.chars().all(|m| m.is_ascii_lowercase()) {
            left.push(format!("{c} U+{:04X} -> {made}", c as u32));
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n"));
}

#[test]
fn letters_that_are_not_latin_keep_their_marks() {
    assert_eq!(key("Страшна сила"), "страшнасила");
    assert_eq!(key("Ёлка"), "ёлка");
    assert_eq!(key("Ελλάδα"), "ελλάδα");
    assert_eq!(key("日本語"), "日本語");
}

#[test]
fn an_ampersand_is_read_as_and() {
    assert_eq!(key("&"), "and");
    assert_eq!(key("R&B"), "randb");
    assert_eq!(key("Tom & Jerry"), "tomandjerry");
    assert_eq!(key("Tom&Jerry"), "tomandjerry");
}

#[test]
fn only_a_trailing_year_is_dropped() {
    assert_eq!(key("Show (2013)"), "show");
    assert_eq!(key("Show 2013"), "show");
    assert_eq!(key("Show.2013"), "show");
    assert_eq!(key("Show [1999]"), "show");
    assert_eq!(key("Show 1900"), "show");
    assert_eq!(key("Show 2099"), "show");
    assert_eq!(key("Show 2013 2014"), "show2013");
    assert_eq!(key("2013 Show"), "2013show");
    assert_eq!(key("Show 2013 Reloaded"), "show2013reloaded");
    assert_eq!(key("Blade Runner 2049"), "bladerunner");
    assert_eq!(key("Space: 1999"), "space");
}

#[test]
fn a_name_has_its_key_and_the_year_the_key_leaves_out() {
    for (name, key, year) in [
        (
            "Battlestar Galactica 1978",
            "battlestargalactica",
            Some(1978),
        ),
        (
            "Battlestar.Galactica.2003",
            "battlestargalactica",
            Some(2003),
        ),
        (
            "Battlestar Galactica (2003)",
            "battlestargalactica",
            Some(2003),
        ),
        ("S.W.A.T. [2017]", "swat", Some(2017)),
        ("Show 1900", "show", Some(1900)),
        ("Show 2099", "show", Some(2099)),
        ("Show 2013 2014", "show2013", Some(2014)),
        ("The Office US 2005", "theofficeus", Some(2005)),
        ("Battlestar Galactica", "battlestargalactica", None),
        ("2013 Show", "2013show", None),
        ("Show 2013 Reloaded", "show2013reloaded", None),
        ("Show 1899", "show1899", None),
        ("Show 2100", "show2100", None),
        ("Show S2013", "shows2013", None),
        ("1923", "1923", None),
        ("(2013)", "2013", None),
        ("1923 (2022)", "1923", Some(2022)),
        ("", "", None),
    ] {
        let read = Name::new(name);
        assert_eq!((read.key.as_str(), read.year), (key, year), "{name}");
    }
}

#[test]
fn a_name_has_its_key_without_the_country_it_ends_with() {
    for (name, without) in [
        ("The Office US", Some("theoffice")),
        ("The.Office.UK", Some("theoffice")),
        ("The Office (AU)", Some("theoffice")),
        ("the_office_nz", Some("theoffice")),
        ("The Office [CA]", Some("theoffice")),
        ("The Office US 2005", Some("theoffice")),
        ("The Office (UK) (2001)", Some("theoffice")),
        ("Show & Tell US", Some("showandtell")),
        ("Café US", Some("cafe")),
        ("The Office", None),
        ("The Office 2005", None),
        ("The Office US Extra", None),
        ("The Office USA", None),
        ("The Office GB", None),
        ("The Office DE", None),
        ("Us", None),
        ("US 2005", None),
        ("Jesus", None),
        ("JesCA", None),
        ("", None),
    ] {
        assert_eq!(
            Name::new(name).without_country.as_deref(),
            without,
            "{name}"
        );
    }
}

#[test]
fn the_key_of_a_name_is_the_key_of_its_text() {
    for title in [
        "Marvel's Agents of S.H.I.E.L.D. (2013)",
        "Law & Order",
        "Show 2013 2014",
        "Shōgun 2024",
        "1923 (2022)",
        "(2013)",
        "",
    ] {
        assert_eq!(Name::new(title).key, key(title), "{title}");
    }
}

#[test]
fn a_number_that_is_not_a_year_stays() {
    assert_eq!(key("Show 1899"), "show1899");
    assert_eq!(key("Show 2100"), "show2100");
    assert_eq!(key("Show 201"), "show201");
    assert_eq!(key("Show 20135"), "show20135");
    assert_eq!(key("Show S2013"), "shows2013");
    assert_eq!(key("Show 2013a"), "show2013a");
}

#[test]
fn a_title_that_is_only_a_year_or_a_number_keeps_it() {
    assert_eq!(key("1883"), "1883");
    assert_eq!(key("1923"), "1923");
    assert_eq!(key("2012"), "2012");
    assert_eq!(key("(2013)"), "2013");
    assert_eq!(key("24"), "24");
    assert_eq!(key("1923 (2022)"), "1923");
}

#[test]
fn titles_with_nothing_to_compare_give_an_empty_key() {
    for title in ["", " ", "...", "-_-", "()", "\u{1F600}", "!!!"] {
        assert_eq!(key(title), "", "{title:?}");
    }
}

#[test]
fn two_shows_do_not_share_a_key() {
    let titles = [
        "The Office",
        "Office",
        "The Office US",
        "Doctor Who",
        "Doctor Who Confidential",
        "Show",
        "Show US",
        "Shows",
        "Law & Order",
        "Law & Order SVU",
        "The 100",
        "100",
    ];
    for (i, a) in titles.iter().enumerate() {
        for b in &titles[i + 1..] {
            assert_ne!(key(a), key(b), "{a} and {b}");
        }
    }
}

#[test]
fn a_key_is_its_own_key() {
    for title in [
        "Marvel's Agents of S.H.I.E.L.D. (2013)",
        "Law & Order",
        "Show 2013 2014",
        "\u{130}stanbul",
        "Straße",
        "ΟΔΥΣΣΕΥΣ",
        "1883",
        "",
    ] {
        let once = key(title);
        assert_eq!(key(&once), once, "{title}");
    }
}

#[test]
fn a_key_holds_only_lowercase_letters_and_digits() {
    for title in ["Show.Name-X_Y (Z) [1]", "ΑΒΓ δεζ", "ǅungla", "\u{130}", "ﬃ"] {
        let made = key(title);
        assert!(
            made.chars()
                .all(|c| c.is_alphanumeric() && c.to_lowercase().eq(std::iter::once(c))),
            "{title:?} gave {made:?}"
        );
    }
}

#[test]
fn a_very_long_title_is_read_in_one_pass() {
    let long = "word ".repeat(200_000);
    assert_eq!(key(&long).len(), 4 * 200_000);
}

/// The other titles of a show that is called `own`, each with what it is good for.
#[test]
fn another_title_means_the_show_when_it_can_mean_no_other() {
    use Worth::{None as No, Title, Vague};
    for (own, year, others) in [
        (
            "Frieren: Beyond Journey's End",
            2023,
            &[
                ("Sousou no Frieren", Title),
                ("Frieren", Title),
                ("Frieren: Nach dem Ende der Reise", Title),
                ("Фрірен, що проводжає в останню путь", Title),
                ("葬送のフリーレン", Title),
                ("Sousou no Frieren 2023", Title),
                ("Sousou no Frieren (2025)", No),
                ("Sousou no Frieren 2nd Season", No),
                ("Sousou no Frieren Second Season", No),
                ("Frieren Season 2", No),
                ("Frieren 2", No),
                ("Frieren S2", No),
                ("Frieren: The Movie", No),
                ("Frieren Specials", No),
                ("?!", No),
                ("", No),
            ][..],
        ),
        (
            "Overlord",
            2015,
            &[
                ("Overlord II - (S2)", No),
                ("Overlord III", No),
                ("Overlord IV", No),
                ("Overlord: The Final Season", No),
                ("オーバーロード", Title),
            ],
        ),
        (
            "Demon Slayer",
            2019,
            &[
                ("Kimetsu no Yaiba", Title),
                ("Kimetsu no Yaiba: Yuukaku-hen", No),
                ("Demon Slayer: Entertainment District Arc", No),
                ("Demon Slayer Part 2", No),
                ("Demon Slayer, 2. Staffel", No),
                ("鬼滅の刃", Title),
            ],
        ),
        (
            "Game of Thrones",
            2011,
            &[
                ("GoT", Vague),
                ("A Song of Ice and Fire", Title),
                ("Game", Vague),
                ("The Show", Vague),
                ("The Last War", Vague),
                ("Friends", Vague),
                ("Heroes", Vague),
                ("24 7 365", Vague),
                ("王", Vague),
            ],
        ),
        (
            "Mob Psycho",
            2016,
            &[("Mob Psycho 100", No), ("Spy x Family", Title)],
        ),
        (
            "Monster #8",
            2024,
            &[
                ("Kaiju No. 8", Title),
                ("Studio 60 on the Sunset Strip", Title),
            ],
        ),
    ] {
        for (other, expected) in others {
            assert_eq!(
                worth(other, &[own], Some(year)),
                *expected,
                "{other} of {own}"
            );
        }
    }
    assert_eq!(
        worth("Star Kitchen 3rd", &["Chef Stars", "Star Kitchen"], None),
        No,
        "a number after another title of the show"
    );
    assert_eq!(
        worth("Star Kitchen 2019", &["Chef Stars"], None),
        No,
        "of no year"
    );
}

/// What TVmaze lists for three real shows.
#[test]
fn of_real_titles_the_seasons_and_the_short_ones_are_left_out() {
    let read = |case: &str| {
        let path = format!(
            "{}/../../fixtures/tv/{case}/akas.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let titles = fusenet_tv::tvmaze::read_titles(&std::fs::read(path).unwrap()).unwrap();
        titles.into_iter().map(|of| of.name).collect::<Vec<_>>()
    };
    let not_plain = |case: &str, own: &str, year: u16| {
        let titles = read(case);
        let worth = |title: &String| worth(title, &[own], Some(year));
        let doubted = titles.iter().filter(|title| worth(title) != Worth::Title);
        doubted
            .map(|title| (title.clone(), worth(title)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        not_plain("titles-frieren", "Frieren: Beyond Journey's End", 2023),
        []
    );
    assert_eq!(
        not_plain("titles-game-of-thrones", "Game of Thrones", 2011),
        [("GoT".to_owned(), Worth::Vague)]
    );
    assert_eq!(
        not_plain("titles-overlord", "Overlord", 2015),
        [
            "Overlord II - (S2)",
            "Overlord III - (S3)",
            "Overlord IV - (S4)"
        ]
        .map(|title| (title.to_owned(), Worth::None))
    );
}
