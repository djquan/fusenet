//! Keeping an indexer's key out of everything fusenet stores or sends on (HP7 and HP21 of
//! `docs/web-server/plan.md`). The key is found by its value, never by the name of the field it
//! sits in, because indexers put it in `r=`, in a `/fetch/<key>/` path, in `comments` and in
//! `coverurl`, and the next one will put it somewhere else.

use std::borrow::Cow;

use fusenet_newznab::Item;

/// What the key becomes in a stored URL. [`reveal`] turns it back at the moment of a fetch.
pub const PLACEHOLDER: &str = "{{indexer_key}}";

/// A key shorter than this is not looked for: it would match inside titles. The redactor makes
/// the same cut.
const MIN_KEY_LEN: usize = 4;

/// The longest title a link carries in its `file=` parameter.
const FILE_NAME_MAX: usize = 100;

/// The spellings of `key` that can appear in a URL: as it is, and percent-encoded. Longest first.
fn forms(key: &str) -> Vec<String> {
    if key.len() < MIN_KEY_LEN {
        return Vec::new();
    }
    let mut forms = vec![key.to_owned()];
    let encoded = percent_encode(key);
    if encoded != key {
        forms.push(encoded);
        forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    }
    forms
}

/// `text` with the key, in any of its spellings, replaced by [`PLACEHOLDER`].
pub fn hide<'a>(text: &'a str, key: &str) -> Cow<'a, str> {
    let mut out = Cow::Borrowed(text);
    for form in forms(key) {
        if out.contains(&form) {
            out = Cow::Owned(out.replace(&form, PLACEHOLDER));
        }
    }
    out
}

/// Whether the key is in `text`.
pub fn contains(text: &str, key: &str) -> bool {
    forms(key).iter().any(|form| text.contains(form))
}

/// `text` with [`PLACEHOLDER`] replaced by the key, percent-encoded so it is safe in a URL.
pub fn reveal(text: &str, key: &str) -> String {
    text.replace(PLACEHOLDER, &percent_encode(key))
}

/// Everything but the unreserved characters of RFC 3986, as `%XX`.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A release as the server keeps it, taken from an upstream item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The item with the key gone from every field and the download URL empty: a link is written
    /// for each request from the release's id, so this is what a cache may hold.
    pub item: Item,
    /// Where the NZB is, with the key replaced by [`PLACEHOLDER`].
    pub upstream_url: String,
    /// The release's page, when the indexer gave an `http` or `https` one that has no key in it.
    pub info_url: Option<String>,
}

/// The first of each guid, scrubbed of `key`. The reader gives an item with no `guid` its
/// download URL, so the guid is scrubbed like every other field. A field with no key in it is
/// kept as it was read, not copied.
pub fn prepare(items: Vec<Item>, key: &str) -> Vec<Prepared> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for mut item in items {
        let guid = scrubbed(std::mem::take(&mut item.guid), key);
        if !seen.insert(guid.clone()) {
            continue;
        }
        let upstream_url = scrubbed(std::mem::take(&mut item.download_url), key);
        let info_url = item
            .comments
            .take()
            .filter(|url| is_web_url(url) && !contains(url, key));
        item.guid = guid;
        item.title = scrubbed(std::mem::take(&mut item.title), key);
        item.comments.clone_from(&info_url);
        item.description = item.description.take().map(|text| scrubbed(text, key));
        item.poster = item.poster.take().map(|text| scrubbed(text, key));
        item.group = item.group.take().map(|text| scrubbed(text, key));
        item.attrs
            .retain(|(name, value)| !contains(name, key) && !contains(value, key));
        out.push(Prepared {
            item,
            upstream_url,
            info_url,
        });
    }
    out
}

/// `text` with the key hidden, the same `String` when the key is not in it.
fn scrubbed(text: String, key: &str) -> String {
    match hide(&text, key) {
        Cow::Owned(clean) => clean,
        Cow::Borrowed(_) => text,
    }
}

fn is_web_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The title as the `file=` parameter of a link carries it: control characters and path
/// separators out, and cut short. The parameter is a hint for people reading a log; the
/// download names its own file.
pub fn file_hint(title: &str) -> String {
    title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\') {
                ' '
            } else {
                c
            }
        })
        .take(FILE_NAME_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The `Content-Disposition` of a download, from the title the server stored, never from
/// anything a caller sent: RFC 6266 with an ASCII fallback and the full name in `filename*`.
pub fn content_disposition(title: &str) -> String {
    let stem: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim().trim_matches('.');
    let stem: String = stem.chars().take(150).collect();
    let stem = if stem.is_empty() { "download" } else { &stem };
    let ascii: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                if matches!(c, '%' | ';' | '\\') {
                    '_'
                } else {
                    c
                }
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "attachment; filename=\"{ascii}.nzb\"; filename*=UTF-8''{}.nzb",
        percent_encode(stem)
    )
}
