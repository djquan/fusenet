//! Choosing the releases to grab.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use crate::quality::TextError;
use crate::release::{Numbering, Release, parse};
use crate::title::Name;
use crate::{Quality, Resolution, Source};

/// What resolution a show is wanted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionFilter {
    /// Any resolution, the best one first.
    Any,
    /// Only this one. `Only(Resolution::Unknown)` takes only a release that states none.
    Only(Resolution),
}

impl ResolutionFilter {
    fn allows(self, resolution: Resolution) -> bool {
        match self {
            ResolutionFilter::Any => true,
            ResolutionFilter::Only(wanted) => wanted == resolution,
        }
    }
}

impl fmt::Display for ResolutionFilter {
    /// `any`, or the resolution it takes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolutionFilter::Any => f.write_str("any"),
            ResolutionFilter::Only(resolution) => write!(f, "{resolution}"),
        }
    }
}

impl FromStr for ResolutionFilter {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, in any case.
    fn from_str(text: &str) -> Result<Self, TextError> {
        if text.eq_ignore_ascii_case("any") {
            return Ok(ResolutionFilter::Any);
        }
        text.parse()
            .map(ResolutionFilter::Only)
            .map_err(|_| TextError::new("a resolution filter", text))
    }
}

/// The show a release must belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    /// The show's title keys, made with [`crate::title::key`]. An empty key matches nothing.
    pub keys: Vec<String>,
    /// TheTVDB id.
    pub tvdb: Option<u32>,
    /// TVmaze id.
    pub tvmaze: Option<u32>,
    /// The year of the show's first episode, from TVmaze's premiere date. A release whose show
    /// part ends in a year is this show only when the year is this one, so a show with no year
    /// is no release that names one.
    pub year: Option<u16>,
    /// The country of the show's network, as ISO 3166 gives it (`US`, `GB`), from TVmaze.
    pub country: Option<String>,
    /// The resolution wanted.
    pub resolution: ResolutionFilter,
}

/// What one season holds, for the season pack rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonFacts {
    /// How many of its episodes are monitored.
    pub monitored: u32,
    /// Whether every episode of the season has aired.
    pub aired: bool,
}

/// What the show wants now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wants {
    /// The episodes wanted, as `(season, number)`.
    pub episodes: BTreeSet<(u16, u16)>,
    /// The season facts, by season number.
    pub seasons: BTreeMap<u16, SeasonFacts>,
}

impl Wants {
    /// The episodes wanted in `season`, in order.
    pub fn in_season(&self, season: u16) -> Vec<(u16, u16)> {
        self.episodes
            .range((season, 0)..=(season, u16::MAX))
            .copied()
            .collect()
    }

    /// The episodes a pack of the whole `season` would give: those wanted in it, when the season
    /// has fully aired and every monitored episode of it is wanted. `None` when no pack of the
    /// season could be taken.
    pub fn season_pack(&self, season: u16) -> Option<Vec<(u16, u16)>> {
        let facts = self.seasons.get(&season)?;
        let wanted = self.in_season(season);
        let all_monitored_wanted =
            usize::try_from(facts.monitored).is_ok_and(|monitored| monitored == wanted.len());
        (facts.aired && !wanted.is_empty() && all_monitored_wanted).then_some(wanted)
    }
}

/// One release from a search or a feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The indexer's number.
    pub indexer: u16,
    /// The indexer's priority, lower is better.
    pub priority: u8,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release name.
    pub title: String,
    /// The size in bytes.
    pub size: u64,
    /// When it was posted, in unix seconds.
    pub posted: Option<i64>,
    /// The item's `tvdbid`.
    pub tvdb: Option<u32>,
    /// The item's `tvmazeid`.
    pub tvmaze: Option<u32>,
    /// Whether this title failed before.
    pub blocked: bool,
}

/// An offer to grab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// The offer's index in the slice given to [`choose`].
    pub offer: usize,
    /// The wanted episodes it holds, as `(season, number)`, in order.
    pub episodes: Vec<(u16, u16)>,
    /// Its quality.
    pub quality: Quality,
    /// Its revision.
    pub revision: u8,
}

/// The offers to grab, best first, none sharing an episode.
///
/// An offer is accepted when every rule holds:
///
/// 1. Its title parses, and its numbering is episodes or a season, not a date.
/// 2. It is this show: an id of a kind both the item and the show have (`tvdb`, `tvmaze`) is
///    equal, or, when they share no kind of id, the title's show has one of the show's keys. An
///    item whose shared ids all differ is refused whatever its title says, and an empty key is
///    no show's key. When the title's show ends in a year, that year must also be the show's
///    [`year`](Show::year): `Battlestar.Galactica.1978` is not the show of 2003, and no year is
///    a year of a show that has none. A title that names no year is this show by its key alone.
///    A title's show may also end in a country word (`us`, `uk`, `au`, `nz`, `ca`) that the
///    show's key lacks, when the word names the show's own country: `The.Office.US` is the
///    show `The Office` of the `US`, not the one of `GB`, and no show whose country is not
///    known. It is tried after the whole key, so a show whose title ends in such a word keeps
///    it.
/// 3. Every episode it covers is wanted. A season pack also needs its season fully aired and
///    every monitored episode of it wanted.
/// 4. Its resolution is the show's, or the show's is any.
/// 5. Its title is not blocked.
///
/// The accepted offers are ranked, best first, by: resolution (1080p, 720p, 2160p, 576p, 480p,
/// none stated), source (remux, Blu-ray, WEB-DL, WEBRip, TV, none stated), revision, the number
/// of wanted episodes covered, the indexer's priority (lower first), and the oldest post (an
/// unknown time last). The picture comes before the revision, as in Sonarr: a `PROPER` 480p is
/// not a 1080p WEB-DL. What those leave equal keeps the order of `offers`. Walking that order,
/// an offer is picked only when none of its episodes is in an earlier pick.
pub fn choose(show: &Show, wants: &Wants, offers: &[Offer]) -> Vec<Pick> {
    let mut candidates: Vec<Candidate> = offers
        .iter()
        .enumerate()
        .filter_map(|(index, offer)| Candidate::accept(index, offer, show, wants))
        .collect();
    candidates.sort_by_key(Candidate::rank);
    let mut taken = BTreeSet::new();
    let mut picks = Vec::new();
    for candidate in candidates {
        if candidate.episodes.iter().any(|e| taken.contains(e)) {
            continue;
        }
        taken.extend(candidate.episodes.iter().copied());
        picks.push(Pick {
            offer: candidate.offer,
            episodes: candidate.episodes,
            quality: candidate.quality,
            revision: candidate.revision,
        });
    }
    picks
}

/// Whether the offer is a release of `show` numbered by episode or by season, wanted or not: what
/// the first two rules of [`choose`] take. A release named by the day it aired is not.
pub fn is_numbered_release(show: &Show, offer: &Offer) -> bool {
    numbered_release(show, offer).is_some()
}

/// The release the offer's title reads as, when it passes the first two rules of [`choose`].
fn numbered_release(show: &Show, offer: &Offer) -> Option<Release> {
    let release = parse(&offer.title)?;
    let numbered = !matches!(release.numbering, Numbering::Daily(_));
    (numbered && is_this_show(show, offer, &release)).then_some(release)
}

/// An offer that passed every rule.
struct Candidate {
    offer: usize,
    episodes: Vec<(u16, u16)>,
    quality: Quality,
    revision: u8,
    priority: u8,
    posted: Option<i64>,
}

impl Candidate {
    fn accept(index: usize, offer: &Offer, show: &Show, wants: &Wants) -> Option<Candidate> {
        let release = numbered_release(show, offer)?;
        let episodes = wanted_episodes(wants, &release.numbering)?;
        if !show.resolution.allows(release.quality.resolution) {
            return None;
        }
        if offer.blocked {
            return None;
        }
        Some(Candidate {
            offer: index,
            episodes,
            quality: release.quality,
            revision: release.revision,
            priority: offer.priority,
            posted: offer.posted,
        })
    }

    /// Smaller is better.
    fn rank(&self) -> impl Ord + use<> {
        (
            resolution_rank(self.quality.resolution),
            source_rank(self.quality.source),
            Reverse(self.revision),
            Reverse(self.episodes.len()),
            self.priority,
            self.posted.unwrap_or(i64::MAX),
            self.offer,
        )
    }
}

fn is_this_show(show: &Show, offer: &Offer, release: &Release) -> bool {
    let compared: Vec<bool> = [(offer.tvdb, show.tvdb), (offer.tvmaze, show.tvmaze)]
        .into_iter()
        .filter_map(|(item, show)| Some(item? == show?))
        .collect();
    if !compared.is_empty() {
        return compared.contains(&true);
    }
    let name = Name::new(&release.show);
    if name.key.is_empty() || name.year.is_some_and(|year| show.year != Some(year)) {
        return false;
    }
    show.keys.contains(&name.key)
        || name
            .without_country
            .as_ref()
            .is_some_and(|key| show.keys.contains(key) && name.country == show.country.as_deref())
}

fn wanted_episodes(wants: &Wants, numbering: &Numbering) -> Option<Vec<(u16, u16)>> {
    match numbering {
        Numbering::Episodes { season, episodes } => {
            let covered: Vec<(u16, u16)> = episodes.iter().map(|&n| (*season, n)).collect();
            covered
                .iter()
                .all(|e| wants.episodes.contains(e))
                .then_some(covered)
        }
        Numbering::Season { season } => wants.season_pack(*season),
        Numbering::Daily(_) => None,
    }
}

fn resolution_rank(resolution: Resolution) -> u8 {
    match resolution {
        Resolution::R1080 => 0,
        Resolution::R720 => 1,
        Resolution::R2160 => 2,
        Resolution::R576 => 3,
        Resolution::R480 => 4,
        Resolution::Unknown => 5,
    }
}

fn source_rank(source: Source) -> u8 {
    match source {
        Source::Remux => 0,
        Source::Bluray => 1,
        Source::WebDl => 2,
        Source::WebRip => 3,
        Source::Tv => 4,
        Source::Unknown => 5,
    }
}
