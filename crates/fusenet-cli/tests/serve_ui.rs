//! The UI's shell through the real binary: the assets, the headers every page carries, the
//! navigation, and the pages that are not built yet. The pages' own behaviour is in
//! `serve_ui_queue.rs`, and what a browser makes of them is in `serve_ui_browser.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::serve::{Opts, Req, Resp, Serve, config_text};

const PASSWORD: &str = "a good password 42";

/// The CSP of every page, whole, so that loosening it is a decision.
const CSP: &str = "default-src 'self'; script-src 'self'; frame-ancestors 'self'; \
                   base-uri 'none'; form-action 'self'; object-src 'none'";

/// The pages that need a session, with the entry of the navigation each marks as the current one.
const PAGES: [(&str, &str); 12] = [
    ("/", "Home"),
    ("/queue", "Queue"),
    ("/history", "History"),
    ("/search", "Search"),
    ("/series", "Series"),
    ("/movies", "Movies"),
    ("/series/wanted", "Series"),
    ("/series/upcoming", "Series"),
    ("/settings/indexers", "Settings"),
    ("/settings/servers", "Settings"),
    ("/system/status", "System"),
    ("/more", "More"),
];

fn with_password(extra: &str) -> Opts {
    Opts {
        config: Some(config_text(extra)),
        password: Some(PASSWORD),
        ..Opts::default()
    }
}

async fn sign_in(serve: &Serve) -> String {
    let attempt = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

/// Each `href` and `src` of the page that goes to `/static/`, with whatever `url_base` is in
/// front of it, in the order the page has them.
fn static_links(page: &str) -> Vec<String> {
    let mut found = Vec::new();
    for attribute in ["href=\"", "src=\""] {
        for (at, _) in page.match_indices(attribute) {
            let value = &page[at + attribute.len()..];
            let value = &value[..value.find('"').unwrap()];
            if value.contains("/static/") {
                found.push((at, value.to_owned()));
            }
        }
    }
    found.sort();
    found.into_iter().map(|(_, value)| value).collect()
}

/// The entries of the page's main navigation: where each goes, its text, and whether it is
/// marked as the page you are on.
fn nav(page: &str) -> Vec<(String, String, bool)> {
    let start = page.find("<nav").expect("a page with a navigation");
    let end = start + page[start..].find("</nav>").expect("the navigation ends");
    let mut entries = Vec::new();
    for chunk in page[start..end].split("<a ").skip(1) {
        let tag_end = chunk.find('>').unwrap();
        let (tag, rest) = chunk.split_at(tag_end);
        let href = tag
            .split("href=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap()
            .to_owned();
        let inner = rest[1..].split("</a>").next().unwrap();
        let (label, icon) = inner.split_once("<svg ").expect("each place has an icon");
        assert!(
            icon.starts_with("aria-hidden=\"true\""),
            "the label names the link"
        );
        let label = label.trim().to_owned();
        entries.push((href, label, tag.contains("aria-current=\"page\"")));
    }
    entries
}

fn headers_of_a_page(response: &Resp, what: &str) {
    assert_eq!(
        response.header("content-security-policy"),
        Some(CSP),
        "{what}"
    );
    assert_eq!(
        response.header("x-frame-options"),
        Some("SAMEORIGIN"),
        "{what}"
    );
    assert_eq!(
        response.header("x-content-type-options"),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(response.header("cache-control"), Some("no-store"), "{what}");
    assert_eq!(
        response.header("referrer-policy"),
        Some("same-origin"),
        "{what}"
    );
}

/// Every `<script` has a `src`, and nothing styles or scripts a page from inside it, which the
/// CSP would block and which would mean the page only works where it is not enforced.
pub(crate) fn assert_nothing_inline(page: &str, what: &str) {
    for (at, _) in page.match_indices("<script") {
        let tag = &page[at..at + page[at..].find('>').unwrap()];
        assert!(tag.contains(" src=\""), "{what}: an inline script: {tag}");
        let close = page[at..].find("</script>").unwrap();
        assert_eq!(
            page[at + tag.len() + 1..at + close].trim(),
            "",
            "{what}: a script with a body"
        );
    }
    assert!(!page.contains("<style"), "{what}: a <style> element");
    assert!(!page.contains(" style=\""), "{what}: a style attribute");
    let lower = page.to_ascii_lowercase();
    for handler in [
        "onclick=",
        "onload=",
        "onerror=",
        "onsubmit=",
        "onchange=",
        "javascript:",
    ] {
        assert!(!lower.contains(handler), "{what}: {handler}");
    }
}

#[tokio::test]
async fn the_pages_link_hashed_assets_that_are_served_immutable_with_an_etag() {
    let serve = Serve::start("ui-assets", with_password("")).await;
    let session = sign_in(&serve).await;
    let page = serve
        .send(&Req::get("/queue").cookie(&session))
        .await
        .text();
    let links = static_links(&page);
    assert!(
        links.iter().any(|link| link.ends_with(".css")),
        "a stylesheet: {links:?}"
    );
    assert!(
        links.iter().any(|link| link.ends_with(".svg")),
        "an icon, so a browser does not ask for /favicon.ico: {links:?}"
    );
    let scripts: Vec<&String> = links.iter().filter(|l| l.ends_with(".js")).collect();
    assert!(
        scripts.len() >= 3,
        "htmx, its SSE extension and the page's script: {links:?}"
    );
    for link in &links {
        let name = link.strip_prefix("/static/").unwrap();
        let stem = name.rsplit_once('.').unwrap().0;
        assert!(
            stem.rsplit_once('.').is_some_and(
                |(_, hash)| hash.len() >= 12 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            ),
            "{link} carries a hash of its content before the extension"
        );
        let asset = serve.send(&Req::get(link)).await;
        assert_eq!(asset.status, 200, "{link}");
        assert_eq!(
            asset.header("cache-control"),
            Some("public, max-age=31536000, immutable"),
            "{link}"
        );
        assert_eq!(asset.header("x-content-type-options"), Some("nosniff"));
        let etag = asset
            .header("etag")
            .unwrap_or_else(|| panic!("{link}: no ETag"));
        assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
        assert!(!asset.body.is_empty(), "{link}");
        let kind = asset.header("content-type").unwrap();
        let expected = match link.rsplit('.').next().unwrap() {
            "css" => "text/css; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "svg" => "image/svg+xml",
            other => panic!("{link}: a file of kind {other}"),
        };
        assert_eq!(kind, expected, "{link}");
        let again = serve
            .send(&Req::get(link).header("If-None-Match", etag))
            .await;
        assert_eq!(again.status, 304, "{link}: the same ETag");
        assert!(again.body.is_empty());
        assert_eq!(again.header("etag"), Some(etag));
        let other = serve
            .send(&Req::get(link).header("If-None-Match", "\"something-else\""))
            .await;
        assert_eq!(other.status, 200, "{link}: another ETag");
        let listed = serve
            .send(&Req::get(link).header("If-None-Match", &format!("\"nope\", {etag}")))
            .await;
        assert_eq!(listed.status, 304, "{link}: a list that holds the ETag");
        let head = serve.send(&Req::get(link).method("HEAD")).await;
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
    }
}

#[tokio::test]
async fn an_asset_is_sent_gzipped_to_a_browser_that_takes_gzip_and_a_page_never_is() {
    use std::io::Read;

    let serve = Serve::start("ui-assets-gzip", with_password("")).await;
    let session = sign_in(&serve).await;
    let page = serve
        .send(
            &Req::get("/queue")
                .cookie(&session)
                .header("Accept-Encoding", "gzip, deflate, br"),
        )
        .await;
    assert_eq!(
        page.header("content-encoding"),
        None,
        "a page carries its CSRF token and is never compressed"
    );
    let links = static_links(&page.text());
    assert!(links.len() >= 5, "{links:?}");
    for link in &links {
        let plain = serve.send(&Req::get(link)).await;
        assert_eq!(plain.header("content-encoding"), None, "{link}");
        assert_eq!(plain.header("vary"), Some("Accept-Encoding"), "{link}");
        let plain_etag = plain.header("etag").unwrap().to_owned();

        for accepted in ["gzip, deflate, br", "br;q=1.0, GZIP;q=0.5", "*"] {
            let zipped = serve
                .send(&Req::get(link).header("Accept-Encoding", accepted))
                .await;
            assert_eq!(zipped.status, 200, "{link} {accepted}");
            assert_eq!(
                zipped.header("content-encoding"),
                Some("gzip"),
                "{link} {accepted}"
            );
            assert_eq!(zipped.header("vary"), Some("Accept-Encoding"), "{link}");
            assert_eq!(
                zipped.header("content-type"),
                plain.header("content-type"),
                "{link}"
            );
            let mut inflated = Vec::new();
            flate2::read::GzDecoder::new(zipped.body.as_slice())
                .read_to_end(&mut inflated)
                .unwrap();
            assert_eq!(inflated, plain.body, "{link}: the gzip is the same file");
            let zipped_etag = zipped.header("etag").unwrap();
            assert_ne!(zipped_etag, plain_etag, "{link}: each encoding has its tag");

            let again = serve
                .send(
                    &Req::get(link)
                        .header("Accept-Encoding", accepted)
                        .header("If-None-Match", zipped_etag),
                )
                .await;
            assert_eq!(again.status, 304, "{link}: the gzip's own tag");
            assert_eq!(again.header("etag"), Some(zipped_etag));
            assert_eq!(again.header("vary"), Some("Accept-Encoding"));
            let other = serve
                .send(
                    &Req::get(link)
                        .header("Accept-Encoding", accepted)
                        .header("If-None-Match", &plain_etag),
                )
                .await;
            assert_eq!(
                other.status, 200,
                "{link}: the plain file's tag does not stand for the gzip"
            );
        }

        for refused in [
            "gzip;q=0",
            "identity",
            "deflate, br",
            "gzip;q=0.000, *;q=0.5",
        ] {
            let response = serve
                .send(&Req::get(link).header("Accept-Encoding", refused))
                .await;
            assert_eq!(
                response.header("content-encoding"),
                None,
                "{link}: {refused}"
            );
            assert_eq!(response.body, plain.body, "{link}: {refused}");
            assert_eq!(response.header("etag"), Some(plain_etag.as_str()));
        }
    }
}

#[tokio::test]
async fn an_asset_needs_no_session_and_no_host_and_a_name_that_is_not_in_the_table_is_a_404() {
    let serve = Serve::start("ui-assets-open", with_password("")).await;
    let session = sign_in(&serve).await;
    let page = serve
        .send(&Req::get("/queue").cookie(&session))
        .await
        .text();
    let css = static_links(&page)
        .into_iter()
        .find(|link| link.ends_with(".css"))
        .unwrap();
    let foreign = serve
        .send(&Req::get(&css).host("fusenet.example.org"))
        .await;
    assert_eq!(foreign.status, 200, "no cookie, any Host");
    for path in [
        "/static/app.css",
        "/static/htmx.min.js",
        "/static/app.0000000000000000.css",
        "/static/../Cargo.toml",
        "/static/%2e%2e%2fconfig.toml",
        "/static/",
        "/static/a/b",
    ] {
        let response = serve.send(&Req::get(path)).await;
        assert!(
            response.status == 404 || response.status == 400,
            "{path}: {}",
            response.status
        );
        assert!(!response.text().contains("api_key"), "{path}");
    }
    let post = serve
        .send(&Req::post(&css).header("Origin", &format!("http://{}", serve.addr)))
        .await;
    assert_eq!(post.status, 405, "an asset is read, never written");
}

#[tokio::test]
async fn every_page_has_the_same_headers_and_loads_nothing_inline() {
    let serve = Serve::start("ui-headers", with_password("")).await;
    let session = sign_in(&serve).await;
    for (path, _) in PAGES {
        let response = serve.send(&Req::get(path).cookie(&session)).await;
        assert_eq!(response.status, 200, "{path}");
        headers_of_a_page(&response, path);
        assert!(
            response
                .header("content-type")
                .unwrap()
                .starts_with("text/html; charset=utf-8"),
            "{path}"
        );
        assert_nothing_inline(&response.text(), path);
    }
    let login = serve.send(&Req::get("/login")).await;
    assert_eq!(login.status, 200);
    headers_of_a_page(&login, "/login");
    assert_nothing_inline(&login.text(), "/login");
}

#[tokio::test]
async fn the_pages_of_the_first_run_have_the_same_headers_and_loads_nothing_inline() {
    let serve = Serve::start("ui-first-run", Opts::default()).await;
    let setup = serve.send(&Req::get("/setup")).await;
    assert_eq!(setup.status, 200);
    headers_of_a_page(&setup, "/setup");
    assert_nothing_inline(&setup.text(), "/setup");
    assert!(
        !static_links(&setup.text()).is_empty(),
        "the setup page is styled by the same stylesheet"
    );
    let refused = serve
        .send(&Req::get("/setup").host("evil.example.com"))
        .await;
    assert_eq!(refused.status, 403);
    headers_of_a_page(&refused, "the Host refusal");
    assert_nothing_inline(&refused.text(), "the Host refusal");
}

#[tokio::test]
async fn each_page_has_the_navigation_and_marks_its_own_entry() {
    // The server has no news server, which System counts as one thing that needs attention.
    let serve = Serve::start("ui-nav", with_password("")).await;
    let session = sign_in(&serve).await;
    let expected = [
        ("/", "Home"),
        ("/queue", "Queue"),
        ("/search", "Search"),
        ("/series", "Series"),
        ("/movies", "Movies"),
        ("/history", "History"),
        ("/settings/servers", "Settings"),
        ("/system/status", "System"),
        ("/more", "More"),
    ];
    for (path, current) in PAGES {
        let page = serve.send(&Req::get(path).cookie(&session)).await.text();
        let entries = nav(&page);
        let seen: Vec<(&str, &str)> = entries
            .iter()
            .map(|(href, label, _)| (href.as_str(), label.split("<span").next().unwrap()))
            .collect();
        assert_eq!(seen, expected, "{path}");
        for counts in ["System", "More"] {
            assert!(
                entries
                    .iter()
                    .any(|(_, label, _)| *label
                        == format!("{counts}<span class=\"nav-badge\">1</span>")),
                "{path}: {counts} counts what needs attention"
            );
        }
        let marked: Vec<&str> = entries
            .iter()
            .filter(|(_, _, marked)| *marked)
            .map(|(_, label, _)| label.split("<span").next().unwrap())
            .collect();
        assert_eq!(marked, [current], "{path}");
        assert!(
            page.contains(&format!("{current} - fusenet</title>")),
            "{path}: {page}"
        );
    }
}

#[tokio::test]
async fn a_page_that_does_not_exist_is_a_404_in_the_frame_of_the_site() {
    let serve = Serve::start("ui-not-found", with_password("")).await;
    let session = sign_in(&serve).await;
    for path in [
        "/settings/nothing-here",
        "/settings/advanced",
        "/system/nothing",
    ] {
        let nowhere = serve.send(&Req::get(path).cookie(&session)).await;
        assert_eq!(nowhere.status, 404, "{path}");
        assert!(
            nowhere.text().contains("<nav"),
            "{path}: the 404 is a page of the site"
        );
    }
}

#[tokio::test]
async fn the_page_asks_htmx_for_no_eval_and_no_inline_styles() {
    let serve = Serve::start("ui-htmx-config", with_password("")).await;
    let session = sign_in(&serve).await;
    let page = serve
        .send(&Req::get("/queue").cookie(&session))
        .await
        .text();
    let meta = page
        .split("<meta name=\"htmx-config\"")
        .nth(1)
        .expect("the htmx-config meta");
    let content = meta
        .split("content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .replace("&#34;", "\"");
    let config: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(config["includeIndicatorStyles"], false);
    assert_eq!(config["allowEval"], false);
}

#[tokio::test]
async fn the_assets_and_links_keep_to_the_url_base() {
    let serve = Serve::start("ui-base", with_password("url_base = \"/fusenet\"\n")).await;
    let attempt = Req::post("/fusenet/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", PASSWORD)]);
    let session = serve.send(&attempt).await.session_cookie().unwrap();
    let page = serve
        .send(&Req::get("/fusenet/queue").cookie(&session))
        .await
        .text();
    for link in static_links(&page) {
        assert!(link.starts_with("/fusenet/static/"), "{link}");
        let served = serve.send(&Req::get(&link)).await;
        assert_eq!(served.status, 200, "{link}");
    }
    let entries = nav(&page);
    assert!(
        entries
            .iter()
            .all(|(href, _, _)| href.starts_with("/fusenet/")),
        "{entries:?}"
    );
}

#[tokio::test]
async fn the_history_page_keeps_every_address_it_writes_under_the_url_base() {
    let serve = Serve::start(
        "ui-history-base",
        with_password("url_base = \"/fusenet\"\n"),
    )
    .await;
    let attempt = Req::post("/fusenet/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", PASSWORD)]);
    let session = serve.send(&attempt).await.session_cookie().unwrap();
    let page = serve
        .send(&Req::get("/fusenet/history?search=x&page=1").cookie(&session))
        .await
        .text();
    for address in [
        "action=\"/fusenet/history\"",
        "hx-get=\"/fusenet/history\"",
        "hx-get=\"/fusenet/history?search=x\"",
        "sse-connect=\"/fusenet/native/v1/events?page=history&amp;seen=",
    ] {
        assert!(page.contains(address), "{address} in {page}");
    }
    for attribute in [
        "action=\"",
        "hx-get=\"",
        "sse-connect=\"",
        "href=\"",
        "src=\"",
    ] {
        for (at, _) in page.match_indices(attribute) {
            let value = &page[at + attribute.len()..];
            let value = &value[..value.find('"').unwrap()];
            assert!(
                !value.starts_with('/') || value.starts_with("/fusenet/"),
                "{attribute}{value}"
            );
        }
    }
}
