//! The key two show titles are compared by.

/// The key of a title: lowercase, `&` read as `and`, every run of characters that are not
/// letters or digits dropped, and a last word that is a year (1900 to 2099) dropped when a
/// word comes before it.
///
/// `"Marvel's Agents of S.H.I.E.L.D. (2013)"` and `"Marvels.Agents.of.S.H.I.E.L.D"` both give
/// `marvelsagentsofshield`. A title that has nothing but punctuation gives an empty key, which
/// is a key of no show.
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
            for lower in c.to_lowercase().filter(|l| l.is_alphanumeric()) {
                if !in_word {
                    last_word = out.len();
                    words += 1;
                    in_word = true;
                }
                out.push(lower);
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
