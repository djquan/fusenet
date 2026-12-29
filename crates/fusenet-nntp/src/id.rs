use std::fmt;
use std::sync::Arc;

/// A message-id without the surrounding `<>`.
///
/// Holds 1 to 248 bytes in `0x21..=0x7E` excluding `<` and `>`, the same rule as
/// `fusenet_nzb::MessageId`. This crate writes the id into a command, so it checks the rule
/// again: whitespace or a control character would let one command smuggle in another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArticleId(Arc<str>);

/// RFC 3977 section 3.6 allows 250 octets including the angle brackets.
const MAX_LEN: usize = 248;

impl ArticleId {
    /// Accepts the id exactly as it appears between the brackets. Surrounding whitespace or
    /// brackets make it invalid.
    pub fn parse(s: &str) -> Option<Self> {
        let valid = (1..=MAX_LEN).contains(&s.len())
            && s.bytes()
                .all(|b| matches!(b, 0x21..=0x7e) && b != b'<' && b != b'>');
        valid.then(|| Self(Arc::from(s)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArticleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_ids() {
        for id in [
            "a@b",
            "part1of2.abc123@news.example.com",
            "!",
            "~",
            "a=b+c/d",
        ] {
            assert_eq!(
                ArticleId::parse(id).as_ref().map(ArticleId::as_str),
                Some(id)
            );
        }
    }

    #[test]
    fn length_limit_is_248_bytes() {
        assert!(ArticleId::parse(&"a".repeat(248)).is_some());
        assert!(ArticleId::parse(&"a".repeat(249)).is_none());
        assert!(ArticleId::parse("").is_none());
    }

    #[test]
    fn rejects_anything_that_could_end_or_split_a_command() {
        for id in [
            "a b",
            " a",
            "a ",
            "a\tb",
            "a\r\nQUIT",
            "a\nb",
            "a\rb",
            "a\0b",
            "<a@b>",
            "a<b",
            "a>b",
            "a\u{7f}b",
            "a\u{e9}b",
            "\u{1f600}",
        ] {
            assert!(ArticleId::parse(id).is_none(), "{id:?}");
        }
    }

    #[test]
    fn displays_without_brackets() {
        assert_eq!(
            ArticleId::parse("a@b").map(|id| id.to_string()),
            Some("a@b".to_owned())
        );
    }
}
