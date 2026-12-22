//! What the readers of an outside service's JSON share.

use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};

/// The longest text that is kept whole, in bytes.
pub(crate) const MAX_TEXT_BYTES: usize = 500;

/// A list that keeps its first `LIMIT` items, and says whether it had more. The items after
/// the limit are skipped without being built, so a flood of tiny elements costs time and not
/// memory.
pub(crate) struct Capped<T, const LIMIT: usize> {
    pub items: Vec<T>,
    pub overflow: bool,
}

impl<'de, T: Deserialize<'de>, const LIMIT: usize> Deserialize<'de> for Capped<T, LIMIT> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T, const LIMIT: usize>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const LIMIT: usize> Visitor<'de> for Items<T, LIMIT> {
            type Value = Capped<T, LIMIT>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while items.len() < LIMIT {
                    match seq.next_element()? {
                        Some(item) => items.push(item),
                        None => {
                            return Ok(Capped {
                                items,
                                overflow: false,
                            });
                        }
                    }
                }
                let overflow = seq.next_element::<IgnoredAny>()?.is_some();
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Capped { items, overflow })
            }
        }

        deserializer.deserialize_seq(Items(PhantomData))
    }
}

/// A text on one line with no control character, cut to [`MAX_TEXT_BYTES`]. `None` for one that
/// is empty.
pub(crate) fn text(text: Option<String>) -> Option<String> {
    let line: String = text?
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut end = line.len().min(MAX_TEXT_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let line = line[..end].trim();
    (!line.is_empty()).then(|| line.to_owned())
}
