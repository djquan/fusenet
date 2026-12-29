//! What may be taken for an episode or a movie, and what replaces the file it has.

use std::cmp::Reverse;

use crate::choose::{Offer, ResolutionFilter};
use crate::{Quality, Resolution, Source};

/// How long after its first file an episode or a movie is upgraded, in seconds: 14 days.
pub const WINDOW_SECS: i64 = 14 * 86_400;

/// The first preference that separates two eligible releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    Resolution,
    Score,
    Format,
    Size,
    Source,
    Revision,
    Coverage,
    Indexer,
    History,
    Posted,
    Order,
}

/// The sort key shared by the watcher and the release comparison. Smaller wins.
/// Equal keys keep the original order of the offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    resolution: Reverse<u8>,
    score: Reverse<i32>,
    format_fallback: bool,
    size: u64,
    source_fallback: bool,
    source: u8,
    revision: Reverse<u8>,
    coverage: Reverse<usize>,
    priority: u8,
    history: Reverse<i8>,
    posted: i64,
}

impl Rank {
    /// The sum of the matching custom format weights.
    pub fn score(self) -> i32 {
        self.score.0
    }

    /// The first field that differs, in sort order.
    pub fn decider(self, other: Self) -> Preference {
        if self.resolution != other.resolution {
            Preference::Resolution
        } else if self.score != other.score {
            Preference::Score
        } else if self.format_fallback != other.format_fallback {
            Preference::Format
        } else if self.size != other.size {
            Preference::Size
        } else if (self.source_fallback, self.source) != (other.source_fallback, other.source) {
            Preference::Source
        } else if self.revision != other.revision {
            Preference::Revision
        } else if self.coverage != other.coverage {
            Preference::Coverage
        } else if self.priority != other.priority {
            Preference::Indexer
        } else if self.history != other.history {
            Preference::History
        } else if self.posted != other.posted {
            Preference::Posted
        } else {
            Preference::Order
        }
    }

    /// Prefer the better local track record only after every picture,
    /// coverage and explicit indexer preference. Zero is neutral.
    pub fn with_history(mut self, score: i8) -> Self {
        self.history = Reverse(score);
        self
    }

    pub(crate) fn for_offer(mut self, offer: &Offer, coverage: usize) -> Self {
        self.coverage = Reverse(coverage);
        self.priority = offer.priority;
        self.posted = offer.posted.unwrap_or(i64::MAX);
        self
    }
}

/// What a show or a movie is wanted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wish {
    /// The resolution wanted.
    pub resolution: ResolutionFilter,
    /// Whether a lower resolution is taken until the wanted one is found, and a file gives way to
    /// a better one for [`WINDOW_SECS`].
    pub upgrade: bool,
}

/// What a release says of its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// Its resolution and source.
    pub quality: Quality,
    /// 1, 2 for `PROPER` and `REPACK`, 3 for `REAL.PROPER`.
    pub revision: u8,
}

/// The file an episode or a movie has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// The original release's current format points, when it is known and scoring upgrades are on.
    pub score: Option<i32>,
    /// What the release it came from said.
    pub picture: Picture,
    /// When the first file of the episode or the movie arrived, in unix seconds. `None` for a
    /// file that was found in the library, which is upgraded only when a person asks.
    pub first: Option<i64>,
    /// Whether a person asked for another file in its place.
    pub replace: bool,
}

impl Wish {
    /// Whether a release of `resolution` may be taken: the wanted one, and with upgrades every
    /// lower one too. A release that states none may be of any, so it is not a lower one.
    pub fn takes(&self, resolution: Resolution) -> bool {
        match self.resolution.cutoff() {
            None => true,
            Some(wanted) => {
                resolution == wanted
                    || (self.upgrade && resolution != Resolution::Unknown && resolution < wanted)
            }
        }
    }

    /// Whether a release of `offer` replaces the file `held` at `now`, in unix seconds. The wish
    /// has to [take](Self::takes) it, and:
    ///
    /// - for a file a person asked to replace, it is of the file's resolution at least, or of the
    ///   wanted one;
    /// - else the wish has upgrades, the file's window is open, and it is of a higher resolution
    ///   than a file that is below the wanted one, or a later revision of the file's own quality.
    ///
    /// A better source of the same resolution replaces nothing: the wanted resolution is where an
    /// upgrade ends.
    pub fn beats(&self, offer: Picture, held: &Held, now: i64) -> bool {
        let (new, old) = (offer.quality.resolution, held.picture.quality.resolution);
        if !self.takes(new) {
            return false;
        }
        if held.replace {
            return new >= old || self.resolution.cutoff() == Some(new);
        }
        if !self.may_give_way(held, now) {
            return false;
        }
        let larger = self.resolution.cutoff().is_some() && new > old;
        let fixed = offer.quality == held.picture.quality && offer.revision > held.picture.revision;
        larger || fixed
    }

    /// Also permits a strictly higher score at the same resolution inside the upgrade
    /// window. A score cannot undo a revision or start a cycle of equal-score replacements.
    pub fn beats_scored(&self, offer: Picture, score: Option<i32>, held: &Held, now: i64) -> bool {
        self.beats(offer, held, now)
            || (self.may_give_way(held, now)
                && self.below_score(held)
                && offer.quality.resolution == held.picture.quality.resolution
                && offer.revision >= held.picture.revision
                && score > held.score)
    }

    fn below_score(&self, held: &Held) -> bool {
        self.takes(held.picture.quality.resolution)
            && held
                .score
                .zip(self.resolution.rules().score_cutoff())
                .is_some_and(|(score, target)| score < target)
    }

    /// Whether some release could replace the file `held` at `now`: a person asked for another, or
    /// the wish has upgrades and the file's window is open.
    pub fn may_give_way(&self, held: &Held, now: i64) -> bool {
        let open = held.first.is_some_and(|first| {
            now < first.saturating_add(i64::from(self.resolution.rules().days()) * 86_400)
        });
        held.replace || (self.upgrade && open)
    }

    /// Whether a better file than `held` is searched for, and not only taken when a feed lists it:
    /// a person asked for another, or the file [may give way](Self::may_give_way) and is below the
    /// wanted resolution or format score.
    pub fn seeks(&self, held: &Held, now: i64) -> bool {
        let below = self.resolution.below(held.picture.quality.resolution);
        self.may_give_way(held, now) && (held.replace || below || self.below_score(held))
    }

    /// The order releases are taken in, the smallest first: by resolution (from the wanted one
    /// down, or for any 1080p, 720p, 2160p, 576p, 480p, none stated), then source (remux,
    /// Blu-ray, WEB-DL, WEBRip, TV, none stated), then revision.
    pub fn rank(&self, picture: Picture) -> impl Ord + use<> {
        self.offer_rank(picture, (Reverse(0), false, 0))
    }

    pub(crate) fn format(
        &self,
        offer: &Offer,
        now: i64,
    ) -> Result<(Reverse<i32>, bool, u64), crate::formats::Refusal> {
        let score = self.resolution.rules().score(offer, now)?;
        let (fallback, size) = match self.resolution.base() {
            ResolutionFilter::Profile(profile) => profile.format(offer),
            _ => (false, 0),
        };
        let size = if self.resolution.rules().preferences().smaller {
            if offer.size == 0 {
                u64::MAX
            } else {
                offer.size
            }
        } else {
            size
        };
        Ok((Reverse(score), fallback, size))
    }

    pub(crate) fn offer_rank(
        &self,
        picture: Picture,
        (score, format_fallback, size): (Reverse<i32>, bool, u64),
    ) -> Rank {
        let Picture { quality, revision } = picture;
        let resolution = match self.resolution.base() {
            ResolutionFilter::Any => liked(quality.resolution),
            _ => Reverse(quality.resolution as u8),
        };
        let fallback = matches!(self.resolution.base(), ResolutionFilter::Profile(profile) if !profile.prefers(quality.source));
        Rank {
            resolution,
            score,
            format_fallback,
            size,
            source_fallback: fallback,
            source: source_rank(quality.source),
            revision: Reverse(revision),
            coverage: Reverse(0),
            priority: 0,
            history: Reverse(0),
            posted: 0,
        }
    }
}

/// How well a resolution is liked when any is taken.
fn liked(resolution: Resolution) -> Reverse<u8> {
    Reverse(match resolution {
        Resolution::R1080 => 5,
        Resolution::R720 => 4,
        Resolution::R2160 => 3,
        Resolution::R576 => 2,
        Resolution::R480 => 1,
        Resolution::Unknown => 0,
    })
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
