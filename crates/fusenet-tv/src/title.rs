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
