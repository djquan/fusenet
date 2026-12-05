//! The standard Newznab category tree.
//!
//! These are the numbers every client hardcodes (Prowlarr's `NewznabStandardCategory`). A
//! sub-category's name carries its parent's, as Prowlarr writes it (`TV/HD`). A site's own
//! categories are numbered from [`CUSTOM_CATEGORY_START`] and are not in the tree.

/// A top-level category and its sub-categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandardCategory {
    /// The number, a multiple of 1000.
    pub id: u32,
    /// The name, such as `TV`.
    pub name: &'static str,
    /// What sits under it, in number order.
    pub subcategories: &'static [Subcategory],
}

/// A sub-category of a [`StandardCategory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subcategory {
    /// The number, inside the thousand of its parent.
    pub id: u32,
    /// The name with its parent's in front, such as `TV/HD`.
    pub name: &'static str,
}

/// Where a site's own categories start. Everything from here up belongs to one indexer.
pub const CUSTOM_CATEGORY_START: u32 = 100_000;

/// The standard tree: 0000 Other, 1000 Console, 2000 Movies, 3000 Audio, 4000 PC, 5000 TV,
/// 6000 XXX, 7000 Books and 8000 Other.
pub const STANDARD_CATEGORIES: &[StandardCategory] = &[
    StandardCategory {
        id: 0,
        name: "Other",
        subcategories: &[
            Subcategory {
                id: 10,
                name: "Other/Misc",
            },
            Subcategory {
                id: 20,
                name: "Other/Hashed",
            },
        ],
    },
    StandardCategory {
        id: 1000,
        name: "Console",
        subcategories: &[
            Subcategory {
                id: 1010,
                name: "Console/NDS",
            },
            Subcategory {
                id: 1020,
                name: "Console/PSP",
            },
            Subcategory {
                id: 1030,
                name: "Console/Wii",
            },
            Subcategory {
                id: 1040,
                name: "Console/XBox",
            },
            Subcategory {
                id: 1050,
                name: "Console/XBox 360",
            },
            Subcategory {
                id: 1060,
                name: "Console/Wiiware",
            },
            Subcategory {
                id: 1070,
                name: "Console/XBox 360 DLC",
            },
            Subcategory {
                id: 1080,
                name: "Console/PS3",
            },
            Subcategory {
                id: 1090,
                name: "Console/Other",
            },
            Subcategory {
                id: 1110,
                name: "Console/3DS",
            },
            Subcategory {
                id: 1120,
                name: "Console/PS Vita",
            },
            Subcategory {
                id: 1130,
                name: "Console/WiiU",
            },
            Subcategory {
                id: 1140,
                name: "Console/XBox One",
            },
            Subcategory {
                id: 1180,
                name: "Console/PS4",
            },
        ],
    },
    StandardCategory {
        id: 2000,
        name: "Movies",
        subcategories: &[
            Subcategory {
                id: 2010,
                name: "Movies/Foreign",
            },
            Subcategory {
                id: 2020,
                name: "Movies/Other",
            },
            Subcategory {
                id: 2030,
                name: "Movies/SD",
            },
            Subcategory {
                id: 2040,
                name: "Movies/HD",
            },
            Subcategory {
                id: 2045,
                name: "Movies/UHD",
            },
            Subcategory {
                id: 2050,
                name: "Movies/BluRay",
            },
            Subcategory {
                id: 2060,
                name: "Movies/3D",
            },
            Subcategory {
                id: 2070,
                name: "Movies/DVD",
            },
            Subcategory {
                id: 2080,
                name: "Movies/WEB-DL",
            },
            Subcategory {
                id: 2090,
                name: "Movies/x265",
            },
        ],
    },
    StandardCategory {
        id: 3000,
        name: "Audio",
        subcategories: &[
            Subcategory {
                id: 3010,
                name: "Audio/MP3",
            },
            Subcategory {
                id: 3020,
                name: "Audio/Video",
            },
            Subcategory {
                id: 3030,
                name: "Audio/Audiobook",
            },
            Subcategory {
                id: 3040,
                name: "Audio/Lossless",
            },
            Subcategory {
                id: 3050,
                name: "Audio/Other",
            },
            Subcategory {
                id: 3060,
                name: "Audio/Foreign",
            },
        ],
    },
    StandardCategory {
        id: 4000,
        name: "PC",
        subcategories: &[
            Subcategory {
                id: 4010,
                name: "PC/0day",
            },
            Subcategory {
                id: 4020,
                name: "PC/ISO",
            },
            Subcategory {
                id: 4030,
                name: "PC/Mac",
            },
            Subcategory {
                id: 4040,
                name: "PC/Mobile-Other",
            },
            Subcategory {
                id: 4050,
                name: "PC/Games",
            },
            Subcategory {
                id: 4060,
                name: "PC/Mobile-iOS",
            },
            Subcategory {
                id: 4070,
                name: "PC/Mobile-Android",
            },
        ],
    },
    StandardCategory {
        id: 5000,
        name: "TV",
        subcategories: &[
            Subcategory {
                id: 5010,
                name: "TV/WEB-DL",
            },
            Subcategory {
                id: 5020,
                name: "TV/Foreign",
            },
            Subcategory {
                id: 5030,
                name: "TV/SD",
            },
            Subcategory {
                id: 5040,
                name: "TV/HD",
            },
            Subcategory {
                id: 5045,
                name: "TV/UHD",
            },
            Subcategory {
                id: 5050,
                name: "TV/Other",
            },
            Subcategory {
                id: 5060,
                name: "TV/Sport",
            },
            Subcategory {
                id: 5070,
                name: "TV/Anime",
            },
            Subcategory {
                id: 5080,
                name: "TV/Documentary",
            },
            Subcategory {
                id: 5090,
                name: "TV/x265",
            },
        ],
    },
    StandardCategory {
        id: 6000,
        name: "XXX",
        subcategories: &[
            Subcategory {
                id: 6010,
                name: "XXX/DVD",
            },
            Subcategory {
                id: 6020,
                name: "XXX/WMV",
            },
            Subcategory {
                id: 6030,
                name: "XXX/XviD",
            },
            Subcategory {
                id: 6040,
                name: "XXX/x264",
            },
            Subcategory {
                id: 6045,
                name: "XXX/UHD",
            },
            Subcategory {
                id: 6050,
                name: "XXX/Pack",
            },
            Subcategory {
                id: 6060,
                name: "XXX/ImageSet",
            },
            Subcategory {
                id: 6070,
                name: "XXX/Other",
            },
            Subcategory {
                id: 6080,
                name: "XXX/SD",
            },
            Subcategory {
                id: 6090,
                name: "XXX/WEB-DL",
            },
        ],
    },
    StandardCategory {
        id: 7000,
        name: "Books",
        subcategories: &[
            Subcategory {
                id: 7010,
                name: "Books/Mags",
            },
            Subcategory {
                id: 7020,
                name: "Books/EBook",
            },
            Subcategory {
                id: 7030,
                name: "Books/Comics",
            },
            Subcategory {
                id: 7040,
                name: "Books/Technical",
            },
            Subcategory {
                id: 7050,
                name: "Books/Other",
            },
            Subcategory {
                id: 7060,
                name: "Books/Foreign",
            },
        ],
    },
    StandardCategory {
        id: 8000,
        name: "Other",
        subcategories: &[
            Subcategory {
                id: 8010,
                name: "Other/Misc",
            },
            Subcategory {
                id: 8020,
                name: "Other/Hashed",
            },
        ],
    },
];

/// The parent of a standard sub-category: `5040` gives `Some(5000)`. A top-level category, a
/// site's own category and a number that is in no tree give `None`.
pub fn parent_category(id: u32) -> Option<u32> {
    STANDARD_CATEGORIES
        .iter()
        .find(|top| top.subcategories.iter().any(|sub| sub.id == id))
        .map(|top| top.id)
}

/// The name of a standard category or sub-category, such as `TV` or `TV/HD`.
pub fn category_name(id: u32) -> Option<&'static str> {
    STANDARD_CATEGORIES.iter().find_map(|top| {
        if top.id == id {
            return Some(top.name);
        }
        top.subcategories
            .iter()
            .find(|sub| sub.id == id)
            .map(|sub| sub.name)
    })
}

/// Whether a release filed under `release` is inside a search for `requested`: the same
/// number, or the parent of the release's. A search for `5000` finds a `5040` release; a search
/// for `5040` does not find a `5000` one.
pub fn category_matches(requested: u32, release: u32) -> bool {
    requested == release || parent_category(release) == Some(requested)
}
