//! The key two show titles are compared by.

/// The key of a title: lowercase, `&` read as `and`, a Latin letter with a mark written as the
/// letter without it, every run of characters that are not letters or digits dropped, and a
/// last word that is a year (1900 to 2099) dropped when a word comes before it.
///
/// `"Marvel's Agents of S.H.I.E.L.D. (2013)"` and `"Marvels.Agents.of.S.H.I.E.L.D"` both give
/// `marvelsagentsofshield`, and `"Shōgun"` and `"Shogun"` both give `shogun`. The letters of
/// Latin-1 Supplement and Latin Extended-A are folded (`ß` to `ss`, `æ` to `ae`, `ø` to `o`);
/// those of every other script keep their marks. A title that has nothing but punctuation gives
/// an empty key, which is a key of no show.
pub fn key(name: &str) -> String {
    Name::new(name).key
}

/// A title or a release's show part, read for comparing with another: its [`key`], the year
/// the key leaves out, and the key without a country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// The key of the name.
    pub key: String,
    /// The year that ended the name, as a last word of 1900 to 2099 that has a word before it.
    /// `"Battlestar Galactica 1978"` has the key `battlestargalactica` and the year 1978, and so
    /// has `"Battlestar Galactica (1978)"`; `"1923"` has no year.
    pub year: Option<u16>,
    /// The key without its last word, when that word is a country release names add to a title
    /// (`us`, `uk`, `au`, `nz` or `ca`) and a word comes before it. `"The Office (US) 2005"` has
    /// the key `theofficeus` and this key, `theoffice`; `"Us"` and `"Jesus"` have none.
    pub without_country: Option<String>,
    /// The country that last word names, as ISO 3166 writes it: `uk` is `GB`, the others are
    /// themselves in capitals.
    pub country: Option<&'static str>,
}

impl Name {
    /// Reads a name.
    pub fn new(name: &str) -> Name {
        let mut key = String::with_capacity(name.len());
        let mut last_word = 0;
        let mut word_before = 0;
        let mut words = 0;
        let mut in_word = false;
        for c in name.chars() {
            if c == '&' {
                word_before = last_word;
                last_word = key.len();
                key.push_str("and");
                words += 1;
                in_word = false;
            } else if c.is_alphanumeric() {
                for lower in c.to_lowercase() {
                    let mut utf8 = [0; 4];
                    let letters = match fold(lower) {
                        Some(plain) => plain,
                        None if lower.is_alphanumeric() => lower.encode_utf8(&mut utf8),
                        None => continue,
                    };
                    if !in_word {
                        word_before = last_word;
                        last_word = key.len();
                        words += 1;
                        in_word = true;
                    }
                    key.push_str(letters);
                }
            } else {
                in_word = false;
            }
        }
        let year = if words > 1 {
            year_of(&key[last_word..])
        } else {
            None
        };
        if year.is_some() {
            key.truncate(last_word);
            last_word = word_before;
            words -= 1;
        }
        let country = if words > 1 {
            country_of(&key[last_word..])
        } else {
            None
        };
        let without_country = country.map(|_| key[..last_word].to_owned());
        Name {
            key,
            year,
            without_country,
            country,
        }
    }
}

fn country_of(word: &str) -> Option<&'static str> {
    match word {
        "us" => Some("US"),
        "uk" => Some("GB"),
        "au" => Some("AU"),
        "nz" => Some("NZ"),
        "ca" => Some("CA"),
        _ => None,
    }
}

fn year_of(word: &str) -> Option<u16> {
    if word.len() != 4 || !word.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    word.parse::<u16>()
        .ok()
        .filter(|year| (1900..=2099).contains(year))
}

/// A lowercase letter of Latin-1 Supplement or Latin Extended-A as the ASCII letters it is
/// written with when its mark is left off.
fn fold(letter: char) -> Option<&'static str> {
    Some(match letter {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ð' | 'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĳ' => "ij",
        'ĵ' => "j",
        'ķ' | 'ĸ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => "n",
        'ŋ' => "ng",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' => "t",
        'þ' => "th",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

/// What another title of a show is good for, beside the show's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Worth {
    /// A release that has it is the show.
    Title,
    /// It is too short or too common to mean one show: a release that has it is the show only when
    /// an id says so too.
    Vague,
    /// It is no title of the whole show: it names a season or a part, whose releases count from 1
    /// again, or another year than the show's, or it has no letter or digit.
    None,
}

/// The fewest letters and digits a title in Latin letters has that means one show.
const TELLING: usize = 6;

/// The same of a title in another script, where a character says more.
const TELLING_ELSEWHERE: usize = 3;

/// The words that many titles are made of. A title of nothing else means no show.
const COMMON: &[&str] = &[
    "a",
    "an",
    "and",
    "animation",
    "anime",
    "at",
    "big",
    "crime",
    "day",
    "days",
    "detective",
    "doctor",
    "documentary",
    "drama",
    "episode",
    "episodes",
    "family",
    "friends",
    "game",
    "girl",
    "girls",
    "heroes",
    "home",
    "hospital",
    "house",
    "in",
    "it",
    "last",
    "life",
    "little",
    "live",
    "love",
    "man",
    "men",
    "monster",
    "morning",
    "movie",
    "murder",
    "my",
    "mystery",
    "new",
    "news",
    "night",
    "of",
    "on",
    "original",
    "origins",
    "our",
    "people",
    "police",
    "school",
    "secret",
    "secrets",
    "season",
    "series",
    "show",
    "special",
    "specials",
    "stories",
    "story",
    "summer",
    "television",
    "the",
    "time",
    "to",
    "today",
    "tonight",
    "tv",
    "war",
    "woman",
    "women",
    "world",
    "young",
    "your",
];

/// The words that a number beside them makes the name of a season or a part.
const PARTS: &[&str] = &[
    "arc",
    "chapter",
    "cour",
    "part",
    "saison",
    "season",
    "staffel",
    "stagione",
    "temporada",
];

/// The last words of a title that is of a part of a show, or of what is no episode of it.
const PART_ENDS: &[&str] = &[
    "arc", "film", "hen", "movie", "oad", "ona", "ova", "recap", "saga", "special", "specials",
];

/// The words that say which season, written out.
const ORDINALS: &[&str] = &[
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
    "final", "last", "next", "new",
];

/// What the title `other` of a show is good for. `titles` are the show's own title and its others,
/// and `year` the year it began.
///
/// A sequel is told by its number: `Overlord II`, and `Star Kitchen 2` when `Star Kitchen` is a
/// title of the show too, or what one has before its colon, where `Mob Psycho 100` stays a title.
pub fn worth(other: &str, titles: &[&str], year: Option<u16>) -> Worth {
    let name = Name::new(other);
    if name.key.is_empty() || name.year.is_some_and(|named| year != Some(named)) {
        return Worth::None;
    }
    let words = words(other);
    if names_a_part(&words, titles) {
        return Worth::None;
    }
    let long = if name.key.is_ascii() {
        TELLING
    } else {
        TELLING_ELSEWHERE
    };
    let is_common = |word: &String| COMMON.contains(&word.as_str()) || is_number(word);
    if name.key.chars().count() < long || words.iter().all(is_common) {
        Worth::Vague
    } else {
        Worth::Title
    }
}

fn names_a_part(words: &[String], titles: &[&str]) -> bool {
    let Some((last, before)) = words.split_last() else {
        return false;
    };
    let counts = |word: &String| {
        is_number(word) || is_ordinal(word) || is_roman(word) || ORDINALS.contains(&word.as_str())
    };
    let beside = words.windows(2).any(|pair| {
        (PARTS.contains(&pair[0].as_str()) && counts(&pair[1]))
            || (PARTS.contains(&pair[1].as_str()) && counts(&pair[0]))
    });
    let season_code = last
        .strip_prefix('s')
        .is_some_and(|number| !number.is_empty() && is_number(number));
    let sequel = (is_number(last) || is_ordinal(last)) && {
        let base = before.concat();
        let short = |title: &str| {
            title
                .split(':')
                .next()
                .is_some_and(|short| key(short) == base)
        };
        titles
            .iter()
            .any(|title| key(title) == base || short(title))
    };
    let ends = !before.is_empty()
        && (season_code || sequel || is_roman(last) || PART_ENDS.contains(&last.as_str()));
    beside || ends
}

/// The words of a title, each as [`key`] writes it. A mark inside a word splits it.
fn words(title: &str) -> Vec<String> {
    title
        .split(|c: char| !c.is_alphanumeric())
        .map(key)
        .filter(|word| !word.is_empty())
        .collect()
}

fn is_number(word: &str) -> bool {
    word.bytes().all(|byte| byte.is_ascii_digit())
}

/// `2nd`, `3rd`, `4th`.
fn is_ordinal(word: &str) -> bool {
    ["st", "nd", "rd", "th"]
        .iter()
        .filter_map(|end| word.strip_suffix(end))
        .any(|number| !number.is_empty() && is_number(number))
}

/// A number from 2 to 9 in Roman figures. `v` and `x` are words of titles more often.
fn is_roman(word: &str) -> bool {
    ["ii", "iii", "iv", "vi", "vii", "viii", "ix"].contains(&word)
}
