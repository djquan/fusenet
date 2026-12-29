//! What every log line and stored URL passes through, so a secret never reaches a log file
//! (HP21 of `docs/web-server/plan.md`).
//!
//! Two rules, both pure:
//!
//! - **By value.** The [`Redactor`] holds every configured secret value: the keys, the password
//!   hash, server passwords, indexer and app keys. Wherever one appears in a line, as it is or
//!   percent-encoded, it becomes [`MASK`]. This catches a secret in a place no name rule
//!   foresaw, such as a key inside an indexer's `/fetch/<key>` path.
//! - **By name.** The value of `apikey=`, `password=`, `token=` and the other [`NAMES`] becomes
//!   [`MASK`], in a query string, in a Debug-formatted field (`apikey="x"`) and in JSON
//!   (`"password":"x"`), and in a link that is itself a parameter, where the `=` is `%3D`
//!   (`name=https%3A%2F%2Fh%2Fapi%3Fapikey%3Dx`). This catches a value the server never held,
//!   such as a wrong key a client sent, the key of a link given to `addurl`, or the setup token a
//!   user mistyped. In a line that carries `mode=set_config`, `value` is a name too:
//!   SABnzbd's `keyword=password&value=x` names the secret in one parameter and gives it in the
//!   next, and the keywords the server refuses are the ones that hold secrets, so no list of them
//!   can be complete. In a line that carries a `mode=test_*`
//!   request, every parameter of a notification service is a name too (`pushover_token`,
//!   `prowl_apikey`, `apprise_urls`, `email_pwd`, `nscript_parameters` and the rest), since a test
//!   of a service is given its tokens, URLs and passwords in the request.
//!
//! The setup token is the one secret a log must show. It is not in the value set, and its line
//! never passes through here (see `logging::Logs::announce`).

use std::borrow::Cow;
use std::sync::{Arc, PoisonError, RwLock};

/// What a secret becomes.
pub const MASK: &str = "***";

/// A secret shorter than this is not matched by value: it would turn every few letters of every
/// line into [`MASK`], and the name rules still catch it where it is a value.
const MIN_VALUE_LEN: usize = 4;

/// The extra name of a line that carries [`SET_CONFIG`].
const SET_CONFIG_NAME: &str = "value";

/// The request that gives a setting's value in a parameter of its own.
const SET_CONFIG: &str = "mode=set_config";

/// The requests that test a notification service, which carry the service's settings: `test_email`,
/// `test_prowl`, `test_pushover` and the others.
const TEST_REQUEST: &str = "mode=test_";

/// What every parameter of a notification service starts with: the e-mail, Prowl, Pushover,
/// Pushbullet, Apprise and notification-script settings that a `test_*` request carries.
const SERVICE_PREFIXES: [&str; 6] = [
    "email_",
    "prowl_",
    "pushover_",
    "pushbullet_",
    "apprise_",
    "nscript_",
];

/// The names whose values are blanked wherever they appear as `name=value` or `"name":"value"`,
/// compared without regard to case. The plan's list for log lines, plus `key`, which is what
/// SABnzbd's `mode=auth` calls the key it is asked about.
pub const NAMES: &[&str] = &[
    "apikey",
    "api_key",
    "access_token",
    "refresh_token",
    "auth_token",
    "authorization",
    "auth",
    "passkey",
    "passwd",
    "pwd",
    "sig",
    "signature",
    "x-amz-signature",
    "x-amz-security-token",
    "x-goog-signature",
    "api",
    "r",
    "token",
    "setup_token",
    "password",
    "link",
    "nzbkey",
    "key",
];

/// The set of secret values, shared by everything that writes a log line. Cloning shares it.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Arc<RwLock<Arc<[String]>>>,
}

impl Redactor {
    /// An empty set: only the name rules apply until [`replace`](Self::replace) is called.
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `secrets` the set, in place of the old one. Each value is also matched as it
    /// appears percent-encoded and form-encoded in a URL. Values under four bytes are left out.
    pub fn replace<I, S>(&self, secrets: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut values: Vec<String> = Vec::new();
        for secret in secrets {
            let secret = secret.as_ref();
            if secret.len() < MIN_VALUE_LEN {
                continue;
            }
            for form in [
                secret.to_owned(),
                percent_encode(secret, false),
                percent_encode(secret, true),
            ] {
                if !values.contains(&form) {
                    values.push(form);
                }
            }
        }
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        *self.values.write().unwrap_or_else(PoisonError::into_inner) = values.into();
    }

    /// `text` with every secret value and every named value replaced by [`MASK`].
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let values = Arc::clone(&self.values.read().unwrap_or_else(PoisonError::into_inner));
        let mut out = Cow::Borrowed(text);
        for value in values.iter() {
            if out.contains(value.as_str()) {
                out = Cow::Owned(out.replace(value.as_str(), MASK));
            }
        }
        if let Cow::Owned(blanked) = blank_named(&out) {
            return Cow::Owned(blanked);
        }
        out
    }
}

/// `%XX` for every byte but the unreserved ones, and with `form` a space is `+`.
pub(crate) fn percent_encode(text: &str, form: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' if form => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `%41` as `A`, and `+` as a space, as a query reads its names.
pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match (bytes[at], escape(bytes, at)) {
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

/// Whether a decoded name still contains at least one percent escape.
pub(crate) fn has_escape(text: &str) -> bool {
    text.match_indices('%')
        .any(|(at, _)| escape(text.as_bytes(), at).is_some())
}

/// One percent escape. Inspect the marker before converting either digit.
fn escape(bytes: &[u8], at: usize) -> Option<u8> {
    if bytes.get(at) != Some(&b'%') {
        return None;
    }
    let high = char::from(*bytes.get(at + 1)?).to_digit(16)?;
    let low = char::from(*bytes.get(at + 2)?).to_digit(16)?;
    u8::try_from(high * 16 + low).ok()
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

/// Where an unquoted value ends: a character that cannot be part of a query value or a field.
fn ends_value(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(byte, b'&' | b'"' | b'\'' | b')' | b']' | b'}' | b',' | b';')
}

/// `text` with the value of every [`NAMES`] entry replaced by [`MASK`], the `value` of a
/// `mode=set_config` request, and every parameter of a notification service in a `mode=test_*`
/// request.
///
/// A value follows `name=`, `name%3D` or `name":`. It is quoted (up to the closing quote, with
/// `\"` skipped) or bare (up to a space, `&`, quote, bracket, comma or semicolon), and one after
/// `%3D` ends at a `%26` too. The name must stand alone: `myapikey=` is not `apikey=`.
pub fn blank_named(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    let mut set_config = None;
    let mut test_request = None;
    while i < bytes.len() {
        let encoded = is_escape(bytes, i, b"3D");
        if !(encoded || matches!(bytes[i], b'=' | b':')) {
            i += 1;
            continue;
        }
        let Some((name_start, name_end)) = name_before(bytes, i) else {
            i += 1;
            continue;
        };
        // For `:`, only a JSON key counts, which is a name inside quotes.
        let json = bytes[i] == b':';
        if json
            && !(name_start > 0
                && bytes[name_start - 1] == b'"'
                && bytes.get(name_end) == Some(&b'"'))
        {
            i += 1;
            continue;
        }
        let raw = &text[name_start..name_end];
        let decoded;
        let name = if raw.contains('%') {
            decoded = percent_decode(raw);
            decoded.as_bytes()
        } else {
            raw.as_bytes()
        };
        let secret = NAMES
            .iter()
            .any(|known| known.as_bytes().eq_ignore_ascii_case(name))
            || (SET_CONFIG_NAME.as_bytes().eq_ignore_ascii_case(name)
                && *set_config.get_or_insert_with(|| is_set_config(bytes)))
            || (is_service_parameter(name)
                && *test_request.get_or_insert_with(|| carries(bytes, TEST_REQUEST)));
        if !secret {
            i += 1;
            continue;
        }
        let mut start = i + if encoded { ENCODED_LEN } else { 1 };
        if json {
            while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
                start += 1;
            }
        }
        let (value_start, value_end) = if encoded {
            (start, encoded_value_end(bytes, start))
        } else {
            value_span(bytes, start)
        };
        if value_end == value_start {
            i += 1;
            continue;
        }
        let out = out.get_or_insert_with(|| String::with_capacity(text.len()));
        out.push_str(&text[copied..value_start]);
        out.push_str(MASK);
        copied = value_end;
        i = value_end;
    }
    match out {
        Some(mut out) => {
            out.push_str(&text[copied..]);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(text),
    }
}

/// Whether the line carries a `mode=set_config` request, in any case, in any order of its
/// parameters.
fn is_set_config(bytes: &[u8]) -> bool {
    carries(bytes, SET_CONFIG)
}

/// Whether `needle` is in the line, in any case.
fn carries(bytes: &[u8], needle: &str) -> bool {
    bytes
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Whether `name` is a parameter of a notification service: one of the prefixes and something after.
fn is_service_parameter(name: &[u8]) -> bool {
    SERVICE_PREFIXES.iter().any(|prefix| {
        name.len() > prefix.len() && name[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    })
}

/// How long `%XX` is.
const ENCODED_LEN: usize = 3;

/// Whether the bytes at `at` are `%` and the two digits `hex`, in any case.
fn is_escape(bytes: &[u8], at: usize, hex: &[u8]) -> bool {
    bytes[at] == b'%'
        && bytes
            .get(at + 1..at + ENCODED_LEN)
            .is_some_and(|digits| digits.eq_ignore_ascii_case(hex))
}

/// Where the value that starts at `start` in a percent-encoded query ends.
fn encoded_value_end(bytes: &[u8], start: usize) -> usize {
    (start..bytes.len())
        .find(|&at| ends_value(bytes[at]) || is_escape(bytes, at, b"26"))
        .unwrap_or(bytes.len())
}

/// Walk backwards over name bytes, including escaped ones. Stop at both raw
/// and escaped query separators so a nested URL never becomes part of a name.
fn name_before(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut end = at;
    if bytes[at] == b':' {
        if end == 0 || bytes[end - 1] != b'"' {
            return None;
        }
        end -= 1;
    }
    let mut start = end;
    while start > 0 {
        if start >= ENCODED_LEN
            && let Some(byte) = escape(bytes, start - ENCODED_LEN)
        {
            if byte == b'.' {
                return None;
            }
            if !is_name_byte(byte) {
                return (start < end).then_some((start, end));
            }
            start -= ENCODED_LEN;
        } else if is_name_byte(bytes[start - 1]) {
            start -= 1;
        } else {
            break;
        }
    }
    if start == end {
        return None;
    }
    // `foo.apikey=` and `a/b=` are not the name alone, but `?apikey=` and ` apikey=` are.
    let alone = start == 0
        || !(bytes[start - 1].is_ascii_alphanumeric()
            || matches!(bytes[start - 1], b'_' | b'-' | b'.'));
    alone.then_some((start, end))
}

/// The value that starts at `start`: inside quotes, or up to the first byte that ends a bare one.
fn value_span(bytes: &[u8], start: usize) -> (usize, usize) {
    match bytes.get(start) {
        Some(b'"' | b'\'') => {
            let quote = bytes[start];
            let mut end = start + 1;
            while end < bytes.len() && bytes[end] != quote {
                if bytes[end] == b'\\' {
                    end += 1;
                }
                end += 1;
            }
            (start + 1, end.min(bytes.len()))
        }
        _ => {
            let mut end = start;
            while end < bytes.len() && !ends_value(bytes[end]) {
                end += 1;
            }
            (start, end)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor(values: &[&str]) -> Redactor {
        let redactor = Redactor::new();
        redactor.replace(values);
        redactor
    }

    #[test]
    fn a_secret_value_is_masked_wherever_it_appears() {
        let r = redactor(&["0123456789abcdef0123456789abcdef", "hunter2hunter2"]);
        for (line, expected) in [
            (
                "GET /fetch/0123456789abcdef0123456789abcdef/x 200",
                "GET /fetch/***/x 200",
            ),
            ("login with hunter2hunter2 failed", "login with *** failed"),
            ("nothing here", "nothing here"),
            (
                "twice 0123456789abcdef0123456789abcdef and 0123456789abcdef0123456789abcdef",
                "twice *** and ***",
            ),
        ] {
            assert_eq!(r.redact(line), expected);
        }
    }

    #[test]
    fn a_secret_is_masked_in_its_url_encoded_forms() {
        let r = redactor(&["pa ss&word/1"]);
        assert_eq!(r.redact("q=pa%20ss%26word%2F1&x=1"), "q=***&x=1");
        assert_eq!(r.redact("q=pa+ss%26word%2F1&x=1"), "q=***&x=1");
        assert_eq!(r.redact("pa ss&word/1"), "***");
    }

    #[test]
    fn a_short_secret_is_not_matched_by_value_so_it_cannot_shred_every_line() {
        let r = redactor(&["pw", "abc", "abcd"]);
        assert_eq!(r.redact("a pw and abc and abcd"), "a pw and abc and ***");
    }

    #[test]
    fn the_set_can_be_replaced_and_a_clone_shares_it() {
        let r = redactor(&["firstsecret"]);
        let other = r.clone();
        r.replace(["secondsecret"]);
        assert_eq!(other.redact("firstsecret secondsecret"), "firstsecret ***");
    }

    #[test]
    fn the_longer_of_two_overlapping_secrets_is_masked_whole() {
        let r = redactor(&["abcdefgh", "abcdefghijkl"]);
        assert_eq!(r.redact("x abcdefghijkl y"), "x *** y");
    }

    #[test]
    fn percent_encoding_a_parameter_name_does_not_expose_the_value() {
        for (line, expected) in [
            ("?api%6Bey=secret&cat=tv", "?api%6Bey=***&cat=tv"),
            ("%3F%74oken%3dprivate%26x%3D2", "%3F%74oken%3d***%26x%3D2"),
            (
                "?%61%70%69%5f%4b%45%59=hidden",
                "?%61%70%69%5f%4b%45%59=***",
            ),
            ("&x%2damz%2dsignature=secret", "&x%2damz%2dsignature=***"),
            (
                "?mode=set_config&val%75e=secret",
                "?mode=set_config&val%75e=***",
            ),
            (
                "?my%61pikey=x&other%2Etoken=y",
                "?my%61pikey=x&other%2Etoken=y",
            ),
            ("?%56=abc&%zz=x", "?%56=abc&%zz=x"),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn the_value_of_a_named_parameter_is_blanked_in_a_query_string() {
        for (line, expected) in [
            (
                "GET /api?mode=queue&apikey=whatever&output=json",
                "GET /api?mode=queue&apikey=***&output=json",
            ),
            ("?API=Mixed&Token=xyz", "?API=***&Token=***"),
            ("/api?t=search&r=abc123&q=x", "/api?t=search&r=***&q=x"),
            ("link=AbC_-123 file=x", "link=*** file=x"),
            (
                "setup_token=0011 nzbkey=22 key=33",
                "setup_token=*** nzbkey=*** key=***",
            ),
            ("mode=auth&key=wrong", "mode=auth&key=***"),
            ("password=a%20b&x=1", "password=***&x=1"),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    /// `addurl` takes a link as a parameter, so the link's own key reaches the line with its `=`
    /// and `&` percent-encoded.
    #[test]
    fn the_key_of_a_link_that_is_itself_a_parameter_is_blanked() {
        for (line, expected) in [
            (
                "/api?mode=addurl&name=https%3A%2F%2Fidx.example%2Fapi%3Ft%3Dget%26apikey%3Dabc&output=json",
                "/api?mode=addurl&name=https%3A%2F%2Fidx.example%2Fapi%3Ft%3Dget%26apikey%3D***&output=json",
            ),
            (
                "?name=http%3a%2f%2fh%2fapi%3fapikey%3dabc%26t%3dget&cat=tv",
                "?name=http%3a%2f%2fh%2fapi%3fapikey%3d***%26t%3dget&cat=tv",
            ),
            (
                "?name=http%3A%2F%2Fh%2Fgetnzb%2Fa.nzb%26i%3D42%26r%3Dabc",
                "?name=http%3A%2F%2Fh%2Fgetnzb%2Fa.nzb%26i%3D42%26r%3D***",
            ),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
        for line in [
            "?name=http%3A%2F%2Fh%2Fapi%3Fmyapikey%3Dabc%26t%3Dget",
            "?name=http%3A%2F%2Fh%2Fapi%3Fapikey%3D%26t%3Dget",
        ] {
            assert_eq!(blank_named(line), line, "{line}");
        }
    }

    #[test]
    fn a_key_of_tmdb_that_is_only_tried_is_blanked_by_its_name() {
        let url = "http://127.0.0.1:1/3/authentication?api_key=KEYTRIED&x=1";
        assert!(!Redactor::new().redact(url).contains("KEYTRIED"));
    }

    #[test]
    fn the_value_of_a_named_field_is_blanked_in_debug_and_json_output() {
        for (line, expected) in [
            (
                r#"request apikey="abc def" ok"#,
                r#"request apikey="***" ok"#,
            ),
            (
                r#"{"password":"p\"w","name":"x"}"#,
                r#"{"password":"***","name":"x"}"#,
            ),
            (r#"{"token": "abc"}"#, r#"{"token": "***"}"#),
            ("password='single quoted' x", "password='***' x"),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn the_value_of_a_set_config_request_is_blanked_whatever_its_keyword() {
        for (line, expected) in [
            (
                "GET /api?mode=set_config&section=misc&keyword=password&value=hunter22x",
                "GET /api?mode=set_config&section=misc&keyword=password&value=***",
            ),
            (
                "GET /api?value=newsecret&section=misc&keyword=api_key&mode=set_config&output=json",
                "GET /api?value=***&section=misc&keyword=api_key&mode=set_config&output=json",
            ),
            (
                "GET /sabnzbd/api?MODE=SET_CONFIG&keyword=no_dupes&Value=3",
                "GET /sabnzbd/api?MODE=SET_CONFIG&keyword=no_dupes&Value=***",
            ),
            (
                r#"uri="/api?mode=set_config&keyword=nzb_key&value=abcdef" status=200"#,
                r#"uri="/api?mode=set_config&keyword=nzb_key&value=***" status=200"#,
            ),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn set_config_default_is_a_set_config_request_so_a_value_it_was_given_is_blanked_and_its_keyword_is_not()
     {
        for (line, expected) in [
            (
                "GET /api?mode=set_config_default&keyword=no_dupes&value=hunter22x",
                "GET /api?mode=set_config_default&keyword=no_dupes&value=***",
            ),
            (
                "GET /api?value=newsecret&keyword=api_key&keyword=no_dupes&mode=set_config_default",
                "GET /api?value=***&keyword=api_key&keyword=no_dupes&mode=set_config_default",
            ),
            (
                "GET /api?mode=set_config_default&keyword=password&keyword=default_pp",
                "GET /api?mode=set_config_default&keyword=password&keyword=default_pp",
            ),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn every_parameter_of_a_notification_service_in_a_test_request_is_blanked() {
        for (line, expected) in [
            (
                "GET /api?mode=test_pushover&pushover_token=azGDORePK8&pushover_userkey=uQiRzpo4DX&pushover_device=phone&apikey=k",
                "GET /api?mode=test_pushover&pushover_token=***&pushover_userkey=***&pushover_device=***&apikey=***",
            ),
            (
                "GET /api?prowl_apikey=0123abcd&mode=test_prowl",
                "GET /api?prowl_apikey=***&mode=test_prowl",
            ),
            (
                "GET /api?mode=test_pushbullet&pushbullet_apikey=o.abcdef&pushbullet_device=d",
                "GET /api?mode=test_pushbullet&pushbullet_apikey=***&pushbullet_device=***",
            ),
            (
                "GET /api?mode=test_apprise&apprise_urls=pover%3A%2F%2Fuser%40token",
                "GET /api?mode=test_apprise&apprise_urls=***",
            ),
            (
                "GET /api?mode=test_nscript&nscript_script=notify.sh&nscript_parameters=a%20b",
                "GET /api?mode=test_nscript&nscript_script=***&nscript_parameters=***",
            ),
            (
                "GET /api?mode=test_email&email_server=smtp.x:587&email_to=a%40b&email_from=c%40d&email_account=me&email_pwd=hunter22",
                "GET /api?mode=test_email&email_server=***&email_to=***&email_from=***&email_account=***&email_pwd=***",
            ),
            (
                "GET /sabnzbd/api?MODE=TEST_PROWL&Prowl_ApiKey=abc",
                "GET /sabnzbd/api?MODE=TEST_PROWL&Prowl_ApiKey=***",
            ),
            (
                r#"uri="/api?mode=test_pushover&pushover_token=abc&x=1" status=200"#,
                r#"uri="/api?mode=test_pushover&pushover_token=***&x=1" status=200"#,
            ),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn what_a_test_request_carries_that_is_not_a_notification_setting_stays() {
        for (line, expected) in [
            (
                "GET /api?mode=test_email&email_to=&host=smtp.x&output=json",
                "GET /api?mode=test_email&email_to=&host=smtp.x&output=json",
            ),
            (
                "GET /api?mode=test_pushover&xpushover_token=abc&my_email_pwd=abc&pushover=abc",
                "GET /api?mode=test_pushover&xpushover_token=abc&my_email_pwd=abc&pushover=abc",
            ),
            (
                "GET /api?mode=config&name=test_server&host=news.example.com&username=me&password=hunter22&connections=2",
                "GET /api?mode=config&name=test_server&host=news.example.com&username=me&password=***&connections=2",
            ),
        ] {
            assert_eq!(blank_named(line), expected, "{line}");
        }
    }

    #[test]
    fn a_notification_parameter_of_any_other_request_is_not_blanked() {
        for line in [
            "GET /api?mode=queue&email_pwd=abc&pushover_token=abc",
            "GET /api?mode=get_config&section=pushover&keyword=pushover_token",
            "GET /api?mode=test&prowl_apikey=abc",
            "GET /api?name=test_prowl&prowl_apikey=abc",
        ] {
            assert_eq!(blank_named(line), line, "{line}");
        }
    }

    #[test]
    fn a_value_parameter_of_any_other_request_is_not_blanked() {
        for line in [
            "GET /api?mode=queue&value=3",
            "GET /api?mode=get_config&section=misc&keyword=no_dupes",
            "GET /api?mode=set_config&section=misc&keyword=no_dupes&values=3",
            "GET /api?mode=set_config&section=misc&keyword=no_dupes&myvalue=3",
            "GET /api?mode=set_config&section=misc&keyword=no_dupes&value=",
        ] {
            assert_eq!(blank_named(line), line, "{line}");
        }
    }

    #[test]
    fn a_name_must_stand_alone_and_an_empty_value_has_nothing_to_blank() {
        for line in [
            "myapikey=abc",
            "x_token=abc",
            "a.password=abc",
            "api2=abc",
            "apikey=",
            "apikey=&x=1",
            "no separators apikey",
            "mode:queue",
            "url: http://h/x",
            "row=1 rows=2",
        ] {
            assert_eq!(blank_named(line), line, "{line}");
        }
    }

    #[test]
    fn a_line_with_nothing_to_hide_is_returned_as_it_came() {
        let r = redactor(&["secretvalue"]);
        let line = "listening on 127.0.0.1:7272";
        assert!(matches!(r.redact(line), Cow::Borrowed(_)));
    }

    #[test]
    fn a_value_is_blanked_even_when_the_secret_set_is_empty() {
        let r = Redactor::new();
        assert_eq!(r.redact("GET /api?apikey=abc"), "GET /api?apikey=***");
    }

    #[test]
    fn text_that_is_not_ascii_is_kept_intact_around_a_blanked_value() {
        assert_eq!(
            blank_named("héllo apikey=sécret wörld"),
            "héllo apikey=*** wörld"
        );
    }
}
