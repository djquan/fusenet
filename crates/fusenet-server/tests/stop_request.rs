//! What a request can ask of the process it runs in: one stop, whoever asks first decides how it
//! ends, and the loop that waits for it hears it however late it began to wait.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use fusenet_server::stop::{StopRequest, Stopped};

const SOON: Duration = Duration::from_secs(5);

#[tokio::test]
async fn nobody_asked_means_the_wait_does_not_end() {
    let request = StopRequest::new();
    let waited = tokio::time::timeout(Duration::from_millis(150), request.asked()).await;
    assert!(waited.is_err(), "the wait ended with nobody asking");
}

#[tokio::test]
async fn the_first_ask_decides_and_a_later_one_is_told_it_was_late() {
    let request = StopRequest::new();
    assert!(
        request.ask(Stopped::Restart),
        "the first ask starts the stop"
    );
    assert!(
        !request.ask(Stopped::Shutdown),
        "a second ask starts no second stop"
    );
    assert!(
        !request.ask(Stopped::Restart),
        "not even the same one again"
    );
    let decided = tokio::time::timeout(SOON, request.asked()).await.unwrap();
    assert_eq!(decided, Stopped::Restart, "the first one's way stands");
}

#[tokio::test]
async fn a_wait_that_began_before_the_ask_and_one_that_begins_after_it_both_hear_it() {
    let request = StopRequest::new();
    let early = tokio::spawn({
        let request = request.clone();
        async move { request.asked().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(request.ask(Stopped::Shutdown));
    assert_eq!(
        tokio::time::timeout(SOON, early).await.unwrap().unwrap(),
        Stopped::Shutdown
    );
    let late = tokio::time::timeout(SOON, request.asked()).await.unwrap();
    assert_eq!(late, Stopped::Shutdown);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hundred_asks_at_once_start_one_stop_and_every_wait_hears_the_same_way() {
    let request = Arc::new(StopRequest::new());
    let waits: Vec<_> = (0..8)
        .map(|_| {
            let request = Arc::clone(&request);
            tokio::spawn(async move { request.asked().await })
        })
        .collect();
    let asks: Vec<_> = (0..200)
        .map(|n| {
            let request = Arc::clone(&request);
            let way = if n % 2 == 0 {
                Stopped::Restart
            } else {
                Stopped::Shutdown
            };
            tokio::spawn(async move { (way, request.ask(way)) })
        })
        .collect();
    let mut first = Vec::new();
    for ask in asks {
        let (way, started) = ask.await.unwrap();
        if started {
            first.push(way);
        }
    }
    assert_eq!(first.len(), 1, "exactly one ask started the stop");
    for wait in waits {
        let heard = tokio::time::timeout(SOON, wait).await.unwrap().unwrap();
        assert_eq!(heard, first[0]);
    }
}

#[tokio::test]
async fn the_clones_of_a_request_are_one_request() {
    let request = StopRequest::new();
    let handler = request.clone();
    assert!(handler.ask(Stopped::Restart));
    assert!(!request.ask(Stopped::Shutdown));
    assert_eq!(
        tokio::time::timeout(SOON, request.asked()).await.unwrap(),
        Stopped::Restart
    );
}
