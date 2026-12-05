use std::fmt;

/// The most bytes a category name may have.
const MAX_BYTES: usize = 255;
const NONE: &str = "*";

/// The name of a download category (`tv`, `movies`), or `*` for a job that has none.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CategoryName(String);

/// Why a text is not a category name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CategoryNameError {
    /// The name has no characters.
    #[error("a category name cannot be empty")]
    Empty,
    /// The name is longer than 255 bytes.
    #[error("a category name is at most {MAX_BYTES} bytes")]
    TooLong,
    /// The name holds a control character, a newline for one.
    #[error("a category name cannot hold a control character")]
    ControlCharacter,
}

impl CategoryName {
    /// The category of a job that picked none: `*`.
    pub fn none() -> Self {
        Self(NONE.to_owned())
    }

    /// `name` as a category name: not empty, at most 255 bytes, and no control character.
    pub fn new(name: &str) -> Result<Self, CategoryNameError> {
        if name.is_empty() {
            Err(CategoryNameError::Empty)
        } else if name.len() > MAX_BYTES {
            Err(CategoryNameError::TooLong)
        } else if name.chars().any(char::is_control) {
            Err(CategoryNameError::ControlCharacter)
        } else {
            Ok(Self(name.to_owned()))
        }
    }

    /// Whether this is `*`, the category of a job with none.
    pub fn is_none(&self) -> bool {
        self.0 == NONE
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CategoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_name_is_a_category() {
        for name in ["tv", "movies", "Music & more", "télé", "a b", "*", "0"] {
            assert_eq!(CategoryName::new(name).unwrap().as_str(), name);
        }
    }

    #[test]
    fn the_empty_name_a_long_name_and_a_control_character_are_refused() {
        assert_eq!(CategoryName::new(""), Err(CategoryNameError::Empty));
        assert_eq!(
            CategoryName::new(&"a".repeat(256)),
            Err(CategoryNameError::TooLong)
        );
        assert!(CategoryName::new(&"a".repeat(255)).is_ok());
        for name in ["tv\n", "t\tv", "\0", "tv\u{7f}", "tv\u{85}"] {
            assert_eq!(
                CategoryName::new(name),
                Err(CategoryNameError::ControlCharacter),
                "{name:?}"
            );
        }
    }

    #[test]
    fn none_is_the_star_and_only_the_star() {
        assert_eq!(CategoryName::none().as_str(), "*");
        assert!(CategoryName::none().is_none());
        assert!(CategoryName::new("*").unwrap().is_none());
        assert!(!CategoryName::new("tv").unwrap().is_none());
    }
}
