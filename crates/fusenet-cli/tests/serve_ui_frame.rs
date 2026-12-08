//! The frame of the UI through the real binary: where the bare addresses go, what an address that
//! is no page answers, how a visitor who is not signed in is sent to the login and back, what
//! the login page says, and what the server writes down about a request that carried an old
//! cookie.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::serve::{Opts, Req, Resp, Serve, config_text};

const PASSWORD: &str = "a good password 42";

fn with_password(extra: &str) -> Opts {
    Opts {
        config: Some(config_text(extra)),
        password: Some(PASSWORD),
        ..Opts::default()
    }
}

fn origin(serve: &Serve) -> String {
    format!("http://{}", serve.addr)
}

async fn sign_in(serve: &Serve) -> String {
    let attempt = Req::post("/login")
        .header("Origin", &origin(serve))
        .form(&[("password", PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

fn goes_to(response: &Resp, status: u16, location: &str) -> bool {
    response.status == status && response.header("location") == Some(location)
}

/// What a browser sends when a person types an address.
fn page(path: &str) -> Req {
    Req::get(path).header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")
}

#[tokio::test]
async fn a_section_root_goes_to_its_first_page_and_a_trailing_slash_is_taken_off() {
    let serve = Serve::start("frame-roots", with_password("")).await;
    let session = sign_in(&serve).await;
    for (path, status, to) in [
        ("/settings", 303, "/settings/servers"),
        ("/system", 303, "/system/status"),
        ("/settings/", 308, "/settings"),
        ("/system/", 308, "/system"),
        ("/queue/", 308, "/queue"),
        ("/history/", 308, "/history"),
        ("/search/", 308, "/search"),
        ("/indexers/", 308, "/indexers"),
        ("/settings/servers/", 308, "/settings/servers"),
        ("/system/status/", 308, "/system/status"),
        (
            "/history/?failed=1&q=a%20b",
            308,
            "/history?failed=1&q=a%20b",
        ),
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert!(
            goes_to(&response, status, to),
            "{path}: {} {:?}",
            response.status,
            response.header("location")
        );
    }
    for path in ["/", "/queue", "/settings/servers", "/system/status"] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert_eq!(response.status, 200, "{path} is a page");
    }
}

#[tokio::test]
async fn the_redirects_keep_a_base_the_client_used() {
    let serve = Serve::start(
        "frame-roots-base",
        with_password("url_base = \"/fusenet\"\n"),
    )
    .await;
    let session = sign_in_at(&serve, "/fusenet").await;
    for (path, status, to) in [
        ("/fusenet/settings", 303, "/fusenet/settings/servers"),
        ("/fusenet/system", 303, "/fusenet/system/status"),
        ("/fusenet/queue/", 308, "/fusenet/queue"),
        ("/fusenet/settings/", 308, "/fusenet/settings"),
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert!(
            goes_to(&response, status, to),
            "{path}: {} {:?}",
            response.status,
            response.header("location")
        );
    }
    // A proxy that strips the base is answered without it.
    let response = serve.send(&page("/settings").cookie(&session)).await;
    assert!(goes_to(&response, 303, "/settings/servers"));
}

async fn sign_in_at(serve: &Serve, prefix: &str) -> String {
    let attempt = Req::post(&format!("{prefix}/login"))
        .header("Origin", &origin(serve))
        .form(&[("password", PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

#[tokio::test]
async fn an_address_that_is_no_page_is_a_styled_not_found_in_the_frame_for_a_signed_in_browser() {
    let serve = Serve::start("frame-404", with_password("")).await;
    let session = sign_in(&serve).await;
    for path in [
        "/nothing",
        "/queue/nonsense",
        "/history/x/y",
        "/settings/nothing",
        "/settings/servers/extra/",
        "/system/Status",
        "/a/b/c",
    ] {
        let response = serve.send(&page(path).cookie(&session)).await;
        assert_eq!(response.status, 404, "{path}");
        let html = response.text();
        assert!(
            html.contains("<title>Not found - fusenet</title>"),
            "{path}"
        );
        assert!(html.contains("<h1>Not found</h1>"), "{path}");
        assert!(
            html.contains("aria-label=\"Main\"") && html.contains("href=\"/queue\""),
            "{path}: the navigation is there"
        );
        assert_eq!(response.header("cache-control"), Some("no-store"), "{path}");
    }
}

#[tokio::test]
async fn a_client_that_does_not_ask_for_a_page_and_a_visitor_who_is_not_signed_in_get_the_plain_404()
 {
    let serve = Serve::start("frame-404-plain", with_password("")).await;
    let session = sign_in(&serve).await;
    // An app or a script, signed in or not: no markup.
    for request in [
        Req::get("/nothing").cookie(&session),
        Req::get("/nothing"),
        Req::get("/api/x"),
    ] {
        let response = serve.send(&request).await;
        assert_eq!(response.status, 404);
        assert_eq!(response.text(), "not found");
    }
    // A browser that is not signed in learns nothing about which addresses exist.
    let response = serve.send(&page("/nothing")).await;
    assert_eq!(response.status, 404);
    assert_eq!(response.text(), "not found");
    assert!(response.header("set-cookie").is_none());
}
