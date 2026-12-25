//! Optional qBittorrent handoff. The configured server owns the data and seeding.
//! A search never contacts the client. Only the explicit Add button sends a magnet.
use crate::{
    http::{
        ctx::field,
        pages::render,
        reply,
        ui::{Chrome, Visit},
    },
    outbound::{BodyCap, Method, Outbound, Payload, Purpose, Url},
};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use serde::Deserialize;

#[derive(Template)]
#[template(path = "torrents.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    torznab: bool,
    query: &'a str,
    matches: Vec<(String, String)>,
    jobs: Vec<Job>,
    added: bool,
}

#[derive(Deserialize)]
struct Job {
    name: String,
    progress: f64,
    state: String,
    #[serde(default)]
    tags: String,
}

impl Job {
    fn percent(&self) -> u8 {
        (self.progress.clamp(0., 1.) * 100.).round() as u8
    }
}

fn hash(text: &str) -> bool {
    (text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        || (text.len() == 32
            && text
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || (b'2'..=b'7').contains(&b)))
}

fn magnet(text: &str) -> Option<String> {
    if text.len() > 8192 || !text.starts_with("magnet:?") || text.chars().any(char::is_control) {
        return None;
    }
    let parsed = Url::parse(text).ok()?;
    let mut result = Url::parse("magnet:?").ok()?;
    let mut ok = false;
    for (k, v) in parsed.query_pairs() {
        if v.chars().any(char::is_control) {
            return None;
        }
        match k.as_ref() {
            "xt" if v.strip_prefix("urn:btih:").is_some_and(hash)
                || v.strip_prefix("urn:btmh:1220")
                    .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) =>
            {
                ok = true;
            }
            "dn" => {}
            "tr" if Url::parse(&v)
                .is_ok_and(|u| matches!(u.scheme(), "https" | "http" | "udp")) => {}
            _ => continue,
        }
        result.query_pairs_mut().append_pair(&k, &v);
    }
    ok.then(|| result.into())
}

async fn search(v: &Visit, query: &str) -> Option<Vec<(String, String)>> {
    let config = v.snap.settings.torrents.as_ref()?;
    let mut url = Url::parse(config.torznab_url.as_ref()?.as_str()).ok()?;
    url.query_pairs_mut()
        .append_pair("t", "search")
        .append_pair("q", query)
        .append_pair("limit", "50");
    if config.api_key.is_some() {
        url.query_pairs_mut()
            .append_pair("apikey", v.snap.torznab_key.as_ref()?.expose());
    }
    let client = Outbound::new(Purpose::App, v.app.live().redactor().clone()).ok()?;
    let response = client.get(url.as_str(), BodyCap::Rss).await.ok()?;
    if !response.status.is_success() {
        return None;
    }
    let feed = fusenet_newznab::read_feed(&response.body).ok()?;
    Some(
        feed.items
            .into_iter()
            .filter_map(|row| {
                let attr = |key: &str| {
                    row.attrs
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(key))
                        .map(|(_, v)| v.as_str())
                };
                let link = magnet(&row.download_url)
                    .or_else(|| magnet(attr("magneturl")?))
                    .or_else(|| {
                        attr("infohash")
                            .filter(|s| hash(s))
                            .map(|s| format!("magnet:?xt=urn:btih:{s}"))
                    })?;
                let mut title = row.title;
                if let Some(key) = &v.snap.torznab_key {
                    if link.contains(key.expose()) {
                        return None;
                    }
                    title = title.replace(key.expose(), "********");
                }
                Some((title, link))
            })
            .take(50)
            .collect(),
    )
}

fn upload(link: &str) -> Option<Payload> {
    const BOUNDARY: &str = "RefuseNetBoundary237a61";
    if link.contains(BOUNDARY) {
        return None;
    }
    let mut body = String::new();
    for (name, value) in [("urls", link), ("tags", "refusenet")] {
        body.push_str(&format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    body.push_str(&format!("--{BOUNDARY}--\r\n"));
    Some(Payload {
        content_type: "multipart/form-data; boundary=RefuseNetBoundary237a61",
        bytes: body.into_bytes(),
    })
}

async fn client(v: &Visit, link: Option<String>) -> Option<Vec<Job>> {
    let config = v.snap.settings.torrents.as_ref()?;
    let mut session =
        crate::outbound::WebSession::new(&config.url, v.app.live().redactor().clone())?;
    let password = v.snap.torrent_password.as_ref()?.expose();
    let login = serde_urlencoded::to_string([
        ("username", config.username.as_str()),
        ("password", password),
    ])
    .ok()?;
    let payload = Payload {
        content_type: "application/x-www-form-urlencoded",
        bytes: login.into_bytes(),
    };
    session.login("auth/login", payload).await?;
    let result = async {
        if let Some(link) = link {
            let reply = session
                .call(
                    Method::POST,
                    "torrents/add",
                    Some(upload(&link)?),
                    BodyCap::Notify,
                )
                .await?;
            if reply.body != b"Ok." && !reply.body.is_empty() {
                return None;
            }
        }
        let reply = session
            .call(
                Method::GET,
                "torrents/info?tag=refusenet&limit=100",
                None,
                BodyCap::App,
            )
            .await?;
        let mut jobs: Vec<Job> = serde_json::from_slice(&reply.body).ok()?;
        jobs.retain(|j| j.tags.split(',').any(|t| t.trim() == "refusenet"));
        jobs.truncate(100);
        Some(jobs)
    }
    .await;
    let _ = session
        .call(Method::POST, "auth/logout", None, BodyCap::Notify)
        .await;
    result
}

pub(super) async fn run(v: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let Some(config) = &v.snap.settings.torrents else {
        return reply::text(StatusCode::NOT_FOUND, "Torrents disabled");
    };
    let action = field(fields, "action");
    let query = field(fields, "query").trim();
    let mut page = Page {
        chrome,
        torznab: config.torznab_url.is_some(),
        query,
        matches: vec![],
        jobs: vec![],
        added: action == "add",
    };
    match action {
        "search" if !query.is_empty() && query.len() <= 200 && page.torznab => {
            let Some(rows) = search(v, query).await else {
                return reply::text(StatusCode::BAD_GATEWAY, "Torznab unavailable");
            };
            page.matches = rows;
        }
        "" | "add" => {
            let link = if action == "add" {
                let Some(link) = magnet(field(fields, "magnet").trim()) else {
                    return reply::text(StatusCode::BAD_REQUEST, "Invalid magnet");
                };
                Some(link)
            } else {
                None
            };
            let Some(jobs) = client(v, link).await else {
                return reply::text(StatusCode::BAD_GATEWAY, "Check qBittorrent");
            };
            page.jobs = jobs;
        }
        _ => return reply::text(StatusCode::BAD_REQUEST, "Invalid torrent request"),
    }
    reply::html(StatusCode::OK, render(&page))
}
