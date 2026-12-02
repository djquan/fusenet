use std::fmt;

use crate::error::NntpError;

/// AUTHINFO USER and PASS credentials. `Debug` never prints the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl Credentials {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    /// A control character in either field would end the command early and let the rest run as
    /// another command.
    pub(crate) fn check_sendable(&self) -> Result<(), NntpError> {
        let clean = |s: &str| !s.chars().any(char::is_control);
        if clean(&self.username) && clean(&self.password) {
            Ok(())
        } else {
            Err(NntpError::config(
                "the username or password contains a control character",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_password_and_keeps_the_username() {
        let credentials = Credentials::new("alice", "hunter2-correct-horse");
        let shown = format!("{credentials:?}");
        assert!(shown.contains("alice"));
        assert!(!shown.contains("hunter2"));
        assert!(shown.contains("redacted"));
        let pretty = format!("{credentials:#?}");
        assert!(!pretty.contains("hunter2"));
    }

    #[test]
    fn control_characters_are_refused() {
        for bad in ["a\r\nQUIT", "a\nb", "a\0b", "a\tb", "a\u{7f}"] {
            assert!(
                Credentials::new(bad, "x").check_sendable().is_err(),
                "{bad:?}"
            );
            assert!(
                Credentials::new("x", bad).check_sendable().is_err(),
                "{bad:?}"
            );
        }
        assert!(
            Credentials::new("user name", "p@ss word")
                .check_sendable()
                .is_ok()
        );
    }
}
