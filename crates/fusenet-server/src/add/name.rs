//! The names around an add: the job's name and the password it may carry, the folder the name
//! becomes, and the copy of an `addurl` URL that is safe to show.
//!
//! Everything here is a function of its text, so the rules that SABnzbd and the plan fix are
//! held by tests of these functions alone.

use fusenet::{JobId, folder_name};

/// The most bytes a job name keeps. A name is a client's text, and a long one is only cut: the
/// folder has its own, shorter limit.
const MAX_NAME_BYTES: usize = 1024;

/// SABnzbd's `scan_password`: the name, and the password the name carries.
///
/// ```text
///   name / password        name/password         name password=pw        name{{pw}}
/// ```
///
/// A name that is a URL carries none. A `/` before any `{{` is the separator unless `password=`
/// is there; a separator that is a space, a slash and a space takes the spaces with it. The ends
/// of the name lose their dots and spaces.
pub fn scan_password(name: &str) -> (String, Option<String>) {
    fn trimmed(text: &str) -> &str {
        text.trim_matches(['.', ' '])
    }
    let found = |text: &str, password: &str| {
        (
            trimmed(text).to_owned(),
            (!password.is_empty()).then(|| password.to_owned()),
        )
    };
    if name.contains("http://") || name.contains("https://") {
        return (name.to_owned(), None);
    }
    // `name[1:].find("{{")`: a name that opens with the braces has no password in them.
    let first = name.chars().next().map_or(0, char::len_utf8);
    let braces = name[first..].find("{{").map_or(name.len(), |at| at + first);
    let slash = name.find('/');

    if let Some(slash) = slash.filter(|slash| *slash > 0 && *slash < braces)
        && !name.contains("password=")
    {
        if name.find(" / ").map(|at| at + 1) == Some(slash)
            && !trimmed(&name[..slash - 1]).is_empty()
        {
            return found(&name[..slash - 1], &name[slash + 2..]);
        }
        if !trimmed(&name[..slash]).is_empty() {
            return found(&name[..slash], &name[slash + 1..]);
        }
    }
    if let Some(at) = name.find("password=")
        && !trimmed(&name[..at]).is_empty()
    {
        return found(&name[..at], &name[at + "password=".len()..]);
    }
    if braces < name.len()
        && let Some(closing) = name.rfind("}}")
        && closing > braces
        && !trimmed(&name[..braces]).is_empty()
    {
        return found(&name[..braces], &name[braces + 2..closing]);
    }
    if let Some(slash) = slash.filter(|slash| *slash > 0)
        && !trimmed(&name[..slash]).is_empty()
    {
        return found(&name[..slash], &name[slash + 1..]);
    }
    (name.to_owned(), None)
}

/// The passwords of a job in the order they are tried: the `password=` a client sent, then the
/// one its name carried. One that two places give is listed once, and an empty one not at all.
pub fn password_list(parameter: Option<&str>, from_name: Option<String>) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for password in parameter.map(str::to_owned).into_iter().chain(from_name) {
        if !password.is_empty() && !list.contains(&password) {
            list.push(password);
        }
    }
    list
}

/// `file_name` without `.nzb` or `.nzb.gz`, whatever their case.
pub fn without_nzb_extension(file_name: &str) -> &str {
    for extension in [".nzb.gz", ".nzb"] {
        if let Some(cut) = file_name.len().checked_sub(extension.len())
            && let Some(tail) = file_name.get(cut..)
            && tail.eq_ignore_ascii_case(extension)
        {
            return &file_name[..cut];
        }
    }
    file_name
}

/// The name of an NZB's file with the password its name carries taken out and its extension
/// kept: `Show{{pw}}.nzb` is `Show.nzb`. This is the file name a job shows and hands its script.
pub fn without_password(file_name: &str) -> String {
    let stem = without_nzb_extension(file_name);
    format!("{}{}", scan_password(stem).0, &file_name[stem.len()..])
}

/// What a name's password forms leave of it, and the password they held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The name with no password form in it, with control characters made spaces and cut to
    /// 1,024 bytes.
    pub name: String,
    /// The password the name carried, if it carried one.
    pub password: Option<String>,
}

/// The first of `candidates` that is something after its password is taken out: a name the
/// client gave, the uploaded file's name, the NZB's title. `None` when none is.
pub fn name_job<'a>(candidates: impl IntoIterator<Item = &'a str>) -> Option<Named> {
    candidates.into_iter().find_map(|candidate| {
        let (name, password) = scan_password(without_controls(candidate).trim());
        let name = cut(name.trim(), MAX_NAME_BYTES);
        (!name.is_empty()).then(|| Named {
            name: name.to_owned(),
            password,
        })
    })
}

/// `text` with each control character made a space.
fn without_controls(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn cut(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The folder name of a job, HP4: the engine's own rule applied to the job's name, and where it
/// finds nothing usable, to the NZB's title and then the upload's file name with their password
/// forms taken out, and then `job-` and the first 12 hex digits of the content id. `name` has
/// had its password taken out already.
pub fn folder_of(
    name: &str,
    title: Option<&str>,
    file_stem: Option<&str>,
    content: JobId,
) -> String {
    folder_name(name)
        .or_else(|| {
            [title, file_stem]
                .into_iter()
                .flatten()
                .find_map(|text| folder_name(&scan_password(text).0))
        })
        .unwrap_or_else(|| nameless(content))
}

/// The name an `addurl` URL ends in, when that is a file name: the last segment of its path
/// without `.nzb` or `.nzb.gz`. `None` for a URL whose last segment is not an NZB's name, which
/// is every link of an indexer or Prowlarr that downloads by id.
pub fn name_in_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let (_, rest) = path.split_once("://")?;
    let (_, path) = rest.split_once('/')?;
    let last = path.rsplit('/').next()?;
    let decoded = percent_decode(last);
    let stem = without_nzb_extension(&decoded);
    (stem.len() < decoded.len() && !stem.is_empty()).then(|| stem.to_owned())
}

/// What a grabbing job is called until its NZB brings a name: the file the URL names, or else
/// the URL as it may be shown, with control characters made spaces as in every job's name. A
/// link that is nothing once those are gone is named as a nameless job, by the link's bytes as a
/// job is by its NZB's.
pub fn grab_placeholder(shown_url: &str) -> String {
    [name_in_url(shown_url), Some(shown_url.to_owned())]
        .into_iter()
        .flatten()
        .map(|text| cut(without_controls(&text).trim(), MAX_NAME_BYTES).to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| nameless(JobId::from_nzb_bytes(shown_url.as_bytes())))
}

/// The name of a job that brings none: `job-` and the first 12 hex digits of its id.
pub fn nameless(content: JobId) -> String {
    format!("job-{}", &content.to_string()[..12])
}

/// The file name of a `Content-Disposition` header's value, from `filename*` (RFC 5987, UTF-8)
/// or `filename`, with a quoted name unquoted. Only a name: nothing here is a path.
pub fn disposition_filename(value: &str) -> Option<String> {
    let mut plain = None;
    for part in value.split(';').skip(1) {
        let Some((key, text)) = part.split_once('=') else {
            continue;
        };
        let (key, text) = (key.trim().to_ascii_lowercase(), text.trim());
        if key == "filename*" {
            let encoded = text.split_once("''").map_or(text, |(_, encoded)| encoded);
            return Some(percent_decode(&encoded.replace('+', "%2B")));
        }
        if key == "filename" {
            plain = Some(text.trim_matches('"').to_owned());
        }
    }
    plain.filter(|name| !name.is_empty())
}

/// `url` as the queue and history may show it: the password of a user name taken out, and the
/// value of each key-bearing parameter blanked (HP21), after a `?` or an `&`: a newznab-classic
/// link carries its key in its path, as `/getnzb/abc.nzb&i=42&r=KEY`. Text that is no URL passes
/// through the same two rules, so the copy never holds more than the original.
pub fn blank_url_keys(url: &str) -> String {
    let (head, fragment) = match url.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (url, None),
    };
    let (location, query) = match head.split_once('?') {
        Some((location, query)) => (location, Some(query)),
        None => (head, None),
    };
    let location = blank_userinfo(location);
    let mut shown = blank_pairs(&blank_archive_password(&location));
    if let Some(query) = query {
        shown.push('?');
        shown.push_str(&blank_pairs(query));
    }
    if let Some(fragment) = fragment {
        shown.push('#');
        if let Some((path, query)) = fragment.split_once('?') {
            shown.push_str(&blank_pairs(path));
            shown.push('?');
            shown.push_str(&blank_pairs(query));
        } else {
            shown.push_str(&blank_pairs(fragment));
        }
    }
    shown
}

/// A link can carry the same archive password as an uploaded NZB name. Remove
/// it only from the display copy. Keep any classic indexer parameters after it.
fn blank_archive_password(location: &str) -> std::borrow::Cow<'_, str> {
    let end = location.find('&').unwrap_or(location.len());
    let (path, tail) = location.split_at(end);
    if let Some((dir, file)) = path.rsplit_once('/')
        && dir.contains("://")
    {
        let decoded = percent_decode(file);
        let stem = without_nzb_extension(&decoded);
        if stem.len() < decoded.len() {
            let (title, password) = scan_password(stem);
            if password.is_some() {
                let name = crate::redact::percent_encode(&title, false);
                return format!("{dir}/{name}{}{tail}", &decoded[stem.len()..]).into();
            }
        }
    }
    location.into()
}

/// Preserve the spelling and order of parameters. Use the log's list of names
/// after decoding each key, including in Newznab's `&r=...` path suffix.
fn blank_pairs(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for (at, pair) in text.split('&').enumerate() {
        if at > 0 {
            safe.push('&');
        }
        if let Some((key, _)) = pair.split_once('=')
            && is_key_parameter(key)
        {
            safe.push_str(key);
            safe.push('=');
        } else {
            safe.push_str(pair);
        }
    }
    safe
}

fn is_key_parameter(key: &str) -> bool {
    let decoded = percent_decode(key);
    crate::redact::NAMES
        .iter()
        .any(|name| decoded.trim().eq_ignore_ascii_case(name))
}

/// `%41` as `A`, and `+` as a space, as a query reads its names.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = bytes
            .get(at + 1)
            .zip(bytes.get(at + 2))
            .and_then(|(high, low)| {
                let high = char::from(*high).to_digit(16)?;
                let low = char::from(*low).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()
            });
        match (bytes[at], escaped) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                at += 1;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `scheme://user:password@host/path` as `scheme://user@host/path`.
fn blank_userinfo(location: &str) -> String {
    let Some((scheme, rest)) = location.split_once("://") else {
        return location.to_owned();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let user = userinfo.split_once(':').map_or(userinfo, |(user, _)| user);
            format!("{scheme}://{user}@{host}{path}")
        }
        None => location.to_owned(),
    }
}
