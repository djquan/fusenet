//! The files `GET /static/{name}` serves (router row 12): the stylesheet, the page script, the
//! icon and the two vendored htmx files, built into the binary.
//!
//! A file is served under a name that holds a hash of its content, so a page that links it never
//! sees a stale copy and the browser may keep it for a year. `Assets::get` is how a template
//! learns the name: it is not written down anywhere else.

use std::sync::LazyLock;

use axum::body::Body;
use axum::http::{HeaderValue, Method, Response, StatusCode, header};
use sha2::{Digest, Sha256};

use crate::http::auth::password::hex;
use crate::http::ctx::Ctx;
use crate::http::reply;

/// How many hex digits of the hash a file's name carries.
const NAME_HASH: usize = 16;

/// Which file. A template asks for one by this, not by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    Css,
    Htmx,
    HtmxSse,
    Script,
    Icon,
}

struct Source {
    file: File,
    stem: &'static str,
    extension: &'static str,
    kind: &'static str,
    bytes: &'static [u8],
}

const SOURCES: [Source; 5] = [
    Source {
        file: File::Css,
        stem: "app",
        extension: "css",
        kind: "text/css; charset=utf-8",
        bytes: include_bytes!("../../../static/app.css"),
    },
    Source {
        file: File::Htmx,
        stem: "htmx",
        extension: "js",
        kind: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../../static/htmx.min.js"),
    },
    Source {
        file: File::HtmxSse,
        stem: "htmx-sse",
        extension: "js",
        kind: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../../static/htmx-sse.min.js"),
    },
    Source {
        file: File::Script,
        stem: "app",
        extension: "js",
        kind: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../../static/app.js"),
    },
    Source {
        file: File::Icon,
        stem: "icon",
        extension: "svg",
        kind: "image/svg+xml",
        bytes: include_bytes!("../../../static/icon.svg"),
    },
];

/// One file as it is served.
#[derive(Debug)]
pub struct Asset {
    file: File,
    /// `app.3fa9c2d1e07b4a56.css`
    name: String,
    kind: &'static str,
    bytes: &'static [u8],
    /// The quoted SHA-256 of the content.
    etag: String,
}

/// Every file, with the name it is served under.
#[derive(Debug)]
pub struct Assets {
    all: Vec<Asset>,
}

static ASSETS: LazyLock<Assets> = LazyLock::new(|| Assets {
    all: SOURCES
        .iter()
        .map(|source| {
            let digest = hex(&Sha256::digest(source.bytes));
            Asset {
                file: source.file,
                name: format!(
                    "{}.{}.{}",
                    source.stem,
                    &digest[..NAME_HASH],
                    source.extension
                ),
                kind: source.kind,
                bytes: source.bytes,
                etag: format!("\"{digest}\""),
            }
        })
        .collect(),
});

impl Assets {
    /// The files of this build.
    pub fn all() -> &'static Self {
        &ASSETS
    }

    /// The name `file` is served under.
    pub fn name(&self, file: File) -> &str {
        self.all
            .iter()
            .find(|asset| asset.file == file)
            .map_or("", |asset| asset.name.as_str())
    }

    fn named(&self, name: &str) -> Option<&Asset> {
        self.all.iter().find(|asset| asset.name == name)
    }
}

/// Whether an `If-None-Match` value holds `etag`, as a list of entity tags or `*`.
fn matches(offered: &str, etag: &str) -> bool {
    offered.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
    })
}

/// Row 12: the file named in the path, or a 404. No session and no `Host` check: a file reveals
/// nothing a visitor could not read from the binary.
pub fn serve(ctx: &Ctx) -> Response<Body> {
    let name = ctx.request.path().strip_prefix("/static/").unwrap_or("");
    let Some(asset) = Assets::all().named(name) else {
        return reply::text(StatusCode::NOT_FOUND, "not found");
    };
    let not_modified = ctx
        .header("if-none-match")
        .is_some_and(|offered| matches(offered, &asset.etag));
    let mut response = if not_modified {
        reply::empty(StatusCode::NOT_MODIFIED)
    } else {
        let mut response = Response::new(Body::from(asset.bytes));
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(asset.kind));
        response
    };
    let headers = response.headers_mut();
    if let Ok(etag) = HeaderValue::from_str(&asset.etag) {
        headers.insert(header::ETAG, etag);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if ctx.request.head.method == Method::HEAD {
        *response.body_mut() = Body::empty();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checksums `static/VENDOR.md` records, and the files they name.
    const VENDORED: [(File, &str); 2] = [
        (
            File::Htmx,
            "d6fdc75f204e6bdefa99b69bf1e6d4ac69b8a364f77929f45c13476b4000f717",
        ),
        (
            File::HtmxSse,
            "98a46496de0c3605fbffdce9167ba427bdd9553184f83f149c261891a92c0136",
        ),
    ];

    #[test]
    fn the_vendored_files_are_the_ones_vendor_md_names() {
        let record = include_str!("../../../static/VENDOR.md");
        for (file, sum) in VENDORED {
            let source = SOURCES.iter().find(|source| source.file == file).unwrap();
            assert_eq!(hex(&Sha256::digest(source.bytes)), sum, "{file:?}");
            assert!(record.contains(sum), "VENDOR.md records {sum}");
        }
    }

    /// A merge of two lanes' rules can leave a block open where one lane's text ends and the
    /// other's begins, and the browser then drops every rule after it. No test sees that: the pages
    /// still load. A rule at the left margin starts at depth 0, and the file ends there.
    #[test]
    fn the_stylesheets_blocks_open_and_close_in_place() {
        let css = std::str::from_utf8(
            SOURCES
                .iter()
                .find(|source| source.file == File::Css)
                .unwrap()
                .bytes,
        )
        .unwrap();
        let mut depth = 0_i32;
        let mut in_comment = false;
        for (number, line) in css.lines().enumerate() {
            let number = number + 1;
            let starts_a_rule = !in_comment
                && line
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace() && c != '}' && c != '/');
            assert!(
                !starts_a_rule || depth == 0,
                "line {number} starts a rule inside an open block: {line}"
            );
            let mut rest = line;
            while !rest.is_empty() {
                if in_comment {
                    match rest.find("*/") {
                        Some(end) => {
                            in_comment = false;
                            rest = &rest[end + 2..];
                        }
                        None => break,
                    }
                    continue;
                }
                let Some(at) = rest.find(['{', '}', '/']) else {
                    break;
                };
                match rest.as_bytes()[at] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ if rest[at..].starts_with("/*") => {
                        in_comment = true;
                        rest = &rest[at + 2..];
                        continue;
                    }
                    _ => {}
                }
                assert!(depth >= 0, "line {number} closes a block that is not open");
                rest = &rest[at + 1..];
            }
        }
        assert_eq!(depth, 0, "the stylesheet ends inside an open block");
    }

    #[test]
    fn a_name_has_the_hash_of_its_content_and_the_same_content_has_the_same_name() {
        let assets = Assets::all();
        for source in &SOURCES {
            let name = assets.name(source.file);
            let digest = hex(&Sha256::digest(source.bytes));
            assert_eq!(
                name,
                format!(
                    "{}.{}.{}",
                    source.stem,
                    &digest[..NAME_HASH],
                    source.extension
                )
            );
            assert!(assets.named(name).is_some());
        }
        assert!(
            assets.named("app.css").is_none(),
            "the bare name is not served"
        );
        assert!(assets.named("").is_none());
    }

    #[test]
    fn an_if_none_match_matches_an_entity_tag_in_a_list_a_weak_one_and_a_star() {
        let etag = "\"abc\"";
        assert!(matches("\"abc\"", etag));
        assert!(matches("\"x\", \"abc\"", etag));
        assert!(matches("W/\"abc\"", etag));
        assert!(matches("*", etag));
        assert!(!matches("\"abd\"", etag));
        assert!(!matches("", etag));
        assert!(!matches("abc", etag));
    }
}
