//! `GET /native/v1/events`: the Queue page's live stream, as server-sent events (HP18).
//!
//! A stream starts with the whole queue (or, for a page that has the list it would send, only the
//! numbers), then sends each frame the hub makes, and only what changed in it. Five kinds of event:
//!
//! | `event:` | `data:` | The page does |
//! | --- | --- | --- |
//! | `queue` | markup with `hx-swap-oob`: the whole list, or the rows to replace and append | htmx swaps it in |
//! | `gone` | JSON: the ids of the jobs that left | `app.js` removes their rows |
//! | `place` | JSON: `[[id, after], ...]`, rows that changed place, each after the row `after` (`null`: first) | `app.js` moves each row, in order |
//! | `controls` | the pause button and the notices, to replace `#queue-controls` | htmx swaps it in |
//! | `numbers` | JSON: the speed, the time and sizes left, the free space, and the rows whose numbers moved | `app.js` writes each with `textContent` |
//!
//! The markup is rendered here, for the base this client's requests carry, from the frame's
//! state. The numbers are encoded once for every client. A client that is not at the frame the
//! delta is from gets the whole state instead, which is also what a client that connects gets.
//!
//! A stream ends when its credential does: the session is deleted or expired, or a key or the
//! password changes. It checks every few seconds, so Log out everywhere takes the streams with it,
//! and a stream with nothing to say sends a comment now and then, which keeps a proxy from closing
//! it.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, Response, StatusCode, header};
use futures_util::stream::unfold;
use tokio::sync::watch;
use tokio::time::{Instant, Interval, interval_at};

use super::hub::Frame;
use super::queue::model::Structure;
use super::queue::view;
use crate::app::AppState;
use crate::domain::NzoId;
use crate::http::ctx::{Ctx, Entry, lookup_session};

/// How often a stream sends a comment when it has nothing else to say.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How often a stream looks at whether its credential is still good: the keys and the password
/// as the settings have them, and whether any session was deleted since, which is two numbers.
const RECHECK: Duration = Duration::from_secs(5);
/// How often a stream reads its session itself whatever was deleted, which is what lets a page
/// that stays open keep its session fresh, and ends the stream of a session that ran out.
const READ_SESSION: Duration = Duration::from_secs(300);

/// One event, as the bytes to send.
fn event(name: &str, data: &str) -> Bytes {
    let mut text = format!("event: {name}\n");
    for line in data.split('\n') {
        text.push_str("data: ");
        text.push_str(line.trim_end_matches('\r'));
        text.push('\n');
    }
    text.push('\n');
    Bytes::from(text)
}

fn numbers_event(data: &Bytes) -> Bytes {
    event("numbers", &String::from_utf8_lossy(data))
}

/// The ids of the jobs that left the list, as the data of an event. The script removes their rows
/// if they are still there; an htmx delete of a row that is already gone (the page's own Delete
/// takes it away at once) is an error in the console.
fn gone_event(structure: &Structure) -> Option<Bytes> {
    let Structure::Edit { delete, .. } = structure else {
        return None;
    };
    if delete.is_empty() {
        return None;
    }
    let ids: Vec<&str> = delete.iter().map(NzoId::as_str).collect();
    Some(event("gone", &serde_json::json!(ids).to_string()))
}

/// The rows that changed place, as the data of an event. The page moves each row it has, in this
/// order, to after the row named: no markup is sent, so a priority change in a queue of 300 costs
/// the page one row and one move.
fn place_event(structure: &Structure) -> Option<Bytes> {
    let Structure::Edit { place, .. } = structure else {
        return None;
    };
    if place.is_empty() {
        return None;
    }
    let steps: Vec<(&str, Option<&str>)> = place
        .iter()
        .map(|step| (step.id.as_str(), step.after.as_ref().map(NzoId::as_str)))
        .collect();
    Some(event("place", &serde_json::json!(steps).to_string()))
}

/// What a client that is at frame `last` is sent for `frame`.
fn messages(frame: &Frame, last: u64, base: &str) -> VecDeque<Bytes> {
    let mut out = VecDeque::new();
    if frame.prev == last {
        out.extend(gone_event(&frame.delta.structure));
        if let Some(markup) = view::edit(base, &frame.state, &frame.delta.structure) {
            out.push_back(event("queue", &markup));
        }
        out.extend(place_event(&frame.delta.structure));
        if frame.delta.controls {
            out.push_back(event(
                "controls",
                &view::controls(base, &frame.state.controls, true),
            ));
        }
        if let Some(numbers) = &frame.numbers {
            out.push_back(numbers_event(numbers));
        }
    } else {
        out.push_back(event("queue", &view::list(base, &frame.state)));
        out.push_back(event(
            "controls",
            &view::controls(base, &frame.state.controls, true),
        ));
        out.push_back(numbers_event(&frame.header_numbers()));
    }
    out
}

/// What a stream was let in by, and so when it must end.
pub struct Gate {
    session: Option<[u8; 32]>,
    /// Changes when a key or the password does.
    digest: Vec<u8>,
    /// How many sessions had been deleted when the session was last read.
    ends: u64,
    read: Instant,
}

impl Gate {
    pub fn of(ctx: &Ctx, entry: &Entry) -> Self {
        Self {
            session: match entry {
                Entry::Session(hash) => Some(*hash),
                _ => None,
            },
            digest: ctx.snap.credentials_digest().to_vec(),
            // Zero, so that the first look at the count reads the session once: one deleted
            // between the request's check and now is not missed.
            ends: 0,
            read: Instant::now(),
        }
    }

    /// Whether the credential is as good as it was. The session is read again when one was
    /// deleted, and now and then.
    async fn holds(&mut self, app: &AppState) -> bool {
        if app.snapshot().credentials_digest().as_slice() != self.digest.as_slice() {
            return false;
        }
        let Some(hash) = self.session else {
            return true;
        };
        let ends = app.store().session_ends();
        if ends == self.ends && self.read.elapsed() < READ_SESSION {
            return true;
        }
        (self.ends, self.read) = (ends, Instant::now());
        lookup_session(app, hash).await
    }
}

struct Client {
    app: AppState,
    frames: watch::Receiver<Arc<Frame>>,
    stop: watch::Receiver<bool>,
    /// The frame this client has.
    last: u64,
    base: String,
    gate: Gate,
    pending: VecDeque<Bytes>,
    keepalive: Interval,
    recheck: Interval,
}

async fn next(mut client: Client) -> Option<(Result<Bytes, Infallible>, Client)> {
    loop {
        if let Some(bytes) = client.pending.pop_front() {
            return Some((Ok(bytes), client));
        }
        tokio::select! {
            changed = client.frames.changed() => {
                if changed.is_err() {
                    return None;
                }
                let frame = Arc::clone(&client.frames.borrow_and_update());
                if frame.seq != client.last {
                    client.pending = messages(&frame, client.last, &client.base);
                    client.last = frame.seq;
                }
            }
            _ = client.keepalive.tick() => {
                client.pending.push_back(Bytes::from_static(b": keepalive\n\n"));
            }
            _ = client.recheck.tick() => {
                if !client.gate.holds(&client.app).await {
                    return None;
                }
            }
            _ = client.stop.changed() => return None,
        }
    }
}

/// The stream, for a request that has been let in.
///
/// `rev` is the digest of the queue the client's page was rendered from. When it is still the
/// queue's, the client has the list and the controls, and is sent only the numbers; otherwise it
/// is sent the whole state.
pub async fn stream(app: AppState, base: String, gate: Gate, rev: Option<u64>) -> Response<Body> {
    let hub = app.hub();
    let mut frames = hub.subscribe();
    let stop = hub.stopped();
    hub.refresh().await;
    let first = Arc::clone(&frames.borrow_and_update());
    let mut pending = VecDeque::from([Bytes::from_static(b": connected\n\n")]);
    if rev == Some(first.state.digest()) {
        pending.push_back(numbers_event(&first.all_numbers()));
    } else {
        pending.extend(messages(&first, u64::MAX, &base));
    }
    let start = Instant::now();
    let client = Client {
        app: app.clone(),
        frames,
        stop,
        last: first.seq,
        base,
        gate,
        pending,
        keepalive: interval_at(start + KEEPALIVE, KEEPALIVE),
        recheck: interval_at(start + RECHECK, RECHECK),
    };
    let mut response = Response::new(Body::from_stream(unfold(client, next)));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_has_a_name_and_a_data_line_for_each_line_of_its_data() {
        assert_eq!(
            &event("numbers", "{\"a\":1}")[..],
            b"event: numbers\ndata: {\"a\":1}\n\n"
        );
        assert_eq!(
            &event("queue", "one\ntwo\r\nthree")[..],
            b"event: queue\ndata: one\ndata: two\ndata: three\n\n"
        );
        assert_eq!(&event("queue", "")[..], b"event: queue\ndata: \n\n");
    }

    #[test]
    fn data_with_a_blank_line_cannot_end_the_event_early() {
        let sent = event("queue", "a\n\nb");
        let text = String::from_utf8_lossy(&sent).into_owned();
        assert_eq!(text.matches("\n\n").count(), 1, "{text:?}");
        assert!(text.ends_with("data: b\n\n"));
    }
}
