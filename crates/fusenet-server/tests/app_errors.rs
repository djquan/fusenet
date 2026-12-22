//! What a call to an app says when it fails: words a page shows, with no key in them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::outbound_support::{Answer, Origin};

use fusenet_config::AppKind;
use fusenet_server::apps::arr::Arr;
use fusenet_server::outbound::{Outbound, Purpose};
use fusenet_server::redact::Redactor;

const KEY: &str = "0123456789abcdef0123456789abcdef";

/// What is said of an app whose status is answered with what `answer` makes of the request.
async fn said(answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> String {
    let origin = Origin::start(move |seen| answer(&seen.target));
    let out = Outbound::new(Purpose::App, Redactor::new()).unwrap();
    let url = origin.url("").parse().unwrap();
    Arr::new(out, AppKind::Sonarr, &url, KEY)
        .status()
        .await
        .unwrap_err()
        .to_string()
}

/// A proxy that sends http to https repeats the whole request in its `Location`, the key too.
#[tokio::test]
async fn a_redirect_that_repeats_the_request_does_not_show_the_apps_key() {
    let text =
        said(|target| Answer::redirect(301, &format!("https://sonarr.example{target}"))).await;
    assert!(
        text.contains("https://sonarr.example/api/v3/system/status"),
        "the address to give is said: {text}"
    );
    assert!(!text.contains(KEY), "{text}");
}

/// An app names the URL of a call of its own that failed, which carries the key fusenet gave it.
#[tokio::test]
async fn a_refusal_that_names_a_url_does_not_show_the_key_in_it() {
    let text = said(|_| {
        Answer::status(
            400,
            format!(
                r#"[{{"propertyName":"BaseUrl","errorMessage":"HTTP request failed: [500] at [http://fusenet:7272/1/api?t=caps&apikey={KEY}]"}}]"#
            ),
        )
    })
    .await;
    assert!(text.contains("http://fusenet:7272/1/api?t=caps"), "{text}");
    assert!(!text.contains(KEY), "{text}");
}

/// Every word an app says of itself or of what it refuses is kept with the app's last run and shown
/// on three pages, so an answer of megabytes is cut to what a person reads.
#[tokio::test]
async fn what_an_app_says_is_cut_however_much_of_it_there_is() {
    let long = "x".repeat(1 << 20);
    let failures = vec![r#"{"propertyName":"Host","errorMessage":"No route to host"}"#; 20_000];
    for (what, status, body) in [
        ("its name", 200, format!(r#"{{"appName":"{long}"}}"#)),
        (
            "a property",
            400,
            format!(r#"[{{"propertyName":"{long}","errorMessage":"no"}}]"#),
        ),
        ("many failures", 400, format!("[{}]", failures.join(","))),
    ] {
        let text = said(move |_| Answer::status(status, body.clone())).await;
        assert!(text.len() <= 4_000, "{what}: {} bytes", text.len());
    }
}
