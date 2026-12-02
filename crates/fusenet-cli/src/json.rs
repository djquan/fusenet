//! Just enough JSON to print one flat or lightly nested object per line.
//!
//! The event vocabulary is closed and small, so a writer is shorter than a dependency, and
//! this crate's approved dependencies do not include a JSON one.

/// A JSON object under construction. Keys come out in the order they were added.
#[derive(Debug, Default)]
pub struct Object {
    text: String,
}

impl Object {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(&mut self, key: &str) {
        self.text.push(if self.text.is_empty() { '{' } else { ',' });
        quote(key, &mut self.text);
        self.text.push(':');
    }

    pub fn str(mut self, key: &str, value: &str) -> Self {
        self.key(key);
        quote(value, &mut self.text);
        self
    }

    pub fn uint(mut self, key: &str, value: u64) -> Self {
        self.key(key);
        self.text.push_str(&value.to_string());
        self
    }

    pub fn bool(mut self, key: &str, value: bool) -> Self {
        self.key(key);
        self.text.push_str(if value { "true" } else { "false" });
        self
    }

    pub fn float(mut self, key: &str, value: f64) -> Self {
        self.key(key);
        if value.is_finite() {
            self.text.push_str(&format!("{value:.3}"));
        } else {
            self.text.push_str("null");
        }
        self
    }

    /// `json` must already be valid JSON: another object or an array.
    pub fn raw(mut self, key: &str, json: &str) -> Self {
        self.key(key);
        self.text.push_str(json);
        self
    }

    pub fn finish(mut self) -> String {
        if self.text.is_empty() {
            self.text.push('{');
        }
        self.text.push('}');
        self.text
    }
}

/// `[a,b,c]` from items that are already JSON.
pub fn array(items: impl IntoIterator<Item = String>) -> String {
    let joined: Vec<String> = items.into_iter().collect();
    format!("[{}]", joined.join(","))
}

fn quote(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' || c == '\u{7f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_come_out_in_order_with_their_types() {
        let line = Object::new()
            .str("event", "state")
            .uint("n", 7)
            .float("rate", 1.5)
            .raw("files", &array(["1".to_owned(), "\"x\"".to_owned()]))
            .finish();
        assert_eq!(
            line,
            r#"{"event":"state","n":7,"rate":1.500,"files":[1,"x"]}"#
        );
    }

    #[test]
    fn an_empty_object_and_array_are_valid() {
        assert_eq!(Object::new().finish(), "{}");
        assert_eq!(array([]), "[]");
    }

    #[test]
    fn strings_are_escaped_so_a_line_never_breaks() {
        let line = Object::new()
            .str("k\"ey", "a\"b\\c\nd\re\tf\0g\u{7f}h \u{e9}\u{1f600}")
            .finish();
        assert_eq!(
            line,
            "{\"k\\\"ey\":\"a\\\"b\\\\c\\nd\\re\\tf\\u0000g\\u007fh \u{e9}\u{1f600}\"}"
        );
        assert!(!line.contains('\n'));
    }

    #[test]
    fn a_number_that_is_not_finite_is_null() {
        assert_eq!(Object::new().float("x", f64::NAN).finish(), r#"{"x":null}"#);
        assert_eq!(
            Object::new().float("x", f64::INFINITY).finish(),
            r#"{"x":null}"#
        );
    }
}
