#![no_main]

use std::sync::OnceLock;
use std::time::Duration;

use fusenet_nntp::{ArticleId, Connection, Credentials, DiscardBody, Timeouts};
use libfuzzer_sys::fuzz_target;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::runtime::{Builder, Runtime};

#[path = "../../crates/fusenet-nntp/tests/support/yenc_sink.rs"]
mod yenc_sink;

use yenc_sink::YencSink;

const CONTROL_BYTES: usize = 3;

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio runtime")
    })
}

/// Plays `server` to a client and returns what each of the client's requests came to. The
/// client sees the bytes through a pipe that holds `capacity` bytes, so that is also the
/// largest read it can make.
async fn play(server: &[u8], capacity: usize, login: bool, group: Option<&str>) -> Vec<String> {
    let (client, peer) = duplex(capacity);
    let (mut from_client, mut to_client) = tokio::io::split(peer);
    let timeouts = Timeouts {
        connect: Duration::from_secs(1),
        tls: Duration::from_secs(1),
        read_idle: Duration::from_secs(5),
    };
    let credentials = Credentials::new("user", "password");
    let article = ArticleId::parse("part1.of2@fuzz.test").expect("valid id");

    let serve = async move {
        let _ = to_client.write_all(server).await;
        let _ = to_client.shutdown().await;
    };
    let drain = async move {
        let mut scratch = [0u8; 512];
        while matches!(from_client.read(&mut scratch).await, Ok(n) if n > 0) {}
    };
    let session = async {
        let mut outcomes = Vec::new();
        let mut connection =
            match Connection::handshake(client, login.then_some(&credentials), &timeouts).await {
                Ok(connection) => connection,
                Err(error) => {
                    assert!(error.text.chars().count() <= 200);
                    outcomes.push(format!("handshake {error:?}"));
                    return outcomes;
                }
            };
        outcomes.push("handshake ok".into());
        let body = connection.body(&article, group, &mut DiscardBody::new()).await;
        outcomes.push(format!("discard {body:?}"));
        let mut sink = YencSink::new(64 * 1024);
        let body = connection.body(&article, group, &mut sink).await;
        let decoded = body.is_ok().then(|| sink.finish());
        outcomes.push(format!("yenc {body:?} {decoded:?}"));
        outcomes.push(format!("stat {:?}", connection.stat(&article, group).await));
        outcomes.push(format!("group {:?}", connection.group("alt.test").await));
        outcomes.push(format!("date {:?}", connection.date().await));
        outcomes.push(format!("quit {:?}", connection.quit().await));
        outcomes
    };
    let ((), (), outcomes) = tokio::join!(serve, drain, session);
    outcomes
}

// The first bytes pick the pipe's capacity, whether the client logs in and whether it offers a
// group; the rest is what the server sends. The client must never panic or hang, and what its
// requests come to must not depend on how the stream is cut into reads.
fuzz_target!(|data: &[u8]| {
    if data.len() < CONTROL_BYTES {
        return;
    }
    let (control, server) = data.split_at(CONTROL_BYTES);
    let capacity = 1 + usize::from(u16::from_le_bytes([control[0], control[1]]) % 4096);
    let login = control[2] & 1 == 1;
    let group = (control[2] & 2 == 2).then_some("alt.test");

    let runtime = runtime();
    let cut = runtime.block_on(play(server, capacity, login, group));
    let whole = runtime.block_on(play(server, 1 << 20, login, group));
    assert_eq!(cut, whole);
});
