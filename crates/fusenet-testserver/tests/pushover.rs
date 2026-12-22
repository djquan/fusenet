//! The fake Pushover, spoken to over a real socket: what it takes, what it refuses and in which
//! words, and a message whose answer is lost.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod http;

use fusenet_testserver::{HttpFaults, PushoverConfig, PushoverServer};
use http::{Reply, post, post_lost};

const TOKEN: &str = "azGDORePK8gMaC0QOYAMyEEuzJnyUi";
const USER: &str = "uQiRzpo4DXghDmr9QzzfQu27cmVRsG";

fn known() -> String {
    format!("token={TOKEN}&user={USER}")
}

async fn send(server: &PushoverServer, form: &str) -> Reply {
    post(server.addr(), "/1/messages.json", form).await
}

#[tokio::test]
async fn a_message_is_taken_and_kept_with_its_fields() {
    let server = PushoverServer::start(PushoverConfig::new(TOKEN, USER))
        .await
        .unwrap();
    let sent = send(
        &server,
        &format!("{}&title=The+Office&message=S01E02%20is%20ready", known()),
    )
    .await;
    assert_eq!((sent.status, &sent.json()["status"]), (200, &1.into()));
    assert_eq!(sent.header("x-limit-app-remaining"), Some("9999"));
    let messages = server.messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].field("title"), Some("The Office"));
    assert_eq!(messages[0].field("message"), Some("S01E02 is ready"));
    assert_eq!(messages[0].field("sound"), None);
}

#[tokio::test]
async fn what_is_wrong_is_refused_and_named_and_nothing_is_kept() {
    let server = PushoverServer::start(PushoverConfig::new(TOKEN, USER))
        .await
        .unwrap();
    let long = "é".repeat(1025);
    for (form, field) in [
        (format!("token=x&user={USER}&message=m"), "token"),
        (format!("token={TOKEN}&user=x&message=m"), "user"),
        (known(), "message"),
        (format!("{}&message=", known()), "message"),
        (format!("{}&message={long}", known()), "message"),
        (
            format!("{}&message=m&title={}", known(), "t".repeat(251)),
            "title",
        ),
        (
            format!("{}&message=m&url={}", known(), "u".repeat(513)),
            "url",
        ),
    ] {
        let refused = send(&server, &form).await;
        let answer = refused.json();
        assert_eq!((refused.status, &answer["status"]), (400, &0.into()));
        assert_eq!(answer[field], "invalid", "{answer}");
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1);
    }
    let longest = format!("{}&message={}", known(), "é".repeat(1024));
    assert_eq!(send(&server, &longest).await.status, 200);
    assert_eq!(server.messages().len(), 1);
}

#[tokio::test]
async fn a_user_is_validated_with_their_devices() {
    let server = PushoverServer::start(PushoverConfig::new(TOKEN, USER))
        .await
        .unwrap();
    let ask = async |form: String| post(server.addr(), "/1/users/validate.json", &form).await;
    assert_eq!(ask(known()).await.json()["devices"][0], "phone");
    assert_eq!(ask(format!("{}&device=phone", known())).await.status, 200);
    let tablet = ask(format!("{}&device=tablet", known())).await;
    assert_eq!(
        (tablet.status, &tablet.json()["device"]),
        (400, &"invalid".into())
    );
    assert!(server.messages().is_empty());
}

#[tokio::test]
async fn a_message_past_the_months_limit_is_a_429() {
    let mut config = PushoverConfig::new(TOKEN, USER);
    config.remaining = 1;
    let server = PushoverServer::start(config).await.unwrap();
    let form = format!("{}&message=m", known());
    assert_eq!(send(&server, &form).await.status, 200);
    assert_eq!(send(&server, &form).await.status, 429);
    assert_eq!(server.messages().len(), 1);
}

#[tokio::test]
async fn a_message_whose_answer_is_lost_was_taken_and_one_that_met_an_error_was_not() {
    let server = PushoverServer::start(PushoverConfig::new(TOKEN, USER))
        .await
        .unwrap();
    let form = format!("{}&message=m", known());
    server.set_faults(HttpFaults {
        lose: 1,
        ..HttpFaults::default()
    });
    assert!(post_lost(server.addr(), "/1/messages.json", &form).await);
    assert_eq!(server.messages().len(), 1);
    assert_eq!(
        send(&server, &form).await.status,
        200,
        "one answer was to be lost"
    );
    server.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    assert_eq!(send(&server, &form).await.status, 500);
    assert_eq!(server.messages().len(), 2);
    server.shutdown().await;
}
