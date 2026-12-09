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
    let mut out = String::with_capacity(name.len());
    let mut last_word = 0;
    let mut words = 0;
    let mut in_word = false;
    for c in name.chars() {
        if c == '&' {
            last_word = out.len();
            out.push_str("and");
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
                    last_word = out.len();
                    words += 1;
                    in_word = true;
                }
                out.push_str(letters);
            }
        } else {
            in_word = false;
        }
    }
    if words > 1 && is_year(&out[last_word..]) {
        out.truncate(last_word);
    }
    out
}

fn is_year(word: &str) -> bool {
    word.len() == 4
        && word.bytes().all(|b| b.is_ascii_digit())
        && word
            .parse::<u16>()
            .is_ok_and(|year| (1900..=2099).contains(&year))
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
