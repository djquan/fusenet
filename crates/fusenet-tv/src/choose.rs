//! Choosing the releases to grab.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use crate::profile::Profile;
use crate::quality::TextError;
use crate::release::{Numbering, Release, parse_as};
use crate::title::Name;
use crate::upgrade::{Held, Picture, Rank, Wish};
use crate::{Numbers, Quality, Resolution, Scheme};

/// What resolution a show is wanted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionFilter {
    /// Any resolution, the best one first.
    Any,
    /// Only this one. `Only(Resolution::Unknown)` takes only a release that states none.
    Only(Resolution),
    /// A named resolution and format preference.
    Profile(Profile),
    /// A choice with additional release filters.
    Custom(std::sync::Arc<crate::formats::Custom>),
}

impl ResolutionFilter {
    /// The wanted resolution, if the choice sets one.
    pub fn cutoff(&self) -> Option<Resolution> {
        match self {
            Self::Any => None,
            Self::Only(resolution) => Some(*resolution),
            Self::Custom(custom) => custom.base.cutoff(),
            Self::Profile(profile) => Some(profile.cutoff()),
        }
    }
    /// Whether a picture falls below the requested resolution.
    pub fn below(&self, resolution: Resolution) -> bool {
        self.cutoff().is_some_and(|wanted| resolution < wanted)
    }
}

impl fmt::Display for ResolutionFilter {
    /// `any`, or the resolution it takes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolutionFilter::Any => f.write_str("any"),
            ResolutionFilter::Profile(profile) => f.write_str(profile.key()),
            Self::Custom(custom) => write!(f, "{}|{}", custom.base, custom.rules),
            ResolutionFilter::Only(resolution) => write!(f, "{resolution}"),
        }
    }
}

impl FromStr for ResolutionFilter {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, in any case.
    fn from_str(text: &str) -> Result<Self, TextError> {
        if let Some((base, extra)) = text.split_once('|') {
            let rules = crate::formats::Rules::parse(extra)
                .ok_or_else(|| TextError::new("release rules", text))?;
            return Ok(base.parse::<Self>()?.with_rules(rules));
        }
        if text.eq_ignore_ascii_case("any") {
            return Ok(ResolutionFilter::Any);
        }
        if let Some(profile) = Profile::ALL
            .into_iter()
            .find(|p| p.key().eq_ignore_ascii_case(text))
        {
            return Ok(Self::Profile(profile));
        }
        text.parse()
            .map(ResolutionFilter::Only)
            .map_err(|_| TextError::new("a resolution filter", text))
    }
}

/// The show a release must belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    /// The keys, made with [`crate::title::key`], of the titles that mean this show and no other.
    /// An empty key matches nothing.
    pub keys: Vec<String>,
    /// The titles that do not mean this show by themselves. A title is in `keys` or here.
    pub doubtful: Vec<Doubtful>,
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
    /// What it is wanted in.
    pub wish: Wish,
}

/// A title of a show that a release may have and be of another show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doubtful {
    /// Its key, made with [`crate::title::key`].
    pub key: String,
    /// The other watched shows that have it. None for a title that means no show by itself, being
    /// too short or too common.
    pub namesakes: Vec<Namesake>,
}

/// What tells another show of the same title from this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Namesake {
    /// The year of its first episode.
    pub year: Option<u16>,
    /// The country of its network, as ISO 3166 gives it.
    pub country: Option<String>,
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
    /// The episodes wanted that have no file, as `(season, number)`.
    pub episodes: BTreeSet<(u16, u16)>,
    /// The episodes with a file that a better one may replace, each with its file. One that has a
    /// file and is not here keeps it.
    pub held: BTreeMap<(u16, u16), Held>,
    /// The season facts, by season number.
    pub seasons: BTreeMap<u16, SeasonFacts>,
    /// How the show's releases number its episodes, and which episodes the numbers are.
    pub numbers: Numbers,
}

/// A release as the third rule of [`choose`] asks of it: what its picture would bring at a moment.
#[derive(Clone, Copy)]
struct Gain<'a> {
    wants: &'a Wants,
    wish: &'a Wish,
    picture: Picture,
    score: Option<i32>,
    now: i64,
}

impl Gain<'_> {
    /// Whether the episode gains by the release: it is wanted, or has a file the release beats.
    fn has(self, episode: &(u16, u16)) -> bool {
        self.wants.episodes.contains(episode)
            || (self.wants.held.get(episode)).is_some_and(|held| {
                self.wish
                    .beats_scored(self.picture, self.score, held, self.now)
            })
    }

    /// The episodes a pack of the whole `season` would give: those that gain, when the season has
    /// fully aired and every monitored episode of it gains.
    fn pack(self, season: u16) -> Option<Vec<(u16, u16)>> {
        if let Some(pack) = self.wants.numbers.mapped_pack(season) {
            let gains = pack.iter().all(|key| {
                self.has(key) && self.wants.seasons.get(&key.0).is_some_and(|s| s.aired)
            });
            return (!pack.is_empty() && gains).then(|| pack.to_vec());
        }
        let facts = self.wants.seasons.get(&season)?;
        let of_season = (season, 0)..=(season, u16::MAX);
        let held = self.wants.held.range(of_season.clone()).map(|(key, _)| key);
        let known: BTreeSet<(u16, u16)> = (self.wants.episodes.range(of_season))
            .chain(held)
            .copied()
            .collect();
        let gaining: Vec<(u16, u16)> = known.into_iter().filter(|key| self.has(key)).collect();
        let all = usize::try_from(facts.monitored).is_ok_and(|all| all == gaining.len());
        (facts.aired && !gaining.is_empty() && all).then_some(gaining)
    }

    /// The episodes the release, posted at `posted`, gives, when every one it covers gains.
    fn episodes(self, release: &Release, posted: Option<i64>) -> Option<Vec<(u16, u16)>> {
        if let Numbering::Season { season } = release.numbering {
            return self.pack(season);
        }
        let covered = self.wants.numbers.episodes(release, posted)?;
        covered.iter().all(|key| self.has(key)).then_some(covered)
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
    /// The item's `tmdbid`.
    pub tmdb: Option<u32>,
    /// The item's `imdbid`, without its `tt`.
    pub imdb: Option<u32>,
    /// Whether this title failed before.
    pub blocked: bool,
}

/// An offer to grab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// The offer's index in the slice given to [`choose`].
    pub offer: usize,
    /// The episodes it brings a file or a better one for, as `(season, number)`, in order.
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
/// 1. Its title parses as one of a show numbered as this one is ([`parse_as`]), and its numbering
///    is one answer: the episodes [`Numbers::episodes`] says, or a season.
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
///    it. A title that is [doubtful](Show::doubtful) is this show only when an equal id says so, or
///    when the year or the country it names is this show's and no namesake's. A release that has
///    nothing but an absolute number needs a title of the show, an equal id or not:
///    `Show Second Season - 05` has the ids of `Show`, and is not its fifth episode.
/// 3. Every episode it covers gains by it: it is wanted, or it has a file that the offer
///    [beats](Wish::beats) at `now`, in unix seconds. A season pack also needs its season fully
///    aired and every monitored episode of it to gain.
/// 4. The show's [`Wish`] takes its resolution.
/// 5. Its title is not blocked.
///
/// The accepted offers are ranked, best first, by: the picture ([`Wish::rank`]: resolution, then
/// source, then revision), the number of episodes that gain, the indexer's priority (lower
/// first), and the oldest post (an unknown time last). The picture comes before the revision, as in Sonarr: a `PROPER` 480p is
/// not a 1080p WEB-DL. What those leave equal keeps the order of `offers`. Walking that order,
/// an offer is picked only when none of its episodes is in an earlier pick.
pub fn choose(show: &Show, wants: &Wants, offers: &[Offer], now: i64) -> Vec<Pick> {
    choose_with_history(show, wants, offers, now, |_| 0)
}

/// Like [`choose`], with an optional tie-break from prior downloads before posting date.
/// The callback sees only eligible releases and never changes the upgrade cutoff.
pub fn choose_with_history(
    show: &Show,
    wants: &Wants,
    offers: &[Offer],
    now: i64,
    history: impl Fn(&Offer) -> i8,
) -> Vec<Pick> {
    let mut candidates: Vec<Candidate> = offers
        .iter()
        .enumerate()
        .filter_map(|(index, offer)| {
            let mut candidate = Candidate::accept(index, offer, show, wants, now).ok()?;
            candidate.rank = candidate.rank.with_history(history(offer));
            Some(candidate)
        })
        .collect();
    candidates.sort_by_key(|candidate| (candidate.rank, candidate.offer));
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
            quality: candidate.picture.quality,
            revision: candidate.picture.revision,
        });
    }
    picks
}

/// Whether the offer is a release of `show` numbered as `numbers` says the show is, wanted or not:
/// what the first two rules of [`choose`] take, whatever its episodes are.
pub fn is_numbered_release(show: &Show, numbers: &Numbers, offer: &Offer) -> bool {
    numbered_release(show, numbers, offer).is_some()
}

/// The release the offer's title reads as, when it is of the show.
fn numbered_release(show: &Show, numbers: &Numbers, offer: &Offer) -> Option<Release> {
    // Before the title is read: a feed is compared with every show, and an id rules out all but one.
    let same_id = same_id(show, offer);
    if same_id == Some(false) {
        return None;
    }
    let release = parse_as(&offer.title, numbers.scheme())?;
    let needs_title = match release.numbering {
        // The reader of a show numbered by seasons reads a day too, and the show has none.
        Numbering::Daily(_) if numbers.scheme() != Scheme::Daily => return None,
        Numbering::Absolute(_) => true,
        _ => false,
    };
    let is_this_show = match same_id {
        Some(_) => !needs_title || titled(show, &release) != Titled::No,
        None => titled(show, &release) == Titled::Yes,
    };
    is_this_show.then_some(release)
}

/// Why the automatic picker passed over an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// No matching title, identifier, year or numbering.
    Identity,
    /// An unwanted movie release such as a leak, extra or disc.
    Flaw(crate::movie::Flaw),
    /// A dub in a language the profile did not ask for.
    Dubbed,
    /// A release that failed before.
    Blocked,
    /// Outside the resolutions allowed by this profile.
    Resolution,
    /// The season has not finished airing.
    Unaired,
    /// Some of the covered episodes are missing from the monitored set or would not improve.
    Coverage,
    /// The current file would stay.
    Held,
    /// Outside a custom limit.
    Format(crate::formats::Refusal),
}

/// The picture, format score and number of episodes that would gain, before ranking.
pub fn assess(
    show: &Show,
    wants: &Wants,
    offer: &Offer,
    now: i64,
) -> Result<(Picture, i32, usize), Rejection> {
    let candidate = evaluate(show, wants, offer, now)?;
    Ok((
        candidate.picture,
        candidate.rank.score(),
        candidate.episodes.len(),
    ))
}

/// Evaluate an offer with the same rules and coverage used when choosing a set of releases.
pub fn evaluate(
    show: &Show,
    wants: &Wants,
    offer: &Offer,
    now: i64,
) -> Result<Candidate, Rejection> {
    Candidate::accept(0, offer, show, wants, now)
}

/// The earliest time a delayed release would satisfy each episode, checking all other
/// rules including the upgrade window at that time.
pub fn delayed(
    show: &Show,
    wants: &Wants,
    offers: &[Offer],
    now: i64,
) -> BTreeMap<(u16, u16), i64> {
    let rules = show.wish.resolution.rules();
    let mut times = BTreeMap::new();
    if rules.delay() > 0 {
        for offer in offers {
            if let Some(at) = rules.delayed_until(offer, now)
                && let Ok(pick) = Candidate::accept(0, offer, show, wants, at)
            {
                for key in pick.episodes {
                    let first = times.entry(key).or_insert(at);
                    *first = (*first).min(at);
                }
            }
        }
    }
    times
}

/// An offer that passed every rule.
#[derive(Debug)]
pub struct Candidate {
    offer: usize,
    /// All episodes that would gain from the release.
    pub episodes: Vec<(u16, u16)>,
    /// The parsed quality and revision.
    pub picture: Picture,
    /// Its place in the watcher's order.
    pub rank: Rank,
}

impl Candidate {
    fn accept(
        index: usize,
        offer: &Offer,
        show: &Show,
        wants: &Wants,
        now: i64,
    ) -> Result<Candidate, Rejection> {
        let release = numbered_release(show, &wants.numbers, offer).ok_or(Rejection::Identity)?;
        let picture = Picture {
            quality: release.quality,
            revision: release.revision,
        };
        if offer.blocked {
            return Err(Rejection::Blocked);
        }
        if !show.wish.takes(picture.quality.resolution) {
            return Err(Rejection::Resolution);
        }
        if let Numbering::Season { season } = release.numbering
            && wants.numbers.mapped_pack(season).is_none()
            && wants.seasons.get(&season).is_some_and(|facts| !facts.aired)
        {
            return Err(Rejection::Unaired);
        }
        let format = show.wish.format(offer, now);
        let gain = Gain {
            score: format.as_ref().ok().map(|(Reverse(score), _, _)| *score),
            wants,
            wish: &show.wish,
            picture,
            now,
        };
        let episodes = gain
            .episodes(&release, offer.posted)
            .ok_or(Rejection::Coverage)?;
        let rank = show
            .wish
            .offer_rank(picture, format.map_err(Rejection::Format)?)
            .for_offer(offer, episodes.len());
        Ok(Candidate {
            offer: index,
            episodes,
            picture,
            rank,
        })
    }
}

/// Whether an id of a kind that both the offer and the show have is equal. `None` when they share no
/// kind.
fn same_id(show: &Show, offer: &Offer) -> Option<bool> {
    let compared: Vec<bool> = [(offer.tvdb, show.tvdb), (offer.tvmaze, show.tvmaze)]
        .into_iter()
        .filter_map(|(item, show)| Some(item? == show?))
        .collect();
    (!compared.is_empty()).then(|| compared.contains(&true))
}

/// Whether the title of a release is the show's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Titled {
    Yes,
    /// It is, and it may be another show's: an id has to agree.
    Doubtful,
    No,
}

fn titled(show: &Show, release: &Release) -> Titled {
    let name = Name::new(&release.show);
    if name.key.is_empty() || name.year.is_some_and(|year| show.year != Some(year)) {
        return Titled::No;
    }
    let of_country =
        (name.without_country.as_ref()).filter(|_| name.country == show.country.as_deref());
    if show.keys.contains(&name.key) || of_country.is_some_and(|key| show.keys.contains(key)) {
        return Titled::Yes;
    }
    let told = |doubtful: &Doubtful| {
        let namesakes = &doubtful.namesakes;
        let by_year = name.year.is_some() && namesakes.iter().all(|other| other.year != name.year);
        let by_country = of_country == Some(&doubtful.key)
            && (namesakes.iter()).all(|other| other.country.as_deref() != name.country);
        !namesakes.is_empty() && (by_year || by_country)
    };
    let mut doubtful = (show.doubtful.iter())
        .filter(|doubtful| doubtful.key == name.key || of_country == Some(&doubtful.key))
        .peekable();
    if doubtful.peek().is_none() {
        Titled::No
    } else if doubtful.any(told) {
        Titled::Yes
    } else {
        Titled::Doubtful
    }
}
