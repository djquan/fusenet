//! The answers the server's own pages and JSON give: their headers and their shapes.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

/// The content security policy of every page (plan.md, "Security model"): scripts and everything
/// else, styles included, only from this origin, so no inline script or style runs; no framing by
/// other sites; no `<base>`, no plug-ins, and forms that post only to this site.
const CSP: &str = "default-src 'self'; script-src 'self'; frame-ancestors 'self'; base-uri 'none'; \
                   form-action 'self'; object-src 'none'";

fn build(status: StatusCode, content_type: &'static str, body: impl Into<Body>) -> Response<Body> {
    let mut response = Response::new(body.into());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

/// A page: HTML that is never cached or framed by another site.
pub fn html(status: StatusCode, page: String) -> Response<Body> {
    let mut response = build(status, "text/html; charset=utf-8", page);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

/// JSON from a value.
pub fn json(status: StatusCode, value: &serde_json::Value) -> Response<Body> {
    let mut response = build(status, "application/json", value.to_string());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Plain text, for a refusal with nothing more to say.
pub fn text(status: StatusCode, body: &'static str) -> Response<Body> {
    build(status, "text/plain; charset=utf-8", body)
}

/// A sentence for the page's script to show, which may hold a value: plain text, never cached and
/// never taken for markup.
pub fn message(status: StatusCode, text: impl Into<String>) -> Response<Body> {
    let mut response = build(status, "text/plain; charset=utf-8", text.into());
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// An answer with no body.
pub fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

/// 303 to `location`, which a browser follows with a GET after a POST.
pub fn redirect(location: &str) -> Response<Body> {
    let mut response = empty(StatusCode::SEE_OTHER);
    if let Ok(location) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// 308 to `location`, for an address that is always another: the method stays, and a browser
/// may remember it.
pub fn permanent(location: &str) -> Response<Body> {
    let mut response = empty(StatusCode::PERMANENT_REDIRECT);
    if let Ok(location) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `response` with a `Set-Cookie`.
pub fn with_cookie(mut response: Response<Body>, cookie: &str) -> Response<Body> {
    if let Ok(cookie) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}
