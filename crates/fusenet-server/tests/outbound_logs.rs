//! No line the outbound client logs, and no error it returns, holds a key.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::rerun_as_child;
use crate::outbound_support;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use fusenet_server::outbound::{BodyCap, Error, Outbound, Purpose, Timeouts};
use fusenet_server::redact::Redactor;
use outbound_support::{Answer, MIB, Origin, ok, origin_saying};
use tracing_subscriber::fmt::MakeWriter;

// ---------------------------------------------------------------------------------------------
// What a log line holds

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

const PATH_KEY: &str = "PATHKEY0123456789";
const QUERY_KEY: &str = "QUERYKEY9876543210";
const NAMED_KEY: &str = "NAMEDKEYONLY";
const USERINFO: &str = "USERINFOSECRET";

fn keyed(origin_url: &str) -> String {
    format!("{origin_url}/fetch/{PATH_KEY}/a.nzb?apikey={NAMED_KEY}&r={QUERY_KEY}&t=get")
}

fn leaks(text: &str) -> Vec<&'static str> {
    [PATH_KEY, QUERY_KEY, NAMED_KEY, USERINFO]
        .into_iter()
        .filter(|secret| text.contains(secret))
        .collect()
}

/// Every line the process logs, at debug and up. One subscriber for the whole process, because a
/// subscriber set for one thread is missed by a call site another thread reached first, and so a
/// process of its own: the other tests of this binary would log into it.
fn captured() -> &'static Captured {
    static LOG: OnceLock<Captured> = OnceLock::new();
    LOG.get_or_init(|| {
        let captured = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other subscriber is set");
        captured
    })
}

const CHILD_ENV: &str = "FUSENET_OUTBOUND_LOGS_CHILD";

#[test]
fn no_line_a_failed_call_logs_holds_a_key() {
    let run = rerun_as_child("outbound_logs::child_logs_failed_calls")
        .env(CHILD_ENV, "1")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{out}\n{err}");
    assert!(out.contains("1 passed"), "the child ran no test: {out}");
}

#[tokio::test]
async fn child_logs_failed_calls() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let captured = captured();

    let redactor = Redactor::new();
    redactor.replace([PATH_KEY, QUERY_KEY]);
    let build = |purpose| Outbound::new(purpose, redactor.clone()).unwrap();

    let origin = Origin::start(|seen| match seen.path() {
        p if p.starts_with("/fetch/") => Answer::ok(vec![b'x'; 2 * MIB]),
        "/redirect-to-metadata" => Answer::redirect(
            302,
            &format!("http://169.254.169.254/x?apikey={NAMED_KEY}&k={PATH_KEY}"),
        ),
        "/loop" => Answer::redirect(302, &format!("/loop?apikey={NAMED_KEY}&r={QUERY_KEY}")),
        "/bad-gzip" => Answer::ok("junk").with("Content-Encoding", "gzip"),
        "/hang" => Answer::Hang,
        _ => Answer::ok("fine"),
    });
    let closed = {
        let gone = origin_saying("x");
        gone.url("")
    };
    let base = origin.url("");
    let with_keys =
        |path: &str| format!("{base}{path}?apikey={NAMED_KEY}&r={QUERY_KEY}&u={PATH_KEY}");
    let with_userinfo = |url: &str| url.replace("http://", &format!("http://user:{USERINFO}@"));

    let timeouts = Timeouts {
        connect: Duration::from_secs(5),
        idle: Duration::from_millis(300),
        total: Duration::from_secs(30),
    };
    let patient = Outbound::with_timeouts(
        Purpose::Indexer {
            allow_private: true,
        },
        redactor.clone(),
        timeouts,
    )
    .unwrap();

    let mut errors: Vec<(&str, Error)> = Vec::new();
    let allowed = build(Purpose::Indexer {
        allow_private: true,
    });
    let denied = build(Purpose::Indexer {
        allow_private: false,
    });
    errors.push((
        "closed port",
        allowed.get(keyed(&closed), BodyCap::Nzb).await.unwrap_err(),
    ));
    errors.push((
        "private, no opt-in",
        denied.get(keyed(&base), BodyCap::Nzb).await.unwrap_err(),
    ));
    errors.push((
        "nzb key, private",
        build(Purpose::AddUrlNzbKey {
            allowed_hosts: vec![],
        })
        .get(keyed(&base), BodyCap::Nzb)
        .await
        .unwrap_err(),
    ));
    errors.push((
        "too large",
        allowed.get(keyed(&base), BodyCap::Caps).await.unwrap_err(),
    ));
    errors.push((
        "redirect to metadata",
        allowed
            .get(with_keys("/redirect-to-metadata"), BodyCap::Nzb)
            .await
            .unwrap_err(),
    ));
    errors.push((
        "redirect loop",
        allowed
            .get(with_keys("/loop"), BodyCap::Nzb)
            .await
            .unwrap_err(),
    ));
    errors.push((
        "bad gzip",
        allowed
            .get(with_keys("/bad-gzip"), BodyCap::Nzb)
            .await
            .unwrap_err(),
    ));
    errors.push((
        "timeout",
        patient
            .get(with_keys("/hang"), BodyCap::Nzb)
            .await
            .unwrap_err(),
    ));
    errors.push((
        "userinfo, closed port",
        allowed
            .get(with_userinfo(&keyed(&closed)), BodyCap::Nzb)
            .await
            .unwrap_err(),
    ));
    errors.push((
        "bad scheme",
        allowed
            .get(
                format!("ftp://{USERINFO}@host/{PATH_KEY}?apikey={NAMED_KEY}"),
                BodyCap::Nzb,
            )
            .await
            .unwrap_err(),
    ));
    errors.push((
        "bad url",
        allowed
            .get(
                format!("http://exa mple.com/{PATH_KEY}?apikey={NAMED_KEY}"),
                BodyCap::Nzb,
            )
            .await
            .unwrap_err(),
    ));
    // And a call that works, at debug.
    ok(allowed.get(with_keys("/fine"), BodyCap::Nzb).await);
    ok(allowed
        .get(with_userinfo(&with_keys("/fine")), BodyCap::Nzb)
        .await);

    for (what, error) in &errors {
        assert!(
            leaks(&error.to_string()).is_empty(),
            "{what}: Display {error}"
        );
        assert!(
            leaks(&format!("{error:?}")).is_empty(),
            "{what}: Debug {error:?}"
        );
    }
    let log = captured.text();
    assert!(
        leaks(&log).is_empty(),
        "the log holds {:?}:\n{log}",
        leaks(&log)
    );
    // It logs the calls, with what the keys were blanked.
    assert!(
        log.contains("/fetch/***/a.nzb?apikey=***&r=***&t=get"),
        "{log}"
    );
    assert!(log.contains("WARN"), "{log}");
    assert!(log.contains("DEBUG"), "{log}");
    assert!(
        log.lines().filter(|line| line.contains("WARN")).count() >= errors.len(),
        "one warning for each failure:\n{log}"
    );
}
