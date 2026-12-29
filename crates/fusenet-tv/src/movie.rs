//! Movies: reading a release name, the key two titles are compared by, and the choice of the
//! release to grab.
//!
//! ```text
//!   Blade.Runner.2049.2017.German.DL.1080p.BluRay.x264-GRP
//!   └── title ──────┘ year └── says of the picture, the cut, the language ──┘
//! ```

use crate::choose::{Offer, Rejection};
use crate::upgrade::{Held, Picture, Rank, Wish};
use crate::{AirDate, Quality, Resolution, Source, title};
use std::cmp::Reverse;

/// The longest name [`parse`] reads, in bytes.
pub const MAX_NAME_BYTES: usize = 1024;

/// What a scene or P2P name says of a movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieRelease {
    /// The words before the year, or before the first word of the picture when no year is there,
    /// as written.
    pub title: String,
    /// The year it names.
    pub year: Option<u16>,
    /// The picture size and source.
    pub quality: Quality,
    /// 1, 2 for `PROPER` and `REPACK`, 3 for `REAL.PROPER`.
    pub revision: u8,
    /// Why nobody wants it, said after the year.
    pub flaw: Option<Flaw>,
    /// The same, said in the words of the title: `Movie.TS.2024`, `The.Matrix.Trilogy.1999`. It
    /// says nothing of a movie whose own title has the word.
    pub title_flaw: Option<Flaw>,
    /// Whether it names a language, and neither English beside it nor several.
    pub dubbed: bool,
}

/// Why a release is never taken, whatever else it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flaw {
    /// Filmed in a cinema, copied from a reel, or not for sale: cam, telesync, telecine,
    /// screener, workprint.
    Leaked,
    /// For a 3D screen.
    ThreeD,
    /// The files of a disc, which hold no video a library takes.
    Disc,
    /// Several movies, or a series.
    Several,
    /// Not the movie: a trailer, the extras, the soundtrack.
    Extra,
}

/// A movie as the choice of a release reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// TMDB's id.
    pub tmdb: u32,
    /// IMDb's id, without its `tt`.
    pub imdb: Option<u32>,
    /// The title, and the title in the movie's own language.
    pub titles: Vec<String>,
    /// The year it came out.
    pub year: Option<u16>,
    /// The year it had before TMDB last moved it.
    pub year_was: Option<u16>,
    /// Whether its own language is another than English, so that a release may name one.
    pub foreign: bool,
    /// What it is wanted in.
    pub wish: Wish,
}

/// The offer to grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// The offer's index in the slice given to [`choose`].
    pub offer: usize,
    /// What its name says of the picture.
    pub picture: Picture,
}

/// An offer whose name reads as a movie's, with what comparing it with a movie needs: the newest
/// releases of an indexer are read once and compared with every movie that is wanted.
#[derive(Debug, Clone)]
pub struct Listed<'a> {
    /// The offer's index in the slice given to [`read`].
    index: usize,
    offer: &'a Offer,
    release: MovieRelease,
    /// The [`key`] of each title the name may stand for.
    keys: Vec<String>,
    /// The key of the title and the year as one, which is a title that ends in a year.
    with_year: Option<String>,
}

/// The offers whose names read as a movie's and have no [`Flaw`] ([`parse`]).
pub fn read(offers: &[Offer]) -> Vec<Listed<'_>> {
    let mut listed = read_all(offers);
    listed.retain(|listed| listed.release.flaw.is_none());
    listed
}

fn read_all(offers: &[Offer]) -> Vec<Listed<'_>> {
    offers
        .iter()
        .enumerate()
        .filter_map(|(index, offer)| {
            let release = parse(&offer.title)?;
            Some(Listed {
                index,
                offer,
                keys: titles_of(&release.title)
                    .iter()
                    .map(|title| key(title))
                    .collect(),
                with_year: release
                    .year
                    .map(|year| key(&format!("{} {year}", release.title))),
                release,
            })
        })
        .collect()
}

/// The best of the offers that may be taken for `movie`, which has the file `held`, at `now` in
/// unix seconds.
///
/// An offer may be taken when every rule holds:
///
/// 1. Its name reads as a movie's ([`parse`]), and has no [`Flaw`].
/// 2. It is this movie. When the two share a kind of id, one has to be equal, and the year the name
///    gives, if any, within one of the movie's. Else the title is the movie's or its original
///    one by [`key`], and the year is the movie's, now or before it was last moved. A name with no
///    year needs an id.
/// 3. It names no language of a dub, or the movie is foreign.
/// 4. The [`Wish`] takes its resolution, or it beats the file.
/// 5. Its name is not blocked.
///
/// The best is the first by picture ([`Wish::rank`]), then by the indexer's priority, then the
/// oldest.
pub fn choose(movie: &Wanted, held: Option<&Held>, offers: &[Offer], now: i64) -> Option<Pick> {
    choose_listed(
        movie,
        held,
        &read(offers),
        |index| offers[index].blocked,
        now,
    )
}

/// [`choose`] of offers that were [read](read), without those `is_out` names by their index.
pub fn choose_listed(
    movie: &Wanted,
    held: Option<&Held>,
    listed: &[Listed<'_>],
    is_out: impl Fn(usize) -> bool,
    now: i64,
) -> Option<Pick> {
    choose_listed_with_history(movie, held, listed, is_out, now, |_| 0)
}

/// Like [`choose_listed`], with a local track record to break ties before posting date.
pub fn choose_listed_with_history(
    movie: &Wanted,
    held: Option<&Held>,
    listed: &[Listed<'_>],
    is_out: impl Fn(usize) -> bool,
    now: i64,
    history: impl Fn(&Offer) -> i8,
) -> Option<Pick> {
    let keys = movie.keys();
    listed
        .iter()
        .filter_map(|listed| {
            let (picture, format) = listed.assess(movie, &keys, held, &is_out, now).ok()?;
            Some((listed, picture, format))
        })
        .min_by_key(|(listed, picture, format)| {
            (
                movie
                    .wish
                    .offer_rank(*picture, *format)
                    .for_offer(listed.offer, 1)
                    .with_history(history(listed.offer)),
                listed.index,
            )
        })
        .map(|(listed, picture, _)| Pick {
            offer: listed.index,
            picture,
        })
}

/// The earliest time a delayed release would pass the movie's other rules, including
/// its upgrade window. A later search must check eligibility afresh.
pub fn delayed(
    movie: &Wanted,
    held: Option<&Held>,
    listed: &[Listed<'_>],
    is_out: impl Fn(usize) -> bool,
    now: i64,
) -> Option<i64> {
    let rules = movie.wish.resolution.rules();
    if rules.delay() == 0 {
        return None;
    }
    let keys = movie.keys();
    listed
        .iter()
        .filter_map(|listed| {
            let at = rules.delayed_until(listed.offer, now)?;
            listed.assess(movie, &keys, held, &is_out, at).ok()?;
            Some(at)
        })
        .min()
}

/// The picture and format score the picker would rank, or the rule the release fails.
pub fn assess(
    movie: &Wanted,
    held: Option<&Held>,
    offer: &Offer,
    now: i64,
) -> Result<(Picture, i32), Rejection> {
    evaluate(movie, held, offer, now).map(|(picture, rank)| (picture, rank.score()))
}

/// Evaluate a release and retain the same sort key used by the watcher.
pub fn evaluate(
    movie: &Wanted,
    held: Option<&Held>,
    offer: &Offer,
    now: i64,
) -> Result<(Picture, Rank), Rejection> {
    let listed = read_all(std::slice::from_ref(offer))
        .pop()
        .ok_or(Rejection::Identity)?;
    let (picture, format) = listed.assess(movie, &movie.keys(), held, &|_| offer.blocked, now)?;
    Ok((
        picture,
        movie.wish.offer_rank(picture, format).for_offer(offer, 1),
    ))
}

type RankedPicture = (Picture, (Reverse<i32>, bool, u64));

impl Listed<'_> {
    fn allowed_language(&self, movie: &Wanted) -> bool {
        movie.foreign
            || !self.release.dubbed
            || movie.wish.resolution.rules().permits_dub(&self.offer.title)
    }

    fn assess(
        &self,
        movie: &Wanted,
        keys: &[String],
        held: Option<&Held>,
        is_out: &impl Fn(usize) -> bool,
        now: i64,
    ) -> Result<RankedPicture, Rejection> {
        if let Some(flaw) = self.release.flaw {
            return Err(Rejection::Flaw(flaw));
        }
        if !self.is_of(movie, keys) {
            return Err(Rejection::Identity);
        }
        if !self.allowed_language(movie) {
            return Err(Rejection::Dubbed);
        }
        if is_out(self.index) {
            return Err(Rejection::Blocked);
        }
        let picture = Picture {
            quality: self.release.quality,
            revision: self.release.revision,
        };
        if !movie.wish.takes(picture.quality.resolution) {
            return Err(Rejection::Resolution);
        }
        let format = movie.wish.format(self.offer, now);
        let score = format.as_ref().ok().map(|(Reverse(score), _, _)| *score);
        if held.is_some_and(|file| !movie.wish.beats_scored(picture, score, file, now)) {
            return Err(Rejection::Held);
        }
        Ok((picture, format.map_err(Rejection::Format)?))
    }
}

/// What the name of a release says of its picture, when it can be the file of a movie: it reads as
/// a movie's ([`parse`]) and has no [`Flaw`].
pub fn picture_of(name: &str) -> Option<Picture> {
    let release = parse(name).filter(|release| release.flaw.is_none())?;
    Some(Picture {
        quality: release.quality,
        revision: release.revision,
    })
}

/// Why no release of a movie is taken though some are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Each is a [leak](Flaw::Leaked).
    Leaked,
    /// Every otherwise suitable release is in a resolution that is not wanted.
    Resolution,
}

/// Why none of the `offers` that are of `movie` is taken for it. `None` when there is another reason, or
/// no such offer.
pub fn refused(movie: &Wanted, offers: &[Offer]) -> Option<Refused> {
    let keys = movie.keys();
    let own = read_all(offers)
        .into_iter()
        .filter(|listed| listed.allowed_language(movie) && listed.is_of(movie, &keys));
    let mut reason = None;
    for listed in own {
        match listed.release.flaw {
            // A suitable release may be blocked or gone. Neither explanation
            // fits then, whatever else was listed.
            None if movie.wish.takes(listed.release.quality.resolution) => return None,
            None => reason = Some(Refused::Resolution),
            Some(Flaw::Leaked) if reason.is_none() => reason = Some(Refused::Leaked),
            _ => {}
        }
    }
    reason
}

/// For each of `offers`, which of `movies` it is a release of by the first two rules of [`choose`],
/// whatever the movie is wanted in. `None` when it is of none of them, or could be of more than one.
pub fn whose(movies: &[Wanted], offers: &[Offer]) -> Vec<Option<usize>> {
    let keys: Vec<Vec<String>> = movies.iter().map(Wanted::keys).collect();
    let mut found = vec![None; offers.len()];
    for listed in read(offers) {
        let mut of = (movies.iter().zip(&keys).enumerate())
            .filter(|(_, (movie, keys))| listed.is_of(movie, keys))
            .map(|(index, _)| index);
        if let (Some(only), None) = (of.next(), of.next()) {
            found[listed.index] = Some(only);
        }
    }
    found
}

impl Wanted {
    /// The [`key`] of each of its titles that has one.
    fn keys(&self) -> Vec<String> {
        self.titles
            .iter()
            .map(|title| key(title))
            .filter(|key| !key.is_empty())
            .collect()
    }
}

impl Listed<'_> {
    /// Whether it is `movie`, whose titles have the keys `keys`.
    fn is_of(&self, movie: &Wanted, keys: &[String]) -> bool {
        // `Blade.Runner.2049.1080p`: the year is the end of the title, and none is named.
        let year_is_title = self
            .with_year
            .as_ref()
            .is_some_and(|key| keys.contains(key));
        let year = self.release.year.filter(|_| !year_is_title);
        let named = year_is_title || self.keys.iter().any(|key| keys.contains(key));
        if self.release.title_flaw.is_some() && !named {
            return false;
        }
        let years = [movie.year, movie.year_was];
        let ids: Vec<bool> = [
            (self.offer.tmdb, Some(movie.tmdb)),
            (self.offer.imdb, movie.imdb),
        ]
        .into_iter()
        .filter_map(|(theirs, ours)| Some(theirs? == ours?))
        .collect();
        if ids.is_empty() {
            return named && year.is_some_and(|year| years.contains(&Some(year)));
        }
        let near = |year: u16| {
            let mut years = years.into_iter().flatten();
            movie.year.is_none() || years.any(|own| own.abs_diff(year) <= 1)
        };
        ids.contains(&true) && year.is_none_or(near)
    }
}

/// The titles a release's title may stand for: itself, each side of an `AKA`, and each of these
/// without the name of a cut at its end (`Blade Runner The Final Cut`).
fn titles_of(title: &str) -> Vec<String> {
    let words = words(title);
    let mut parts = vec![&words[..]];
    if words.iter().any(|word| word.text == "aka") {
        parts.extend(words.split(|word| word.text == "aka"));
    }
    let mut titles = Vec::new();
    for part in parts {
        for part in [part, &part[..part.len() - cut_name(part)]] {
            if let (Some(first), Some(last)) = (part.first(), part.last()) {
                titles.push(title[first.start..last.end].to_owned());
            }
        }
    }
    titles
}

/// The words that name a cut of a movie by themselves.
const CUTS: [&str; 12] = [
    "extended",
    "unrated",
    "uncut",
    "theatrical",
    "remastered",
    "remaster",
    "restored",
    "imax",
    "criterion",
    "colorized",
    "redux",
    "uncensored",
];

/// The words that name one beside others.
const OF_A_CUT: [&str; 20] = [
    "the",
    "s",
    "final",
    "special",
    "ultimate",
    "directors",
    "director",
    "cut",
    "edition",
    "version",
    "open",
    "matte",
    "limited",
    "deluxe",
    "definitive",
    "collectors",
    "collector",
    "anniversary",
    "4k",
    "digitally",
];

fn is_cut_word(word: &str) -> bool {
    let ordinal = word.strip_suffix("th").or_else(|| word.strip_suffix("st"));
    CUTS.contains(&word)
        || OF_A_CUT.contains(&word)
        || ordinal.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// How many words at the end of `words` name a cut of the movie before them.
fn cut_name(words: &[Word]) -> usize {
    let run = words
        .iter()
        .rev()
        .take_while(|word| is_cut_word(&word.text))
        .count();
    let names = &words[words.len() - run..];
    let kind = |word: &Word| matches!(word.text.as_str(), "cut" | "edition" | "version");
    let is_cut = names.iter().any(|word| CUTS.contains(&word.text.as_str()))
        || (run > 1 && names.last().is_some_and(kind));
    if is_cut && run < words.len() { run } else { 0 }
}

/// The key two titles of movies are compared by: the letters and digits of the title, folded as
/// [`title::key`] folds them, with what release names write in more than one way written in one.
/// `and` and `&` are left out, as are `the`, `a` and `an` at the start; a number is its digits,
/// from words, from Roman numerals and after `part`, `volume` or `chapter` from a lone `I`, `V` or
/// `X`; `Vol` and `Pt` are whole; and `ae`, `oe` and `ue` are the letter without its mark. A
/// year stays, as it tells `Wonder Woman` from `Wonder Woman 1984`.
///
/// A title of nothing but punctuation gives an empty key, which is the key of no movie.
pub fn key(title: &str) -> String {
    let plain: String = title
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}' | '\u{2018}' | '`' | '\u{b4}'))
        .collect();
    let words = words(&plain);
    let mut key = String::with_capacity(plain.len());
    let mut before = "";
    for (index, word) in words.iter().enumerate() {
        let text = word.text.as_str();
        let first = index == 0 && words.len() > 1;
        if text == "and" || (first && matches!(text, "the" | "a" | "an")) {
            continue;
        }
        let one = match (text, before) {
            ("vol", _) => "volume",
            ("pt", _) => "part",
            ("i", "part" | "pt" | "volume" | "vol" | "chapter") => "1",
            ("v", "part" | "pt" | "volume" | "vol" | "chapter") => "5",
            ("x", "part" | "pt" | "volume" | "vol" | "chapter") => "10",
            _ if index > 0 => digits_of(text),
            _ => text,
        };
        key.push_str(&title::key(one));
        before = text;
    }
    key.replace("ae", "a").replace("oe", "o").replace("ue", "u")
}

fn digits_of(word: &str) -> &str {
    match word {
        "one" => "1",
        "two" | "ii" => "2",
        "three" | "iii" => "3",
        "four" | "iv" => "4",
        "five" => "5",
        "six" | "vi" => "6",
        "seven" | "vii" => "7",
        "eight" | "viii" => "8",
        "nine" | "ix" => "9",
        "ten" => "10",
        "xi" => "11",
        "xii" => "12",
        "xiii" => "13",
        other => other,
    }
}

/// A run of letters and digits of a name, in lower case, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    text: String,
    start: usize,
    end: usize,
}

fn words(name: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut start = None;
    for (at, c) in name.char_indices().chain([(name.len(), ' ')]) {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                words.push(Word {
                    text: name[from..at].to_lowercase(),
                    start: from,
                    end: at,
                });
                start = None;
            }
            _ => {}
        }
    }
    words
}

/// Reads the name of a movie's release.
///
/// The picture begins at the first word that only a release name has (`1080p`, `BluRay`, `x264`,
/// `HDCAM`) and that has a word before it. The year is the last word of 1900 to 2099 before
/// it that has a word before it, so `Blade.Runner.2049.2017`, `1917.2019` and
/// `Wonder.Woman.1984.2020` are read right, or the one before that when only the name of a cut is
/// between the two (`The.Thing.1982.Remastered.2016`). With none there it is the first one after.
/// The title is what comes before the year, with a leading `[Group]` or web address taken off.
///
/// `None` when the name is longer than [`MAX_NAME_BYTES`], says nothing of a picture, or numbers an
/// episode or a season (`S01`, `S01E02`, `1x02`, `Season 2`, `2024.01.15`, or `Episode 5` or
/// ` - 05` after the year), wherever it does.
/// `Season` and a number just before the year is part of a title: `Open.Season.2.2008`.
pub fn parse(name: &str) -> Option<MovieRelease> {
    if name.len() > MAX_NAME_BYTES {
        return None;
    }
    let name = without_group(name);
    let words = words(name);
    if numbers_an_episode(name, &words) {
        return None;
    }
    let picture = (1..words.len()).find(|&at| is_of_picture(&words[at..]))?;
    let last = (1..picture).rev().find(|&at| year(&words[at]).is_some());
    let named = last.map(|mut at| {
        while let Some(before) = (1..at).rev().find(|&at| year(&words[at]).is_some()) {
            let between = &words[before + 1..at];
            if between.is_empty() || !between.iter().all(|word| is_cut_word(&word.text)) {
                break;
            }
            at = before;
        }
        at
    });
    let title_end = named.unwrap_or(picture);
    let year_at = named.or_else(|| (picture..words.len()).find(|&at| year(&words[at]).is_some()));
    let said = Said {
        name,
        words: &words,
    };
    let rest = title_end..words.len();
    Some(MovieRelease {
        title: name[words[0].start..words[title_end - 1].end].to_owned(),
        year: year_at.and_then(|at| year(&words[at])),
        quality: quality_of(&words[rest.clone()]),
        revision: revision_of(&words[rest.clone()]),
        flaw: said.flaw(rest.clone()),
        title_flaw: said
            .flaw(0..title_end)
            .or_else(|| said.years_run(title_end).then_some(Flaw::Several)),
        dubbed: is_dubbed(&words[rest]),
    })
}

/// A cut can come just before the year or among the tags after it.
/// Keep the same title boundary as the picker and exclude the trailing scene group.
pub(crate) fn edition_labels(name: &str) -> Option<&str> {
    let release = parse(name)?;
    let title = words(&release.title);
    let start = title
        .get(title.len() - cut_name(&title))
        .map_or(release.title.len(), |word| word.start);
    let rest = without_group(name);
    let (prefix, _) = rest.split_once(&release.title)?;
    let labels = rest.get(prefix.len() + start..)?;
    Some(match labels.rsplit_once('-') {
        Some((before, group)) if group.chars().all(char::is_alphanumeric) => before,
        _ => labels,
    })
}

/// `name` without the `[Group]` or the address of a site that begins it.
fn without_group(name: &str) -> &str {
    let edge = |c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-');
    let mut name = name.trim_start_matches(edge);
    while let Some(rest) = name.strip_prefix('[') {
        let Some(close) = rest.find(']') else { break };
        let after = rest[close + 1..].trim_start_matches(edge);
        if after.is_empty() {
            break;
        }
        name = after;
    }
    let is_site = name
        .get(..4)
        .is_some_and(|www| www.eq_ignore_ascii_case("www."));
    match name.split_once(" - ") {
        Some((site, rest)) if is_site && !site.contains(' ') => rest.trim_start_matches(edge),
        _ => name,
    }
}

fn year(word: &Word) -> Option<u16> {
    let digits = word.text.len() == 4 && word.text.bytes().all(|b| b.is_ascii_digit());
    digits
        .then(|| word.text.parse().ok())
        .flatten()
        .filter(|year| (1900..=2099).contains(year))
}

/// The number of a word of one to `most` digits.
fn number(word: &str, most: usize) -> Option<u16> {
    let digits = (1..=most).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| word.parse().ok()).flatten()
}

fn numbers_an_episode(name: &str, words: &[Word]) -> bool {
    (0..words.len()).any(|at| {
        let text = words[at].text.as_str();
        let next = |n: usize| words.get(at + n).map_or("", |word| word.text.as_str());
        let marked = text.strip_prefix('s').is_some_and(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let after = &rest[digits..];
            let episode = after
                .strip_prefix("ep")
                .or_else(|| after.strip_prefix('e'))
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            (1..=2).contains(&digits) && after.is_empty() || (1..=4).contains(&digits) && episode
        });
        let crossed = at > 0
            && text.split_once('x').is_some_and(|(season, episode)| {
                number(season, 2).is_some() && episode.len() > 1 && number(episode, 3).is_some()
            });
        let labelled = at > 0
            && ["ep", "e"].into_iter().any(|label| {
                text.strip_prefix(label)
                    .is_some_and(|n| n.len() > 1 && number(n, 4).is_some())
            });
        // Before the year it is a part of the title: `Star.Wars.Episode.4.1977`.
        let named = matches!(text, "episode" | "ep")
            && number(next(1), 4).is_some()
            && words[..at].iter().skip(1).any(|word| year(word).is_some());
        let season = matches!(
            text,
            "season" | "seasons" | "staffel" | "saison" | "temporada"
        ) && number(next(1), 2).is_some()
            && words.get(at + 2).is_none_or(|word| year(word).is_none());
        let dated = year(&words[at]).is_some_and(|year| {
            let two = |n| (next(n).len() == 2).then(|| next(n).parse().ok()).flatten();
            two(1)
                .zip(two(2))
                .is_some_and(|(month, day)| AirDate::new(year, month, day).is_some())
        });
        // `Show (2024) - 05`, as the releases of an anime are named.
        let counted = at > 0
            && year(&words[at]).is_some()
            && words.get(at + 1).is_some_and(|word| {
                let text = &word.text;
                let count = text
                    .split_once('v')
                    .map_or(text.as_str(), |(count, _)| count);
                name[words[at].end..word.start].ends_with(" - ") && number(count, 3).is_some()
            });
        marked || crossed || labelled || named || counted || season || dated
    })
}

/// Whether `words` begins with the words of `phrase`, written apart or, some or all of them, as
/// one: `blu ray` is `Blu-Ray` and `BluRay`.
fn starts_with(words: &[Word], phrase: &str) -> bool {
    let mut parts = phrase.split(' ').peekable();
    for word in words {
        let mut left = word.text.as_str();
        while !left.is_empty() {
            match parts.next().and_then(|part| left.strip_prefix(part)) {
                Some(rest) => left = rest,
                None => return false,
            }
        }
        if parts.peek().is_none() {
            return true;
        }
    }
    false
}

/// What only a release name has. A space is where a name may have a separator or nothing.
const PICTURE: [&str; 54] = [
    "480p",
    "480i",
    "540p",
    "576p",
    "576i",
    "720p",
    "1080p",
    "1080i",
    "1440p",
    "2160p",
    "4320p",
    "4k",
    "uhd",
    "1280x720",
    "1920x1080",
    "3840x2160",
    "blu ray",
    "bdrip",
    "brrip",
    "bd rip",
    "bdremux",
    "bdmux",
    "bdmv",
    "remux",
    "web dl",
    "web rip",
    "webmux",
    "webhd",
    "vodrip",
    "hdtv",
    "hdtvrip",
    "pdtv",
    "dvdrip",
    "dvd rip",
    "dvdr",
    "dvd5",
    "dvd9",
    "hd dvd",
    "hdrip",
    "hd rip",
    "vhsrip",
    "ldrip",
    "tvrip",
    "x264",
    "x265",
    "h 264",
    "h 265",
    "hevc",
    "xvid",
    "divx",
    "av1",
    "vp9",
    "vc 1",
    "avc",
];

fn is_of_picture(words: &[Word]) -> bool {
    PICTURE.iter().any(|pair| starts_with(words, pair)) || leaked(words) == Some(true)
}

/// Whether the first of `words` says that a release was filmed or leaked. `Some(false)` for a
/// word a title may have too (`Cam`, `TS`), `Some(true)` for one it does not (`HDCAM`,
/// `TELESYNC`).
fn leaked(words: &[Word]) -> Option<bool> {
    const ALONE: [&str; 9] = [
        "cam",
        "ts",
        "tc",
        "scr",
        "wp",
        "screener",
        "workprint",
        "work print",
        "r5",
    ];
    const ONLY: [&str; 11] = [
        "telesync",
        "tele sync",
        "telecine",
        "tele cine",
        "pdvd",
        "pre dvd",
        "pre dvdrip",
        "webscr",
        "webscreener",
        "dvscr",
        "brscr",
    ];
    const BEFORE: [&str; 5] = ["hd", "hq", "dvd", "bd", "vhs"];
    let is = |list: &[&str]| list.iter().any(|pair| starts_with(words, pair));
    if is(&ONLY) {
        return Some(true);
    }
    if is(&ALONE) {
        return Some(false);
    }
    let whole = words.first()?.text.as_str();
    // Revision numbers may follow the source directly (HDCAM2) or after a v (HDTSv2).
    let unnumbered = whole.trim_end_matches(|c: char| c.is_ascii_digit());
    let word = if unnumbered != whole {
        unnumbered.strip_suffix('v').unwrap_or(unnumbered)
    } else {
        whole
    };
    let word = word.strip_suffix("rip").unwrap_or(word);
    let bare = BEFORE
        .iter()
        .find_map(|before| word.strip_prefix(before))
        .unwrap_or(word);
    let source = bare == "predvd" || ONLY.contains(&bare) || ALONE.contains(&bare);
    (source && bare != whole).then_some(true)
}

struct Said<'a> {
    name: &'a str,
    words: &'a [Word],
}

impl Said<'_> {
    /// What the words of `at` say against the release.
    fn flaw(&self, at: std::ops::Range<usize>) -> Option<Flaw> {
        let words = &self.words[at.clone()];
        let any = |pairs: &[&str]| {
            (0..words.len()).any(|i| pairs.iter().any(|pair| starts_with(&words[i..], pair)))
        };
        if (0..words.len()).any(|i| leaked(&words[i..]).is_some()) {
            return Some(Flaw::Leaked);
        }
        if any(&[
            "3d", "hsbs", "h sbs", "half sbs", "fsbs", "sbs", "hou", "h ou", "half ou",
        ]) {
            return Some(Flaw::ThreeD);
        }
        if at.clone().any(|i| self.is_several(i)) {
            return Some(Flaw::Several);
        }
        if at.clone().any(|i| self.is_extra(i)) {
            return Some(Flaw::Extra);
        }
        let encoded = any(&[
            "x264", "x265", "h 264", "h 265", "720p", "remux", "bdremux", "mkv",
        ]);
        let copied = any(&["blu ray"]) && any(&["avc", "vc 1", "mvc", "mpeg 2"]);
        let disc = any(&[
            "complete blu ray",
            "complete uhd",
            "complete bd",
            "complete dvd",
            "full blu ray",
            "bdmv",
            "bdiso",
            "iso",
            "br disk",
            "bd25",
            "bd50",
            "bd66",
            "bd100",
            "dvdr",
            "dvd5",
            "dvd9",
        ]);
        (disc || (copied && !encoded)).then_some(Flaw::Disc)
    }

    fn text(&self, at: usize) -> &str {
        self.words.get(at).map_or("", |word| &word.text)
    }

    fn is_several(&self, at: usize) -> bool {
        const SEVERAL: [&str; 15] = [
            "trilogy",
            "duology",
            "quadrilogy",
            "tetralogy",
            "pentalogy",
            "hexalogy",
            "anthology",
            "saga",
            "boxset",
            "filmography",
            "movies",
            "miniseries",
            "movie pack",
            "box set",
            "double feature",
        ];
        let before = at.checked_sub(1).map_or("", |at| self.text(at));
        let text = self.text(at);
        let counted = number(before, 2)
            .zip(number(text, 2))
            .is_some_and(|(a, b)| a < b)
            && self.between(at) == "-";
        SEVERAL
            .iter()
            .any(|pair| starts_with(&self.words[at..], pair))
            || (matches!(text, "collection" | "collections") && before != "criterion")
            || (text == "series" && matches!(before, "mini" | "complete" | "tv"))
            || counted
    }

    /// Whether the word is of something that comes beside a movie, and not said to come with it.
    fn is_extra(&self, at: usize) -> bool {
        const EXTRAS: [&str; 20] = [
            "sample",
            "trailer",
            "trailers",
            "teaser",
            "featurette",
            "featurettes",
            "extras",
            "bonus",
            "soundtrack",
            "ost",
            "subpack",
            "making of",
            "deleted scenes",
            "fanedit",
            "fan edit",
            "rifftrax",
            "nfofix",
            "dirfix",
            "samplefix",
            "xxx",
        ];
        const WITH: [&str; 6] = ["with", "plus", "and", "incl", "including", "inc"];
        let with = at.checked_sub(1).is_some_and(|before| {
            WITH.contains(&self.text(before)) || self.between(at).contains(['+', '&'])
        });
        !with
            && EXTRAS
                .iter()
                .any(|pair| starts_with(&self.words[at..], pair))
    }

    /// What stands between the word at `at` and the one before it.
    fn between(&self, at: usize) -> &str {
        match at.checked_sub(1).zip(self.words.get(at)) {
            Some((before, word)) => &self.name[self.words[before].end..word.start],
            None => "",
        }
    }

    /// Whether the year at `at` ends a run of years: `1999-2003`.
    fn years_run(&self, at: usize) -> bool {
        at > 1
            && self
                .words
                .get(at)
                .and_then(year)
                .zip(year(&self.words[at - 1]))
                .is_some_and(|(last, first)| first < last)
            && self.between(at).trim() == "-"
    }
}

pub(crate) const LANGUAGES: [&str; 46] = [
    "german",
    "french",
    "truefrench",
    "vff",
    "vfq",
    "vostfr",
    "subfrench",
    "italian",
    "ita",
    "spanish",
    "castellano",
    "latino",
    "hindi",
    "tamil",
    "telugu",
    "malayalam",
    "kannada",
    "bengali",
    "punjabi",
    "russian",
    "rus",
    "ukrainian",
    "polish",
    "dutch",
    "flemish",
    "danish",
    "swedish",
    "norwegian",
    "finnish",
    "icelandic",
    "czech",
    "slovak",
    "hungarian",
    "romanian",
    "bulgarian",
    "turkish",
    "greek",
    "portuguese",
    "dublado",
    "korean",
    "japanese",
    "chinese",
    "mandarin",
    "cantonese",
    "thai",
    "dubbed",
];

/// Whether the words name a language, and neither English nor several beside it.
fn is_dubbed(words: &[Word]) -> bool {
    let several = words.iter().enumerate().any(|(at, word)| {
        let before = at.checked_sub(1).map_or("", |at| words[at].text.as_str());
        let text = word.text.as_str();
        text.starts_with("multi")
            || matches!(text, "dual" | "english" | "eng" | "ml")
            || (text == "dl" && before != "web")
    });
    !several
        && words
            .iter()
            .any(|word| LANGUAGES.contains(&word.text.as_str()))
}

fn quality_of(words: &[Word]) -> Quality {
    let any = |pairs: &[&str]| {
        (0..words.len()).any(|at| pairs.iter().any(|pair| starts_with(&words[at..], pair)))
    };
    let stated = words.iter().find_map(|word| {
        Some(match word.text.as_str() {
            "480p" | "480i" => Resolution::R480,
            "576p" | "576i" => Resolution::R576,
            "720p" | "1280x720" => Resolution::R720,
            "1080p" | "1080i" | "1920x1080" => Resolution::R1080,
            "2160p" | "3840x2160" => Resolution::R2160,
            _ => return None,
        })
    });
    // `4K.Remastered` is of the scan, and a Blu-ray made from it is of any size.
    let uhd = words.iter().enumerate().any(|(at, word)| {
        let scan = words.get(at + 1).is_some_and(|next| {
            next.text.starts_with("remaster") || matches!(next.text.as_str(), "restored" | "scan")
        });
        matches!(word.text.as_str(), "4k" | "uhd") && !scan
    });
    let disc = [
        "dvdrip", "dvd rip", "dvd", "dvdr", "dvd5", "dvd9", "vhsrip", "ldrip",
    ];
    let resolution = stated.unwrap_or(if uhd {
        Resolution::R2160
    } else if any(&disc) && !any(&["hd dvd"]) {
        Resolution::R480
    } else {
        Resolution::Unknown
    });
    let source = if words.iter().any(|word| word.text.ends_with("remux")) {
        Source::Remux
    } else if any(&[
        "blu ray", "bd", "bdrip", "bd rip", "brrip", "bdmux", "bdmv", "hd dvd",
    ]) {
        Source::Bluray
    } else if any(&["web rip", "hdrip", "hd rip", "vodrip"]) {
        Source::WebRip
    } else if any(&["web dl", "web", "webmux", "webhd"]) {
        Source::WebDl
    } else if any(&["hdtv", "hdtvrip", "pdtv", "tvrip"]) {
        Source::Tv
    } else {
        Source::Unknown
    };
    Quality { resolution, source }
}

fn revision_of(words: &[Word]) -> u8 {
    let again = |word: &Word| {
        let text = word.text.trim_end_matches(|c: char| c.is_ascii_digit());
        matches!(text, "proper" | "repack" | "rerip")
    };
    let real = words
        .windows(2)
        .any(|pair| pair[0].text == "real" && again(&pair[1]));
    match (real, words.iter().any(again)) {
        (true, _) => 3,
        (false, true) => 2,
        (false, false) => 1,
    }
}
