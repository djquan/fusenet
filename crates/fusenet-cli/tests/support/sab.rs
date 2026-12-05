//! The SABnzbd API as a client of the real binary uses it: NZBs, multipart uploads, and answers
//! read as JSON.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::json::Json;
use super::serve::{Req, Serve};

/// An NZB with one file of two articles. `tag` makes its bytes, and so its content, its own.
pub fn nzb(tag: &str, title: Option<&str>) -> Vec<u8> {
    let head = title.map_or_else(String::new, |title| {
        format!("<head><meta type=\"title\">{title}</meta></head>")
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">{head}\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} - &quot;{tag}.bin&quot; yEnc (1/2)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"1000\" number=\"1\">{tag}.1@x.test</segment>\
         <segment bytes=\"500\" number=\"2\">{tag}.2@x.test</segment></segments></file></nzb>\n"
    )
    .into_bytes()
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub const BOUNDARY: &str = "----fusenettest";

/// A POST to `path` with a multipart body of `(field, file name, bytes)` file parts and
/// `(field, value)` fields.
pub fn multipart(path: &str, files: &[(&str, &str, &[u8])], fields: &[(&str, &str)]) -> Req {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (field, file_name, bytes) in files {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; \
                 filename=\"{file_name}\"\r\nContent-Type: application/x-nzb\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    Req::post(path)
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
}

/// A call to the SABnzbd API with a key, as JSON.
pub async fn api(serve: &Serve, query: &str, key: &str) -> Json {
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

/// An upload with `query`, answered as JSON.
pub async fn upload(serve: &Serve, query: &str, key: &str, files: &[(&str, &str, &[u8])]) -> Json {
    let path = format!("/api?{query}&apikey={key}&output=json");
    let response = serve.send(&multipart(&path, files, &[])).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

/// The one id a successful add answers.
pub fn added(answer: &Json) -> String {
    assert!(answer.get("status").bool(), "{answer:?}");
    let ids = answer.get("nzo_ids").arr();
    assert_eq!(ids.len(), 1, "{answer:?}");
    ids[0].str().to_owned()
}

pub fn slot<'a>(queue: &'a Json, id: &str) -> &'a Json {
    queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("nzo_id").str() == id)
        .unwrap_or_else(|| panic!("{id} is not in {queue:?}"))
}

pub fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
