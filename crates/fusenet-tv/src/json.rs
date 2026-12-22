//! What the readers of an outside service's JSON share.

use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};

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

/// `text` on one line: each control character is a space, and what is over `limit` bytes is cut.
/// `None` when that leaves nothing. Every text an outside service sends goes through here before it
/// is kept, as it ends up on pages, in log lines, in messages and in a calendar.
pub(crate) fn line(text: &str, limit: usize) -> Option<String> {
    let mut line = String::new();
    for c in text
        .trim_start_matches(|c: char| c.is_control() || c.is_whitespace())
        .chars()
    {
        if line.len() + c.len_utf8() > limit {
            break;
        }
        line.push(if c.is_control() { ' ' } else { c });
    }
    line.truncate(line.trim_end().len());
    (!line.is_empty()).then_some(line)
}
