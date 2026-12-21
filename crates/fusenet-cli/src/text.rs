//! The lines a person reads: counted nouns, and text of a post made safe to show.

/// `count` and `noun`, with an `s` unless `count` is 1.
pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The verb that agrees with `count` things: `one` for 1, `many` otherwise.
pub fn agree(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

/// `count` PAR2 volumes whose names do not say how many recovery blocks they hold.
pub fn uncounted_volumes(count: usize) -> String {
    format!(
        "{} whose {} not say how many blocks",
        plural(count, "volume"),
        agree(count, "name does", "names do")
    )
}

/// Text of a post, an archive or a server is untrusted: control characters, escape sequences
/// included, never reach a terminal.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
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
        assert_eq!(
            uncounted_volumes(1),
            "1 volume whose name does not say how many blocks"
        );
        assert_eq!(
            uncounted_volumes(2),
            "2 volumes whose names do not say how many blocks"
        );
    }
}
