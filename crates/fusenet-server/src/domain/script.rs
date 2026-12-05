//! A post-processing script's name, and what its run left for history.

use std::fmt;

/// The longest file name the kernel takes.
const MAX_BYTES: usize = 255;

/// A script's name: one plain file name, the only form a listing of `scripts_dir` can hold. It
/// has no `/`, no control character and no leading dot, so it can never name a path outside the
/// directory or a hidden file, and it is not `None`, which SABnzbd's API uses for "no script".
/// A name being well formed says nothing about whether the file is there: that is judged again
/// from a fresh listing each time the script would run.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScriptName(String);

impl ScriptName {
    /// The name, if `name` is one a listing could hold.
    pub fn new(name: &str) -> Option<Self> {
        let plain = !name.is_empty()
            && name.len() <= MAX_BYTES
            && !name.starts_with('.')
            && !name.contains('/')
            && !name.chars().any(char::is_control)
            && !is_no_script(name);
        plain.then(|| Self(name.to_owned()))
    }

    /// The file name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScriptName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// SABnzbd's word for "no script", in any case.
pub fn is_no_script(name: &str) -> bool {
    name.eq_ignore_ascii_case("none")
}

/// What a script that ran, or was to run, left for history: SABnzbd's `script_line`, the last
/// line or what stood for it, and the output kept of it, which the API never shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptOutput {
    /// The line history shows.
    pub line: String,
    /// The end of what the script wrote on its standard output and error, as text.
    pub log: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_plain_visible_file_name() {
        for good in [
            "post.sh",
            "nzbToSonarr.py",
            "a b",
            "Default",
            "ünïcode.sh",
            "x",
        ] {
            assert_eq!(ScriptName::new(good).unwrap().as_str(), good);
        }
        let long = "a".repeat(256);
        for bad in [
            "",
            ".",
            "..",
            ".hidden.sh",
            "../x.sh",
            "a/b",
            "/bin/sh",
            "a\nb",
            "a\0b",
            "tab\t",
            "None",
            "none",
            "NONE",
            long.as_str(),
        ] {
            assert_eq!(ScriptName::new(bad), None, "{bad:?}");
        }
        assert!(ScriptName::new(&"a".repeat(255)).is_some());
    }
}
