use std::fmt;

const PREFIX: &str = "SABnzbd_nzo_";
const SUFFIX_LEN: usize = 8;
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
/// 7 * 36. A byte from here up would favour the low symbols, so it is drawn again.
const UNBIASED_LIMIT: u8 = 252;

/// The id a SABnzbd client knows a job by: `SABnzbd_nzo_` and 8 characters.
///
/// A generated id draws its 8 characters from `[a-z0-9]`. Parsing also takes `_`, which SABnzbd
/// itself emits (`SABnzbd_nzo__kfizp0n`). An id is random, stored, and never reused.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NzoId(String);

fn symbol(byte: u8) -> Option<char> {
    (byte < UNBIASED_LIMIT).then(|| char::from(ALPHABET[usize::from(byte % 36)]))
}

impl NzoId {
    /// A fresh random id, from the operating system's entropy.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut suffix = String::with_capacity(SUFFIX_LEN);
        let mut bytes = [0u8; 16];
        while suffix.len() < SUFFIX_LEN {
            getrandom::fill(&mut bytes)?;
            let wanted = SUFFIX_LEN - suffix.len();
            suffix.extend(bytes.iter().filter_map(|&byte| symbol(byte)).take(wanted));
        }
        Ok(Self(format!("{PREFIX}{suffix}")))
    }

    /// The id `text` names, or `None` when it is not shaped like one. A client's id that parses
    /// to `None` names no job.
    pub fn parse(text: &str) -> Option<Self> {
        let suffix = text.strip_prefix(PREFIX)?;
        let shaped = suffix.len() == SUFFIX_LEN
            && suffix
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        shaped.then(|| Self(text.to_owned()))
    }

    /// The id as text, as a client sees it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NzoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use super::*;

    fn is_generated_shape(id: &NzoId) -> bool {
        let text = id.as_str();
        text.starts_with("SABnzbd_nzo_")
            && text.len() == 20
            && text[12..]
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    }

    #[test]
    fn a_generated_id_is_the_prefix_and_eight_lowercase_letters_or_digits() {
        for _ in 0..2_000 {
            let id = NzoId::generate().unwrap();
            assert!(is_generated_shape(&id), "{id}");
        }
    }

    #[test]
    fn generated_ids_do_not_repeat_and_use_the_whole_alphabet() {
        let mut seen = HashSet::new();
        let mut symbols = HashSet::new();
        for _ in 0..5_000 {
            let id = NzoId::generate().unwrap();
            symbols.extend(id.as_str()[12..].chars());
            assert!(seen.insert(id), "5,000 draws from 36^8 repeated");
        }
        assert_eq!(symbols.len(), 36, "{symbols:?}");
    }

    #[test]
    fn every_byte_below_the_limit_maps_to_a_symbol_equally_often() {
        let mut counts = [0usize; 36];
        for byte in 0..=u8::MAX {
            if let Some(symbol) = symbol(byte) {
                let index = ALPHABET
                    .iter()
                    .position(|&a| char::from(a) == symbol)
                    .unwrap();
                counts[index] += 1;
            } else {
                assert!(byte >= UNBIASED_LIMIT);
            }
        }
        assert!(counts.iter().all(|&count| count == 7), "{counts:?}");
    }

    #[test]
    fn an_id_parses_and_prints_as_the_same_text() {
        for text in [
            "SABnzbd_nzo_abcd1234",
            "SABnzbd_nzo__kfizp0n",
            "SABnzbd_nzo_________",
        ] {
            let id = NzoId::parse(text).unwrap();
            assert_eq!(id.as_str(), text);
            assert_eq!(id.to_string(), text);
        }
    }

    #[test]
    fn text_that_is_not_an_id_does_not_parse() {
        for text in [
            "",
            "SABnzbd_nzo_",
            "SABnzbd_nzo_abcd123",
            "SABnzbd_nzo_abcd12345",
            "SABnzbd_nzo_ABCD1234",
            "SABnzbd_nzo_abcd-234",
            "SABnzbd_nzo_abcd 234",
            "SABnzbd_nzo_abcd123é",
            "sabnzbd_nzo_abcd1234",
            "SABnzbd_nzo_nope",
            "abcd1234",
            " SABnzbd_nzo_abcd1234",
            "SABnzbd_nzo_abcd1234\n",
        ] {
            assert_eq!(NzoId::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_ids_in_the_sabnzbd_fixtures_parse_when_they_have_eight_characters() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sabnzbd-api");
        let mut parsed = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (start, _) in text.match_indices(PREFIX) {
                let id: String = text[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if id.len() == PREFIX.len() + SUFFIX_LEN {
                    let id = NzoId::parse(&id).unwrap_or_else(|| panic!("{id} in {path:?}"));
                    assert_eq!(id.as_str(), &text[start..start + 20]);
                    parsed += 1;
                }
            }
        }
        assert!(parsed >= 20, "the fixtures hold ids; found {parsed}");
    }
}
