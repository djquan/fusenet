//! A sentence for the page's notice, sent by a handler of htmx.
//!
//! ```text
//!   handler ──► with_notice(response, Kind::Ok, "Deleted Alpha.")
//!                 └─ HX-Trigger: {"notice":{"kind":"ok","text":"Deleted Alpha."}}
//!   htmx ──► a `notice` event on the page ──► app.js shows it in #notice
//! ```
//!
//! An answer that is an error needs none of this: a 4xx or 5xx whose body is a sentence is shown
//! as a red notice that stays until it is closed. This is for the answer that went well and has
//! words to say, which shows teal for five seconds.

use axum::body::Body;
use axum::http::{HeaderValue, Response};
use serde_json::json;

/// How long a notice stays and what it looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Teal, and gone after five seconds.
    Ok,
    /// Red, and there until it is closed.
    Error,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// `response` with `text` to show as a notice of `kind`.
pub fn with_notice(mut response: Response<Body>, kind: Kind, text: &str) -> Response<Body> {
    if let Ok(value) = HeaderValue::from_str(&trigger(kind, text)) {
        response.headers_mut().insert("hx-trigger", value);
    }
    response
}

/// The header's value. A header is read as Latin-1, so a letter outside ASCII is written as the
/// escape JSON has for it.
fn trigger(kind: Kind, text: &str) -> String {
    let json = json!({"notice": {"kind": kind.name(), "text": text}}).to_string();
    let mut ascii = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() && !c.is_ascii_control() {
            ascii.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    ascii
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn a_notice_travels_in_hx_trigger_as_json() {
        let answer = with_notice(Response::new(Body::empty()), Kind::Ok, "Deleted \"Alpha\".");
        let header = answer.headers()["hx-trigger"].to_str().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(header).unwrap();
        assert_eq!(
            parsed,
            json!({"notice": {"kind": "ok", "text": "Deleted \"Alpha\"."}})
        );
        assert_eq!(answer.status(), StatusCode::OK);
    }

    #[test]
    fn a_letter_outside_ascii_survives_a_header_that_is_read_as_latin_1() {
        for text in [
            "Back online… ça va",
            "emoji \u{1f600} and a tab\there",
            "line\nbreak",
        ] {
            let header = trigger(Kind::Error, text);
            assert!(header.is_ascii(), "{header}");
            assert!(!header.contains('\n') && !header.contains('\t'), "{header}");
            let parsed: serde_json::Value = serde_json::from_str(&header).unwrap();
            assert_eq!(parsed["notice"]["text"], text);
            assert_eq!(parsed["notice"]["kind"], "error");
        }
    }
}
