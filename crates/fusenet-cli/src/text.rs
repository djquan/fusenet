//! Counted nouns in the lines a person reads.

/// `count` and `noun`, with an `s` unless `count` is 1.
pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The verb that agrees with `count` things: `one` for 1, `many` otherwise.
pub fn agree(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_thing_is_singular_and_none_or_many_are_plural() {
        assert_eq!(plural(0, "file"), "0 files");
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(2, "recovery block"), "2 recovery blocks");
        assert_eq!(agree(0, "is", "are"), "are");
        assert_eq!(agree(1, "is", "are"), "is");
        assert_eq!(agree(7, "was", "were"), "were");
    }
}
