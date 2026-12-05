//! Reads a fixture's `<name>.request.txt` (a `curl` command line) and writes the HTTP request
//! curl sent for it, so a test can send the same bytes to another server.
//!
//! The recorded lines lost their shell quoting: the URL is the last single-quoted word, and a
//! `-F` or `-H` value may contain spaces. An option starts at a known option word and runs to the
//! next one. Only the options the 150 fixtures use are known; any other option is an error.

use super::rawhttp::RawRequest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurlRequest {
    pub method: String,
    /// Path and query as curl was given them.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub form: Vec<FormPart>,
    pub urlencoded: Vec<(String, String)>,
    /// `--data ''` or `--data-urlencode`: a urlencoded body, possibly empty.
    pub has_data: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormPart {
    Text {
        name: String,
        value: String,
    },
    File {
        name: String,
        path: String,
        filename: String,
        content_type: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct CurlError(pub String);

impl std::fmt::Display for CurlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for CurlError {}

const OPTIONS: &[&str] = &["-X", "-F", "-H", "-o", "-r", "--data", "--data-urlencode"];

pub fn parse(line: &str) -> Result<CurlRequest, CurlError> {
    let line = line.trim();
    let rest = line
        .strip_prefix("curl")
        .ok_or_else(|| CurlError(format!("not a curl line: {line}")))?;
    let rest = rest.trim_end();
    let without_quote = rest
        .strip_suffix('\'')
        .ok_or_else(|| CurlError(format!("no quoted URL: {line}")))?;
    let open = without_quote
        .rfind('\'')
        .ok_or_else(|| CurlError(format!("no quoted URL: {line}")))?;
    let url = &without_quote[open + 1..];
    let options = &without_quote[..open];

    let target = url
        .split_once("://")
        .and_then(|(_, after)| after.find('/').map(|i| after[i..].to_owned()))
        .ok_or_else(|| CurlError(format!("no path in URL {url}")))?;

    // (option, value) pairs.
    let mut pairs: Vec<(&str, String)> = Vec::new();
    for word in options.split_whitespace() {
        if OPTIONS.contains(&word) {
            pairs.push((word, String::new()));
        } else if word.starts_with('-') {
            return Err(CurlError(format!("unknown option {word}")));
        } else if let Some((_, value)) = pairs.last_mut() {
            if !value.is_empty() {
                value.push(' ');
            }
            value.push_str(word);
        } else {
            return Err(CurlError(format!("stray word {word}")));
        }
    }

    let mut req = CurlRequest {
        method: String::new(),
        target,
        headers: Vec::new(),
        form: Vec::new(),
        urlencoded: Vec::new(),
        has_data: false,
    };
    let mut explicit_method = None;
    for (opt, value) in pairs {
        match opt {
            "-X" => explicit_method = Some(value),
            "-o" => {}
            "-r" => req.headers.push(("Range".into(), format!("bytes={value}"))),
            "-H" => {
                let (n, v) = value
                    .split_once(':')
                    .ok_or_else(|| CurlError(format!("bad header {value}")))?;
                req.headers.push((n.trim().to_owned(), v.trim().to_owned()));
            }
            "-F" => req.form.push(parse_form(&value)?),
            "--data" => {
                req.has_data = true;
                if !value.is_empty() {
                    return Err(CurlError(format!(
                        "--data with a value is not in any fixture: {value}"
                    )));
                }
            }
            "--data-urlencode" => {
                req.has_data = true;
                let (n, v) = value
                    .split_once('=')
                    .ok_or_else(|| CurlError(format!("bad --data-urlencode {value}")))?;
                req.urlencoded.push((n.to_owned(), v.to_owned()));
            }
            other => return Err(CurlError(format!("unhandled option {other}"))),
        }
    }
    req.method = explicit_method.unwrap_or_else(|| {
        if req.has_data || !req.form.is_empty() {
            "POST"
        } else {
            "GET"
        }
        .to_owned()
    });
    Ok(req)
}

fn parse_form(value: &str) -> Result<FormPart, CurlError> {
    let (name, rest) = value
        .split_once('=')
        .ok_or_else(|| CurlError(format!("bad -F {value}")))?;
    let Some(file) = rest.strip_prefix('@') else {
        return Ok(FormPart::Text {
            name: name.to_owned(),
            value: rest.to_owned(),
        });
    };
    let mut pieces = file.split(';');
    let path = pieces.next().unwrap_or_default().to_owned();
    let mut filename = path.rsplit('/').next().unwrap_or_default().to_owned();
    let mut content_type = "application/octet-stream".to_owned();
    for piece in pieces {
        if let Some(f) = piece.strip_prefix("filename=") {
            filename = f.to_owned();
        } else if let Some(t) = piece.strip_prefix("type=") {
            content_type = t.to_owned();
        } else {
            return Err(CurlError(format!("unknown -F attribute {piece}")));
        }
    }
    Ok(FormPart::File {
        name: name.to_owned(),
        path,
        filename,
        content_type,
    })
}

/// The bytes of a file the fixture host had on disk. Only the routing of the part matters, so
/// an NZB is a small NZB and anything else is a few bytes of junk.
pub fn stand_in_file(path: &str) -> Vec<u8> {
    if path.ends_with(".nzb") {
        STAND_IN_NZB.as_bytes().to_vec()
    } else {
        b"box1\n".to_vec()
    }
}

pub const STAND_IN_NZB: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"><file poster=\"a@fusenet.test\" date=\"1\" subject=\"s\"><groups><group>alt.binaries.test</group></groups><segments><segment bytes=\"1\" number=\"1\">a@fusenet.test</segment></segments></file></nzb>\n";

const BOUNDARY: &str = "------------------------fusenetcurlboundary01";

/// Percent-encodes as curl's `--data-urlencode` does.
fn curl_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl CurlRequest {
    /// The request curl would send, with `/api` and the rest of the path unchanged.
    pub fn to_raw(&self) -> RawRequest {
        self.to_raw_with(stand_in_file)
    }

    /// As [`to_raw`](Self::to_raw), with `file` giving the bytes of the file at each path a part
    /// uploads, for a replay that needs a file the server can really use.
    pub fn to_raw_with(&self, file: impl Fn(&str) -> Vec<u8>) -> RawRequest {
        let mut headers = vec![
            ("User-Agent".to_owned(), "curl/8.18.0".to_owned()),
            ("Accept".to_owned(), "*/*".to_owned()),
        ];
        headers.extend(self.headers.iter().cloned());
        let body = if !self.form.is_empty() {
            headers.push((
                "Content-Type".into(),
                format!("multipart/form-data; boundary={BOUNDARY}"),
            ));
            multipart(&self.form, &file)
        } else if self.has_data {
            headers.push((
                "Content-Type".into(),
                "application/x-www-form-urlencoded".into(),
            ));
            self.urlencoded
                .iter()
                .map(|(n, v)| format!("{n}={}", curl_encode(v)))
                .collect::<Vec<_>>()
                .join("&")
                .into_bytes()
        } else {
            Vec::new()
        };
        RawRequest {
            method: self.method.clone(),
            target: self.target.clone(),
            headers,
            body,
        }
    }
}

fn multipart(parts: &[FormPart], file: &impl Fn(&str) -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        match part {
            FormPart::Text { name, value } => {
                out.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                        .as_bytes(),
                );
            }
            FormPart::File {
                name,
                path,
                filename,
                content_type,
            } => {
                out.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(&file(path));
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    out
}
