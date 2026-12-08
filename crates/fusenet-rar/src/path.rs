use std::fmt;

/// Longest entry name accepted, in bytes.
pub(crate) const MAX_NAME_BYTES: usize = 8192;

/// Most components an entry name may have. Far deeper than any archive a person makes, and
/// shallow enough that a caller that keeps an entry's directories, or makes them, does bounded
/// work for each.
const MAX_DEPTH: usize = 256;

/// A validated archive entry path: relative, `/`-separated, with no `.` or `..` components, no
/// empty components, no NUL, no drive prefix, and at most 256 components. Joining it onto an
/// output directory cannot leave that directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntryPath(String);

impl EntryPath {
    /// Validates an archive name. `\` counts as a separator, since RAR 4 stores Windows names
    /// and a Windows extractor would treat it as one. One trailing `/` is dropped, which is how
    /// directory names may be written. Returns `None` for an unsafe name.
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        if name.len() > MAX_NAME_BYTES || name.contains('\0') {
            return None;
        }
        let normalized = name.replace('\\', "/");
        let trimmed = normalized.strip_suffix('/').unwrap_or(&normalized);
        if trimmed.is_empty() || trimmed.split('/').nth(MAX_DEPTH).is_some() {
            return None;
        }
        let mut components = trimmed.split('/');
        let first = components.clone().next().unwrap_or_default();
        if has_drive_prefix(first) {
            return None;
        }
        if components.any(|c| c.is_empty() || c == "." || c == "..") {
            return None;
        }
        Some(Self(trimmed.to_owned()))
    }

    /// The path as a `/`-separated string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path's components, in order.
    pub fn as_components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

fn has_drive_prefix(component: &str) -> bool {
    let bytes = component.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

impl fmt::Display for EntryPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for EntryPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(name: &str) -> String {
        EntryPath::new(name).unwrap().as_str().to_owned()
    }

    #[test]
    fn accepts_plain_relative_names() {
        assert_eq!(ok("a.bin"), "a.bin");
        assert_eq!(ok("dir/sub/file.txt"), "dir/sub/file.txt");
        assert_eq!(ok("dir/"), "dir");
        assert_eq!(ok("...hidden"), "...hidden");
        assert_eq!(ok("a..b/c"), "a..b/c");
        assert_eq!(
            ok("name with spaces/and: colon"),
            "name with spaces/and: colon"
        );
        assert_eq!(ok("ünïcode/日本語"), "ünïcode/日本語");
    }

    #[test]
    fn rejects_names_deeper_than_256_components() {
        let deep = |depth: usize, separator: &str| vec!["a"; depth].join(separator);
        assert_eq!(ok(&deep(256, "/")), deep(256, "/"));
        assert_eq!(EntryPath::new(&deep(257, "/")), None);
        assert_eq!(EntryPath::new(&deep(257, "\\")), None);
        assert_eq!(EntryPath::new(&deep(4096, "/")), None);
    }

    #[test]
    fn backslash_is_a_separator() {
        assert_eq!(ok("dir\\sub\\file"), "dir/sub/file");
        assert_eq!(ok("dir\\"), "dir");
    }

    #[test]
    fn rejects_parent_components() {
        for name in [
            "..",
            "../x",
            "a/../x",
            "a/..",
            "a/../../x",
            "..\\x",
            "a\\..\\..\\x",
        ] {
            assert_eq!(EntryPath::new(name), None, "{name}");
        }
    }

    #[test]
    fn rejects_absolute_and_rooted_names() {
        for name in [
            "/etc/passwd",
            "\\windows\\system32",
            "//server/share/x",
            "\\\\server\\share",
        ] {
            assert_eq!(EntryPath::new(name), None, "{name}");
        }
    }

    #[test]
    fn rejects_drive_prefixes() {
        for name in ["C:\\x", "c:/x", "C:x", "z:", "a:b/c"] {
            assert_eq!(EntryPath::new(name), None, "{name}");
        }
        assert_eq!(ok("dir/C:x"), "dir/C:x");
        assert_eq!(ok("1:2/x"), "1:2/x");
    }

    #[test]
    fn rejects_empty_dot_and_doubled_separators() {
        for name in ["", "/", ".", "./x", "a/./b", "a//b", "a/", "//", "a/b//"] {
            if name == "a/" {
                assert_eq!(ok(name), "a");
            } else {
                assert_eq!(EntryPath::new(name), None, "{name}");
            }
        }
    }

    #[test]
    fn rejects_nul() {
        assert_eq!(EntryPath::new("a\0b"), None);
        assert_eq!(EntryPath::new("\0"), None);
    }

    #[test]
    fn rejects_overlong_names() {
        let long = "a".repeat(MAX_NAME_BYTES);
        assert!(EntryPath::new(&long).is_some());
        let longer = "a".repeat(MAX_NAME_BYTES + 1);
        assert_eq!(EntryPath::new(&longer), None);
    }

    #[test]
    fn components_iterate_in_order() {
        let path = EntryPath::new("a/b/c").unwrap();
        assert_eq!(path.as_components().collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(path.to_string(), "a/b/c");
    }
}
