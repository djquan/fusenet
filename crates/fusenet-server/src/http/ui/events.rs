//! `GET /native/v1/events`: the Queue page's live stream, as server-sent events (HP18).
//!
//! A stream starts with the whole queue, or only with the numbers for a page that shows it: one whose
//! first stream this is, and whose digest `rev` is the queue's. A browser that comes back asks with
//! the address of its first stream, however much the page has changed since, but says that it had
//! one (`Last-Event-ID`), and `app.js` leaves the digest out of the address of a stream that it opens
//! anew. After that a stream sends each frame the hub makes, and only what changed in it. Eight kinds
//! of event:
//!
//! | `event:` | `data:` | The page does |
//! | --- | --- | --- |
//! | `queue` | markup with `hx-swap-oob`: the whole list, or the rows to replace and append | `app.js` takes the rows that differ from the list, htmx swaps the others in |
//! | `gone` | JSON: the ids of the jobs that left | `app.js` removes their rows |
//! | `place` | JSON: `[[id, after], ...]`, rows that changed place, each after the row `after` (`null`: first) | `app.js` moves each row, in order |
//! | `controls` | the pause button and the notices, to replace `#queue-controls` | htmx swaps it in, unless they are the same |
//! | `numbers` | JSON: the speed, the time and sizes left, the free space, and the rows whose numbers moved | `app.js` writes each with `textContent` |
//! | `notice` | JSON: `{"kind": "error", "text": ...}`, a link that could not be fetched | `app.js` shows the notice |
//! | `history` | text: the number of times history has changed | the History page fetches its list again |
//! | `home` | text: the number of the frame | Home asks for what changed in it |
//!
//! All but the last two are the Queue page's. A stream of the History page (`?page=history&seen=N`, the
//! counter its list was read at) is sent `history` events and nothing else: one at once when `N`
//! is not the counter now (or there is none), and one each time the counter moves. A stream of Home
//! (`?page=home`) is sent `numbers`, and `home` at once and when the jobs, the pause or history
//! changed: it shows a few jobs of the queue, and the server says which.
//!
//! The markup is rendered here, for the base this client's requests carry, from the frame's
//! state. The numbers are encoded once for every client. A client that is not at the frame the
//! delta is from gets the whole state instead, which is also what a client that connects gets.
//!
//! A stream ends when its credential does: the session is deleted or expired, a key or the
//! password changes, or the settings no longer let in the address or the proxy's user that let it
//! in. It checks every few seconds, so Log out everywhere takes the streams with it,
//! and a stream with nothing to say sends a comment now and then, which keeps a proxy from closing
//! it.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use futures_util::stream::unfold;
use tokio::sync::watch;
use tokio::time::{Instant, Interval, interval_at};

use super::hub::Frame;
use super::queue::model::Structure;
use super::queue::view;
use crate::app::AppState;
use crate::domain::NzoId;
use crate::http::auth::proxy;
use crate::http::body::Params;
use crate::http::ctx::{Ctx, Entry, early_entry, lookup_session};

/// How often a stream sends a comment when it has nothing else to say.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How often a stream looks at whether its credential is still good: the keys and the password
/// as the settings have them, and whether any session was deleted since, which is two numbers.
const RECHECK: Duration = Duration::from_secs(5);
/// How often a stream reads its session itself whatever was deleted, which is what lets a page
/// that stays open keep its session fresh, and ends the stream of a session that ran out.
const READ_SESSION: Duration = Duration::from_secs(300);

/// An interval of `period` whose ticks fall on the same instants for every stream, the multiples
/// of `period` since the first stream. A timer that starts when its stream does wakes the runtime
/// on its own, so 50 streams woke it 50 times in a period; on a shared beat they wake it once, and
/// that is most of what 50 idle streams cost.
fn on_the_beat(period: Duration) -> Interval {
    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    let origin = *ORIGIN;
    let now = Instant::now();
    let into = now.duration_since(origin).as_nanos() % period.as_nanos();
    let until = period - Duration::from_nanos(u64::try_from(into).unwrap_or(0));
    interval_at(now + until, period)
}

/// One event, as the bytes to send. Each line of `data`, ended by CRLF, LF or a lone CR as the
/// stream's own lines are, is a `data:` line of its own, so no text in it ends the event.
fn event(name: &str, data: &str) -> Bytes {
    // Sized once: the markup of a queue can be a megabyte, and growing to it by doubling leaves
    // each smaller copy behind.
    let breaks = data.bytes().filter(|byte| matches!(byte, b'\n' | b'\r'));
    let lines = breaks.count() + 1;
    let mut text = String::with_capacity(name.len() + data.len() + lines * "data: \n".len() + 9);
    text.push_str("event: ");
    text.push_str(name);
    text.push('\n');
    let split = data
        .split('\n')
        .flat_map(|line| line.strip_suffix('\r').unwrap_or(line).split('\r'));
    for line in split {
        text.push_str("data: ");
        text.push_str(line);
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

/// What a client that is at frame `last` is sent for `frame`. Each event has the frame's number for
/// its id: the page knows by it which answers are older, and a browser whose stream was cut says it
/// when it comes back.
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
        out.push_back(numbers_event(&frame.all_numbers()));
    }
    for text in &frame.failed_links {
        let notice = serde_json::json!({"kind": "error", "text": text});
        out.push_back(event("notice", &notice.to_string()));
    }
    numbered(frame, out)
}

fn numbered(frame: &Frame, events: impl IntoIterator<Item = Bytes>) -> VecDeque<Bytes> {
    let id = Bytes::from(format!("id: {}\n", frame.seq));
    events
        .into_iter()
        .flat_map(|event| [id.clone(), event])
        .collect()
}

/// The page a stream feeds, and what that page already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    /// The Queue page. `rev` is the digest of the queue its markup was made from, for a page that is
    /// still that.
    Queue {
        rev: Option<u64>,
    },
    /// The History page. `seen` is the counter its list was read at.
    History {
        seen: Option<u64>,
    },
    Home,
}

impl Feed {
    /// The feed a request's query asks for: `page=history` with `seen`, `page=home`, or the Queue's with
    /// `rev`, which says nothing when the browser had a stream before (`again`).
    pub fn of(params: &Params, again: bool) -> Self {
        match params.get("page") {
            Some("history") => Self::History {
                seen: params.get("seen").and_then(|seen| seen.parse().ok()),
            },
            Some("home") => Self::Home,
            _ => Self::Queue {
                rev: params
                    .get("rev")
                    .filter(|_| !again)
                    .and_then(|rev| u64::from_str_radix(rev, 16).ok()),
            },
        }
    }
}

/// `history`: the counter, as text.
fn history_event(counter: u64) -> Bytes {
    event("history", &counter.to_string())
}

/// `home`: the number of the frame that has the change, as text.
fn home_event(frame: &Frame) -> Bytes {
    event("home", &frame.seq.to_string())
}

/// What a stream of Home that is at frame `last`, and whose page was told of history at `history`,
/// is sent for `frame`.
fn home_messages(frame: &Frame, last: u64, history: u64) -> VecDeque<Bytes> {
    let changed = frame.prev != last
        || frame.delta.structure != Structure::Same
        || frame.delta.controls
        || frame.state.history != history;
    let numbers = frame.numbers.as_ref().map(numbers_event);
    changed
        .then(|| home_event(frame))
        .into_iter()
        .chain(numbers)
        .collect()
}

/// What a stream was let in by, and so when it must end.
pub struct Gate {
    session: Option<[u8; 32]>,
    /// For a stream let in by its address or by a proxy's header: that way in, and the request's
    /// peer and headers to judge it by again.
    early: Option<(Entry, SocketAddr, HeaderMap)>,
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
            early: matches!(entry, Entry::Bypass | Entry::External(_)).then(|| {
                (
                    entry.clone(),
                    ctx.request.peer,
                    ctx.request.head.headers.clone(),
                )
            }),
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
        let snap = app.snapshot();
        if snap.credentials_digest().as_slice() != self.digest.as_slice() {
            return false;
        }
        if let Some((entry, peer, headers)) = &self.early {
            let client = proxy::Client::of(*peer, headers, &snap.settings.web.trusted_proxies);
            return early_entry(&snap, &client, headers).as_ref() == Some(entry);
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

/// Whose stream it is.
enum Reader {
    Queue,
    /// `told` is the counter the page has been told of.
    History {
        told: u64,
    },
    /// `history` is the counter of the last frame.
    Home {
        history: u64,
    },
}

struct Client {
    app: AppState,
    frames: watch::Receiver<Arc<Frame>>,
    stop: watch::Receiver<bool>,
    /// The frame this client has.
    last: u64,
    reader: Reader,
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
                    let now = frame.state.history;
                    match &mut client.reader {
                        Reader::Queue => {
                            client.pending = messages(&frame, client.last, &client.base);
                        }
                        Reader::History { told } => {
                            if *told != now {
                                client.pending.push_back(history_event(now));
                                *told = now;
                            }
                        }
                        Reader::Home { history } => {
                            client.pending = home_messages(&frame, client.last, *history);
                            *history = now;
                        }
                    }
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
            // Also in a stream that began after the server was told to stop.
            _ = async { client.stop.wait_for(|stopping| *stopping).await.is_ok() } => return None,
        }
    }
}

/// The stream, for a request that has been let in.
///
/// A Queue client whose page shows the queue is sent the numbers, and any other the whole state, of
/// which its page takes what differs. A History client
/// says the counter `seen` its list was read at, and is told when that is not the counter now, and
/// again each time it moves. A client of Home is told to ask what differs from what it shows.
pub async fn stream(app: AppState, base: String, gate: Gate, feed: Feed) -> Response<Body> {
    let hub = app.hub();
    let mut frames = hub.subscribe();
    let stop = hub.stopped();
    hub.refresh().await;
    let first = Arc::clone(&frames.borrow_and_update());
    let mut pending = VecDeque::from([Bytes::from_static(b": connected\n\n")]);
    let reader = match feed {
        Feed::Queue { rev } => {
            if rev == Some(first.state.digest()) {
                pending.extend(numbered(&first, [numbers_event(&first.all_numbers())]));
            } else {
                pending.extend(messages(&first, u64::MAX, &base));
            }
            Reader::Queue
        }
        Feed::History { seen } => {
            if seen != Some(first.state.history) {
                pending.push_back(history_event(first.state.history));
            }
            Reader::History {
                told: first.state.history,
            }
        }
        Feed::Home => {
            pending.push_back(home_event(&first));
            Reader::Home {
                history: first.state.history,
            }
        }
    };
    let client = Client {
        app: app.clone(),
        frames,
        stop,
        last: first.seq,
        reader,
        base,
        gate,
        pending,
        keepalive: on_the_beat(KEEPALIVE),
        recheck: on_the_beat(RECHECK),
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

    /// An event stream ends a line at CRLF, at LF and at a lone CR (WHATWG HTML, "Parsing an event
    /// stream"). A job's name is hostile text and may hold any of them, and none may end the
    /// event early or start a field of its own.
    #[test]
    fn every_line_break_of_the_data_is_a_data_line_of_its_own() {
        let sent = event("queue", "<li>x\revent: gone\r</li>\r\r<li>y\r\n</li>");
        assert!(
            !sent.contains(&b'\r'),
            "{:?}",
            String::from_utf8_lossy(&sent)
        );
        assert_eq!(
            &sent[..],
            b"event: queue\ndata: <li>x\ndata: event: gone\ndata: </li>\ndata: \ndata: <li>y\ndata: </li>\n\n"
        );
    }

    #[tokio::test]
    async fn the_timers_of_streams_that_start_apart_tick_together() {
        let period = Duration::from_millis(400);
        let mut first = on_the_beat(period);
        tokio::time::sleep(Duration::from_millis(150)).await;
        let mut second = on_the_beat(period);
        // When each tick was due, which a late wake does not move: the same beat, or one a
        // whole number of periods on when the second began after the first's tick was due.
        let (one, two) = (first.tick().await, second.tick().await);
        let apart = two.duration_since(one);
        assert_eq!(
            apart.as_nanos() % period.as_nanos(),
            0,
            "the second stream's timer is due {apart:?} after the first's, off the beat"
        );
    }

    fn params(query: &str) -> Params {
        Params::from_query(Some(query))
    }

    #[test]
    fn a_stream_feeds_the_queue_unless_its_page_says_it_is_the_history() {
        let of = |query: &str| Feed::of(&params(query), false);
        assert_eq!(of(""), Feed::Queue { rev: None });
        assert_eq!(
            of("rev=ff"),
            Feed::Queue { rev: Some(255) },
            "the digest is in hexadecimal"
        );
        assert_eq!(
            Feed::of(&params("rev=ff"), true),
            Feed::Queue { rev: None },
            "it is of what the page was, not of what it became"
        );
        assert_eq!(
            of("page=history&seen=12"),
            Feed::History { seen: Some(12) },
            "the counter is in decimal"
        );
        assert_eq!(of("page=history"), Feed::History { seen: None });
        assert_eq!(of("page=history&seen=-1"), Feed::History { seen: None });
        assert_eq!(of("page=home"), Feed::Home);
        assert_eq!(
            of("page=queue&rev=1"),
            Feed::Queue { rev: Some(1) },
            "any other page is the queue's stream"
        );
        assert_eq!(&history_event(7)[..], b"event: history\ndata: 7\n\n");
    }

    #[test]
    fn rows_that_changed_place_are_one_event_of_ids_and_none_when_none_did() {
        use crate::http::ui::queue::model::Placement;
        let id = |n| crate::domain::shapes::nzo(n);
        assert!(place_event(&Structure::Same).is_none());
        let none = Structure::Edit {
            delete: vec![id(1)],
            replace: vec![],
            append: vec![],
            place: vec![],
        };
        assert!(place_event(&none).is_none());
        let some = Structure::Edit {
            delete: vec![],
            replace: vec![],
            append: vec![],
            place: vec![
                Placement {
                    id: id(2),
                    after: None,
                },
                Placement {
                    id: id(3),
                    after: Some(id(2)),
                },
            ],
        };
        let sent = place_event(&some).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&sent),
            format!(
                "event: place\ndata: [[\"{}\",null],[\"{}\",\"{}\"]]\n\n",
                id(2),
                id(3),
                id(2)
            )
        );
    }

    #[test]
    fn data_with_a_blank_line_cannot_end_the_event_early() {
        let sent = event("queue", "a\n\nb");
        let text = String::from_utf8_lossy(&sent).into_owned();
        assert_eq!(text.matches("\n\n").count(), 1, "{text:?}");
        assert!(text.ends_with("data: b\n\n"));
    }
}
