//! A short list of well-known Newznab indexers, typed by hand (the plan's "Indexers, presets and
//! the Newznab client"). Each entry is facts a user could type in: a name, an address, the path
//! of its API and the Newznab categories worth asking for. No definition file is copied.
//! Tabula Rasa's `/api/v1/api` is the one path that is not `/api`.

/// A preset: what the "add an indexer" form fills in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    /// The name the UI shows.
    pub name: &'static str,
    /// The indexer's base address.
    pub url: &'static str,
    /// The path of its API.
    pub api_path: &'static str,
    /// The Newznab categories it is asked about by default: movies, music and TV.
    pub categories: &'static [u32],
}

const DEFAULT_CATEGORIES: &[u32] = &[2000, 3000, 5000];

const fn preset(name: &'static str, url: &'static str) -> Preset {
    Preset {
        name,
        url,
        api_path: "/api",
        categories: DEFAULT_CATEGORIES,
    }
}

/// Every preset, by name.
pub const PRESETS: &[Preset] = &[
    preset("abNZB", "https://abnzb.com"),
    preset("altHUB", "https://api.althub.co.za"),
    preset("DOGnzb", "https://api.dognzb.cr"),
    preset("DrunkenSlug", "https://drunkenslug.com"),
    preset("GingaDADDY", "https://www.gingadaddy.com"),
    preset("Miatrix", "https://www.miatrix.com"),
    preset("NinjaCentral", "https://ninjacentral.co.za"),
    preset("Nzb.life", "https://api.nzb.life"),
    preset("NZBCat", "https://nzb.cat"),
    preset("NZBFinder", "https://nzbfinder.ws"),
    preset("NZBgeek", "https://api.nzbgeek.info"),
    preset("NzbNoob", "https://www.nzbnoob.com"),
    preset("NZBNDX", "https://www.nzbndx.com"),
    preset("NzbPlanet", "https://api.nzbplanet.net"),
    preset("NZBStars", "https://nzbstars.com"),
    Preset {
        name: "Tabula Rasa",
        url: "https://www.tabula-rasa.pw",
        api_path: "/api/v1/api",
        categories: DEFAULT_CATEGORIES,
    },
];

/// The preset called `name`, in any case.
pub fn find(name: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(name))
}
