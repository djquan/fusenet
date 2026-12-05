//! The standard category tree: the numbers every client hardcodes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{
    CUSTOM_CATEGORY_START, CapsCategory, STANDARD_CATEGORIES, category_matches, category_name,
    parent_category,
};

#[test]
fn the_tree_has_the_nine_top_level_categories_in_order() {
    let top: Vec<(u32, &str)> = STANDARD_CATEGORIES
        .iter()
        .map(|category| (category.id, category.name))
        .collect();
    assert_eq!(
        top,
        [
            (0, "Other"),
            (1000, "Console"),
            (2000, "Movies"),
            (3000, "Audio"),
            (4000, "PC"),
            (5000, "TV"),
            (6000, "XXX"),
            (7000, "Books"),
            (8000, "Other"),
        ]
    );
}

#[test]
fn every_sub_category_sits_in_its_parents_thousand_and_carries_its_name() {
    let mut seen = std::collections::HashSet::new();
    for top in STANDARD_CATEGORIES {
        assert!(!top.subcategories.is_empty(), "{}", top.name);
        let mut previous = top.id;
        for sub in top.subcategories {
            assert!(sub.id > previous, "{} is out of order", sub.name);
            previous = sub.id;
            assert_eq!(sub.id / 1000, top.id / 1000, "{}", sub.name);
            assert!(
                sub.name.starts_with(&format!("{}/", top.name)),
                "{} under {}",
                sub.name,
                top.name
            );
            assert!(seen.insert(sub.id), "{} repeats", sub.id);
            assert!(sub.id < CUSTOM_CATEGORY_START);
        }
        assert!(seen.insert(top.id), "{} repeats", top.id);
    }
}

#[test]
fn the_numbers_clients_hardcode_are_there() {
    for (id, name) in [
        (5000, "TV"),
        (5010, "TV/WEB-DL"),
        (5030, "TV/SD"),
        (5040, "TV/HD"),
        (5045, "TV/UHD"),
        (5070, "TV/Anime"),
        (5090, "TV/x265"),
        (2000, "Movies"),
        (2030, "Movies/SD"),
        (2040, "Movies/HD"),
        (2045, "Movies/UHD"),
        (2050, "Movies/BluRay"),
        (2060, "Movies/3D"),
        (2090, "Movies/x265"),
        (3000, "Audio"),
        (3010, "Audio/MP3"),
        (3040, "Audio/Lossless"),
        (7000, "Books"),
        (7020, "Books/EBook"),
        (1180, "Console/PS4"),
        (4050, "PC/Games"),
        (6045, "XXX/UHD"),
        (8020, "Other/Hashed"),
        (10, "Other/Misc"),
    ] {
        assert_eq!(category_name(id), Some(name), "{id}");
    }
    assert_eq!(category_name(5041), None);
    assert_eq!(category_name(100_123), None);
}

#[test]
fn a_sub_category_has_the_parent_its_thousand_names() {
    assert_eq!(parent_category(5040), Some(5000));
    assert_eq!(parent_category(2045), Some(2000));
    assert_eq!(parent_category(10), Some(0));
    assert_eq!(parent_category(8010), Some(8000));
    assert_eq!(parent_category(5000), None);
    assert_eq!(parent_category(0), None);
    assert_eq!(parent_category(5041), None);
    assert_eq!(parent_category(100_123), None);
}

#[test]
fn a_search_for_a_parent_finds_its_children_and_not_the_other_way() {
    assert!(category_matches(5000, 5040));
    assert!(category_matches(5040, 5040));
    assert!(category_matches(5000, 5000));
    assert!(!category_matches(5040, 5000));
    assert!(!category_matches(5000, 2040));
    assert!(!category_matches(5040, 5045));
    assert!(category_matches(100_123, 100_123));
    assert!(!category_matches(5000, 100_123));
}

#[test]
fn the_caps_form_of_the_tree_has_every_category() {
    let tree = CapsCategory::standard_tree();
    assert_eq!(tree.len(), STANDARD_CATEGORIES.len());
    let tv = tree.iter().find(|category| category.id == 5000).unwrap();
    assert_eq!(tv.name, "TV");
    assert_eq!(tv.subcategories.len(), 10);
    assert_eq!(tv.subcategories[3].id, 5040);
    assert_eq!(tv.subcategories[3].name, "TV/HD");
}
