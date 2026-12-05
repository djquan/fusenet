//! The client request corpus of `fusenet-server/tests/client-requests/`, read for tests that send a
//! client's request to the running binary: the method, the path and query as the client writes
//! them, the headers in its order, and its body.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use super::serve::Req;

/// The recorded key of the corpus, which a test swaps for the server's own.
pub const RECORDED_KEY: &str = "0123456789abcdef0123456789abcdef";

pub struct Entry {
    pub name: String,
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// `client-requests/<name>.toml`.
pub fn entry(name: &str) -> Entry {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fusenet-server/tests/client-requests")
        .join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let table: toml::Table = text.parse().unwrap();
    let string = |key: &str| {
        table
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
    };
    let headers = table
        .get("headers")
        .and_then(toml::Value::as_array)
        .map(|list| {
            list.iter()
                .map(|pair| {
                    let pair = pair.as_array().unwrap();
                    (
                        pair[0].as_str().unwrap().to_owned(),
                        pair[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Entry {
        name: name.to_owned(),
        method: string("method").unwrap(),
        path: string("path").unwrap(),
        headers,
        body: string("body").unwrap_or_default().into_bytes(),
    }
}

impl Entry {
    /// Changes the text of the path, as a test swaps the key or a link.
    #[must_use]
    pub fn replace(mut self, from: &str, to: &str) -> Self {
        assert!(self.path.contains(from), "{} has no {from}", self.name);
        self.path = self.path.replace(from, to);
        self
    }

    /// The request to send. The client's headers go in its order, except a `Content-Length`,
    /// which the sender writes from the body.
    pub fn request(&self) -> Req {
        let mut request = match self.method.as_str() {
            "GET" => Req::get(&self.path),
            "POST" => Req::post(&self.path),
            other => panic!("{other}"),
        };
        for (name, value) in &self.headers {
            if !name.eq_ignore_ascii_case("content-length") {
                request = request.header(name, value);
            }
        }
        request.body(self.body.clone())
    }
}
