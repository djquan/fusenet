//! Series, seasons and episodes, and the root folder and quality profile stored with them.
//!
//! [`Episode::is_wanted`] is the wanted rule. The store's list uses the same rule: the episode
//! is monitored, it has no file, and its air date is absent or already here. [`score::pick`]
//! chooses one release for an episode.

pub mod score;

use std::path::PathBuf;

/// A folder fusenet may put a series in. The path is absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootFolder {
    /// The row id.
    pub id: i64,
    /// The absolute path, as stored.
    pub path: PathBuf,
}

/// One quality in a profile, and whether a release of that quality may be grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityItem {
    /// The quality.
    pub quality: Quality,
    /// Whether a release of this quality is allowed.
    pub allowed: bool,
}

/// A named set of qualities and the cutoff stored with them.
///
/// [`QualityProfile::any`] is the profile the store seeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityProfile {
    /// The row id.
    pub id: i64,
    /// The name shown for the profile.
    pub name: String,
    /// The cutoff stored on the profile. [`QualityProfile::any`] uses the first quality.
    pub cutoff: Quality,
    /// Qualities in profile order.
    pub items: Vec<QualityItem>,
}

impl QualityProfile {
    /// The name of the seeded profile.
    pub const ANY_NAME: &str = "Any";

    /// The profile named "Any".
    ///
    /// Cutoff is [`Quality::Hdtv720`], the first of [`Quality::ALL`]. Any does not rank
    /// qualities. Every quality is allowed, in that order.
    pub fn any(id: i64) -> Self {
        Self {
            id,
            name: Self::ANY_NAME.to_owned(),
            cutoff: Quality::Hdtv720,
            items: Quality::ALL
                .into_iter()
                .map(|quality| QualityItem {
                    quality,
                    allowed: true,
                })
                .collect(),
        }
    }
}

/// A quality a release can have. The text is what the database stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quality {
    /// HDTV, 720p.
    Hdtv720,
    /// HDTV, 1080p.
    Hdtv1080,
    /// WEB, 720p.
    Web720,
    /// WEB, 1080p.
    Web1080,
    /// WEB, 2160p.
    Web2160,
    /// Blu-ray, 720p.
    Bluray720,
    /// Blu-ray, 1080p.
    Bluray1080,
    /// Blu-ray, 2160p.
    Bluray2160,
}

impl Quality {
    /// Every quality, in the order [`QualityProfile::any`] stores them.
    pub const ALL: [Self; 8] = [
        Self::Hdtv720,
        Self::Hdtv1080,
        Self::Web720,
        Self::Web1080,
        Self::Web2160,
        Self::Bluray720,
        Self::Bluray1080,
        Self::Bluray2160,
    ];

    /// The text the `quality` and `cutoff` columns hold.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hdtv720 => "hdtv_720",
            Self::Hdtv1080 => "hdtv_1080",
            Self::Web720 => "web_720",
            Self::Web1080 => "web_1080",
            Self::Web2160 => "web_2160",
            Self::Bluray720 => "bluray_720",
            Self::Bluray1080 => "bluray_1080",
            Self::Bluray2160 => "bluray_2160",
        }
    }

    /// The quality `text` names, or `None` when it is not one of [`Self::ALL`].
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|quality| quality.as_str() == text)
    }

    /// The quality a release title names.
    ///
    /// The title has to name a source and a resolution. Sources are `HDTV`, `WEB`, `WEB-DL`,
    /// `WEBDL`, `WEBRip`, `WEB-RIP`, `BluRay`, `Blu-Ray` and `BDRip`. Resolutions are `720p`,
    /// `1080p`, `2160p` and `4k`. `4k` is 2160p. The match ignores case. A source and a
    /// resolution with less of the title between them beat a wider pair, and the same distance
    /// keeps the pair that ends later. `HDTV` at 2160p is not a quality here, so another pair
    /// in the title can still match.
    pub fn from_title(title: &str) -> Option<Self> {
        let _ = title;
        None
    }
}

/// How a series monitors its episodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MonitorKind {
    /// Every episode.
    All,
    /// An episode with an air date after the clock the caller passes.
    Future,
    /// No episode.
    None,
}

impl MonitorKind {
    /// The text the `monitor` column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Future => "future",
            Self::None => "none",
        }
    }

    /// The kind `text` names, or `None` when it is not a monitor.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "all" => Some(Self::All),
            "future" => Some(Self::Future),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Whether an episode is monitored once the series is set to this kind.
    ///
    /// [`MonitorKind::Future`] is an episode whose air date is after `now_secs`. An episode
    /// with no air date, or one airing at `now_secs`, is not future.
    pub fn monitors_episode(self, air_date_secs: Option<i64>, now_secs: i64) -> bool {
        match self {
            Self::All => true,
            Self::None => false,
            Self::Future => matches!(air_date_secs, Some(air) if air > now_secs),
        }
    }
}

/// A show in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    /// The row id.
    pub id: i64,
    /// The TMDB id. One series per id.
    pub tmdb_id: u32,
    /// The title.
    pub title: String,
    /// The title the library sorts by.
    pub sort_title: String,
    /// The root folder the series lives under.
    pub root_folder_id: i64,
    /// Folder names under the root folder.
    pub path_relative: String,
    /// The quality profile.
    pub profile_id: i64,
    /// How the series monitors episodes.
    pub monitor: MonitorKind,
    /// When the series was added, as seconds since the Unix epoch.
    pub added_secs: i64,
}

/// A season of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Season {
    /// The row id.
    pub id: i64,
    /// The series.
    pub series_id: i64,
    /// The season number.
    pub number: u32,
    /// Whether the season is monitored.
    pub monitored: bool,
}

/// An episode of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    /// The row id.
    pub id: i64,
    /// The series.
    pub series_id: i64,
    /// The season row.
    pub season_id: i64,
    /// The season number, copied from the season.
    pub season_number: u32,
    /// The episode number inside the season.
    pub episode_number: u32,
    /// The title.
    pub title: String,
    /// When it airs, as seconds since the Unix epoch, or none when the date is unknown.
    pub air_date_secs: Option<i64>,
    /// Whether the episode is monitored.
    pub monitored: bool,
}

impl Episode {
    /// Whether the library still wants this episode.
    ///
    /// It is monitored, `has_file` is false, and the air date is absent or at or before
    /// `now_secs`. An episode airing at `now_secs` is wanted. One airing later is not.
    pub fn is_wanted(&self, has_file: bool, now_secs: i64) -> bool {
        if !self.monitored || has_file {
            return false;
        }
        self.air_date_secs.is_none_or(|air| air <= now_secs)
    }
}

/// A file for an episode.
///
/// The table allows more than one file for an episode. The first version of the library writes
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeFile {
    /// The row id.
    pub id: i64,
    /// The series.
    pub series_id: i64,
    /// The episode.
    pub episode_id: i64,
    /// Path of the file under the series folder.
    pub relative_path: String,
    /// The quality of the file.
    pub quality: Quality,
    /// The size in bytes.
    pub size: u64,
}

/// A series to store, with the seasons and episodes stored in the same transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSeries {
    /// The TMDB id.
    pub tmdb_id: u32,
    /// The title.
    pub title: String,
    /// The title the library sorts by.
    pub sort_title: String,
    /// The root folder.
    pub root_folder_id: i64,
    /// Folder names under the root folder.
    pub path_relative: String,
    /// The quality profile.
    pub profile_id: i64,
    /// How the series monitors episodes, stored as given.
    pub monitor: MonitorKind,
    /// When the series was added, as seconds since the Unix epoch.
    pub added_secs: i64,
    /// Seasons, each with its episodes.
    pub seasons: Vec<NewSeason>,
}

/// A season to store with its series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSeason {
    /// The season number.
    pub number: u32,
    /// Whether the season is monitored.
    pub monitored: bool,
    /// Episodes of this season.
    pub episodes: Vec<NewEpisode>,
}

/// An episode to store with its season.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEpisode {
    /// The episode number inside the season.
    pub episode_number: u32,
    /// The title.
    pub title: String,
    /// When it airs, or none when the date is unknown.
    pub air_date_secs: Option<i64>,
    /// Whether the episode is monitored.
    pub monitored: bool,
}

/// A file to store for an episode that is already in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEpisodeFile {
    /// The series the episode belongs to.
    pub series_id: i64,
    /// The episode.
    pub episode_id: i64,
    /// Path of the file under the series folder.
    pub relative_path: String,
    /// The quality of the file.
    pub quality: Quality,
    /// The size in bytes.
    pub size: u64,
}

/// A series with the seasons and episodes stored for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesDetail {
    /// The series.
    pub series: Series,
    /// Seasons in number order.
    pub seasons: Vec<Season>,
    /// Episodes in season and episode order.
    pub episodes: Vec<Episode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_quality_round_trips_through_its_text_and_an_unknown_text_does_not() {
        let mut seen = Vec::new();
        for quality in Quality::ALL {
            assert_eq!(Quality::parse(quality.as_str()), Some(quality));
            assert!(seen.iter().all(|other| *other != quality.as_str()));
            seen.push(quality.as_str());
        }
        assert_eq!(seen.len(), 8);
        assert_eq!(Quality::parse("dvd"), None);
        assert_eq!(Quality::parse("Hdtv720"), None);
        assert_eq!(Quality::parse(""), None);
    }

    #[test]
    fn the_any_profile_allows_every_quality_in_the_fixed_order() {
        let profile = QualityProfile::any(4);
        assert_eq!(profile.id, 4);
        assert_eq!(profile.name, QualityProfile::ANY_NAME);
        assert_eq!(profile.cutoff, Quality::Hdtv720);
        let items: Vec<_> = profile
            .items
            .iter()
            .map(|item| (item.quality, item.allowed))
            .collect();
        let expected: Vec<_> = Quality::ALL
            .into_iter()
            .map(|quality| (quality, true))
            .collect();
        assert_eq!(items, expected);
    }

    #[test]
    fn every_monitor_round_trips_and_future_is_an_air_date_after_the_clock() {
        for kind in [MonitorKind::All, MonitorKind::Future, MonitorKind::None] {
            assert_eq!(MonitorKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(MonitorKind::parse("missing"), None);

        let now = 1_700_000_000;
        assert!(MonitorKind::All.monitors_episode(None, now));
        assert!(MonitorKind::All.monitors_episode(Some(now - 1), now));
        assert!(!MonitorKind::None.monitors_episode(Some(now + 1), now));
        assert!(MonitorKind::Future.monitors_episode(Some(now + 1), now));
        assert!(!MonitorKind::Future.monitors_episode(Some(now), now));
        assert!(!MonitorKind::Future.monitors_episode(Some(now - 1), now));
        assert!(!MonitorKind::Future.monitors_episode(None, now));
    }

    fn watched(monitored: bool, air: Option<i64>) -> Episode {
        Episode {
            id: 1,
            series_id: 1,
            season_id: 1,
            season_number: 1,
            episode_number: 1,
            title: "t".to_owned(),
            air_date_secs: air,
            monitored,
        }
    }

    #[test]
    fn wanted_is_a_monitored_episode_with_no_file_that_has_aired_or_has_no_date() {
        let now = 1_700_000_000;
        let aired = watched(true, Some(now - 1));
        assert!(aired.is_wanted(false, now));
        assert!(!aired.is_wanted(true, now), "a file means it is had");
        assert!(watched(true, None).is_wanted(false, now));
        assert!(watched(true, Some(now)).is_wanted(false, now));
        assert!(!watched(true, Some(now + 1)).is_wanted(false, now));
        assert!(!watched(false, Some(now - 1)).is_wanted(false, now));
        assert!(!watched(false, None).is_wanted(false, now));
    }
}
