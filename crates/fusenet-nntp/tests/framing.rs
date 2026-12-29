//! The framing of responses and bodies, over an in-memory pipe whose far end is scripted byte
//! by byte. No server is involved, so every awkward split and every malformed response can be
//! produced exactly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::convert::Infallible;
use std::time::Duration;

use fusenet_nntp::{
    ArticleId, BodyError, BodySink, Connection, Credentials, DiscardBody, ErrorKind, Fed,
    NntpError, Timeouts,
};
use fusenet_yenc::{EncodeOptions, PartInfo, encode_article};
use proptest::prelude::*;
use support::YencSink;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

fn timeouts() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(5),
        tls: Duration::from_secs(5),
        read_idle: Duration::from_secs(5),
    }
}

fn article_id(id: &str) -> ArticleId {
    ArticleId::parse(id).unwrap()
}

/// Reads the client's next command line from the scripted end.
async fn command(peer: &mut DuplexStream) -> String {
    let mut line = Vec::new();
    loop {
        let byte = peer.read_u8().await.unwrap();
        line.push(byte);
        if byte == b'\n' {
            return String::from_utf8(line).unwrap();
        }
    }
}

/// A client whose server has said `greeting`, over a pipe that holds `capacity` bytes.
async fn connect(greeting: &[u8], capacity: usize) -> (Connection<DuplexStream>, DuplexStream) {
    let (client, mut peer) = duplex(capacity);
    let greeting = greeting.to_vec();
    let writer = tokio::spawn(async move {
        peer.write_all(&greeting).await.unwrap();
        peer
    });
    let connection = Connection::handshake(client, None, &timeouts())
        .await
        .unwrap();
    (connection, writer.await.unwrap())
}

async fn handshake_with(
    greeting: &[u8],
    credentials: Option<Credentials>,
    replies: &[&[u8]],
) -> Result<(), NntpError> {
    let (client, mut peer) = duplex(4096);
    let greeting = greeting.to_vec();
    let replies: Vec<Vec<u8>> = replies.iter().map(|r| r.to_vec()).collect();
    let server = tokio::spawn(async move {
        peer.write_all(&greeting).await.unwrap();
        for reply in replies {
            let _ = command(&mut peer).await;
            peer.write_all(&reply).await.unwrap();
        }
        peer
    });
    let result = Connection::handshake(client, credentials.as_ref(), &timeouts())
        .await
        .map(|_| ());
    let _ = server.await;
    result
}

/// Records exactly what the connection hands over.
struct Collect {
    bytes: Vec<u8>,
    ends: DiscardBody,
}

impl Collect {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            ends: DiscardBody::new(),
        }
    }
}

impl BodySink for Collect {
    type Error = Infallible;

    async fn feed(&mut self, bytes: &[u8]) -> Result<Fed, Infallible> {
        let fed = self.ends.scan(bytes);
        self.bytes.extend_from_slice(&bytes[..fed.consumed]);
        Ok(fed)
    }
}

#[tokio::test]
async fn bytes_after_the_terminator_in_the_same_read_belong_to_the_next_response() {
    let (mut connection, mut peer) = connect(b"200 ready\r\n", 4096).await;
    let server = tokio::spawn(async move {
        assert_eq!(command(&mut peer).await, "BODY <a@b>\r\n");
        peer.write_all(b"222 0 <a@b> body\r\n..stuffed\r\nplain\r\n.\r\n223 0 <c@d>\r\n")
            .await
            .unwrap();
        assert_eq!(command(&mut peer).await, "STAT <c@d>\r\n");
        // Nothing is written: the answer to STAT is already in the client's buffer.
        assert_eq!(command(&mut peer).await, "DATE\r\n");
        peer.write_all(b"111 20260101000000\r\n").await.unwrap();
        peer
    });
    let mut sink = Collect::new();
    connection
        .body(&article_id("a@b"), None, &mut sink)
        .await
        .unwrap();
    assert_eq!(sink.bytes, b"..stuffed\r\nplain\r\n.\r\n");
    assert!(connection.stat(&article_id("c@d"), None).await.unwrap());
    connection.date().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn a_response_line_that_straddles_the_end_of_the_body_is_completed_later() {
    let (mut connection, mut peer) = connect(b"200 ready\r\n", 4096).await;
    let server = tokio::spawn(async move {
        command(&mut peer).await;
        peer.write_all(b"222 0 <a@b>\r\nx\r\n.\r\n223 0 <c")
            .await
            .unwrap();
        command(&mut peer).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        peer.write_all(b"@d>\r\n").await.unwrap();
        peer
    });
    connection
        .body(&article_id("a@b"), None, &mut DiscardBody::new())
        .await
        .unwrap();
    assert!(connection.stat(&article_id("c@d"), None).await.unwrap());
    server.await.unwrap();
}

#[tokio::test]
async fn an_empty_body_is_just_the_terminator() {
    let (mut connection, mut peer) = connect(b"200 ready\r\n", 4096).await;
    tokio::spawn(async move {
        command(&mut peer).await;
        peer.write_all(b"222 0 <a@b>\r\n.\r\n").await.unwrap();
        peer
    });
    let mut sink = Collect::new();
    connection
        .body(&article_id("a@b"), None, &mut sink)
        .await
        .unwrap();
    assert_eq!(sink.bytes, b".\r\n");
}

/// Plays `script` to the client through `peer` while swallowing whatever the client sends, so
/// neither direction can block the other.
fn play(peer: DuplexStream, script: Vec<u8>) {
    let (mut from_client, mut to_client) = tokio::io::split(peer);
    tokio::spawn(async move {
        let mut sink = [0u8; 256];
        while matches!(from_client.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    tokio::spawn(async move {
        to_client.write_all(&script).await.unwrap();
        to_client
    });
}

#[tokio::test]
async fn the_connection_reads_a_response_one_byte_at_a_time() {
    let (client, peer) = duplex(1);
    play(
        peer,
        b"200 hello\r\n222 0 <a@b>\r\nbody\r\n.\r\n111 20260101000000\r\n".to_vec(),
    );
    let mut connection = Connection::handshake(client, None, &timeouts())
        .await
        .unwrap();
    connection
        .body(&article_id("a@b"), None, &mut DiscardBody::new())
        .await
        .unwrap();
    connection.date().await.unwrap();
}

#[tokio::test]
async fn greetings_201_is_accepted_and_others_are_classified() {
    assert!(
        handshake_with(b"201 no posting\r\n", None, &[])
            .await
            .is_ok()
    );
    assert!(handshake_with(b"200\r\n", None, &[]).await.is_ok());
    for (greeting, kind) in [
        (&b"400 try later\r\n"[..], ErrorKind::Transient),
        (b"502 go away\r\n", ErrorKind::Fatal),
        (
            b"502 Too many connections from your IP\r\n",
            ErrorKind::ConnectionLimit,
        ),
        (
            b"400 max connections reached\r\n",
            ErrorKind::ConnectionLimit,
        ),
        (b"500 what\r\n", ErrorKind::Fatal),
        (b"222 0 <x>\r\n", ErrorKind::Fatal),
        (b"HTTP/1.1 400 Bad Request\r\n", ErrorKind::Fatal),
        (
            b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03\n",
            ErrorKind::Fatal,
        ),
        (b"\r\n", ErrorKind::Fatal),
    ] {
        let error = handshake_with(greeting, None, &[]).await.unwrap_err();
        assert_eq!(error.kind, kind, "{greeting:?}: {error}");
    }
}

#[tokio::test]
async fn authentication_flows() {
    let alice = || Some(Credentials::new("alice", "pw"));
    assert!(
        handshake_with(b"200 hi\r\n", alice(), &[b"381 more\r\n", b"281 ok\r\n"])
            .await
            .is_ok()
    );
    assert!(
        handshake_with(b"200 hi\r\n", alice(), &[b"281 no password needed\r\n"])
            .await
            .is_ok()
    );
    for (replies, kind, code) in [
        (
            &[&b"381 more\r\n"[..], b"481 no\r\n"][..],
            ErrorKind::AuthFailed,
            481,
        ),
        (
            &[b"381 more\r\n", b"482 sequence\r\n"],
            ErrorKind::AuthFailed,
            482,
        ),
        (&[b"481 no such user\r\n"], ErrorKind::AuthFailed, 481),
        (&[b"502 already authenticated\r\n"], ErrorKind::Fatal, 502),
        (
            &[b"381 more\r\n", b"481 Too many connections\r\n"],
            ErrorKind::ConnectionLimit,
            481,
        ),
        (&[b"500 what\r\n"], ErrorKind::Fatal, 500),
        (&[b"381 more\r\n", b"200 weird\r\n"], ErrorKind::Fatal, 200),
    ] {
        let error = handshake_with(b"200 hi\r\n", alice(), replies)
            .await
            .unwrap_err();
        assert_eq!((error.kind, error.code), (kind, Some(code)), "{replies:?}");
    }
}

#[tokio::test]
async fn the_client_sends_the_documented_authinfo_commands() {
    let (client, mut peer) = duplex(4096);
    let server = tokio::spawn(async move {
        peer.write_all(b"200 hi\r\n").await.unwrap();
        assert_eq!(command(&mut peer).await, "AUTHINFO USER alice\r\n");
        peer.write_all(b"381 pw\r\n").await.unwrap();
        assert_eq!(command(&mut peer).await, "AUTHINFO PASS p w\r\n");
        peer.write_all(b"281 ok\r\n").await.unwrap();
        assert_eq!(command(&mut peer).await, "QUIT\r\n");
        peer.write_all(b"205 bye\r\n").await.unwrap();
        peer
    });
    let credentials = Credentials::new("alice", "p w");
    let connection = Connection::handshake(client, Some(&credentials), &timeouts())
        .await
        .unwrap();
    connection.quit().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn a_status_line_over_2048_bytes_is_refused_however_it_arrives() {
    for long in [
        vec![b'x'; 5000],
        [b"222 ".as_slice(), &[b'x'; 2100], b"\r\n"].concat(),
    ] {
        let (mut connection, mut peer) = connect(b"200 ready\r\n", 8192).await;
        let long = long.clone();
        tokio::spawn(async move {
            command(&mut peer).await;
            peer.write_all(&long).await.unwrap();
            peer
        });
        let error = connection
            .body(&article_id("a@b"), None, &mut DiscardBody::new())
            .await
            .unwrap_err();
        let BodyError::Nntp(error) = error;
        assert_eq!(error.kind, ErrorKind::Fatal);
    }
}

#[tokio::test]
async fn a_status_line_of_exactly_2048_bytes_with_its_line_break_still_parses() {
    let (mut connection, mut peer) = connect(b"200 ready\r\n", 8192).await;
    tokio::spawn(async move {
        command(&mut peer).await;
        let mut line = b"430 ".to_vec();
        line.resize(2046, b'x');
        line.extend_from_slice(b"\r\n");
        peer.write_all(&line).await.unwrap();
        peer
    });
    let error = connection
        .body(&article_id("a@b"), None, &mut DiscardBody::new())
        .await
        .unwrap_err();
    let BodyError::Nntp(error) = error;
    assert_eq!(error.kind, ErrorKind::ArticleMissing);
    assert_eq!(error.text.chars().count(), 200);
}

/// What a server says is shown to people and written to logs: an escape sequence in it would
/// act on their terminal.
#[tokio::test]
async fn control_characters_in_a_servers_text_never_reach_the_error() {
    let greeting = b"502 go\x1b]52;c;ZXZpbA==\x07 away\x08\x7f \xc2\x9b31m!\r\n";
    let (client, mut peer) = duplex(8192);
    peer.write_all(greeting).await.unwrap();
    let error = Connection::handshake(client, None, &timeouts())
        .await
        .unwrap_err();
    assert_eq!(error.code, Some(502));
    let shown = error.to_string();
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    assert!(
        shown.contains("go\u{fffd}]52;c;ZXZpbA==\u{fffd} away"),
        "{shown:?}"
    );
}

#[tokio::test]
async fn closing_in_the_middle_of_things_is_transient() {
    for script in [
        &b""[..],
        b"2",
        b"222 0 <a@b>",
        b"222 0 <a@b>\r\n",
        b"222 0 <a@b>\r\nhalf a body\r\n.\r",
    ] {
        let (mut connection, mut peer) = connect(b"200 ready\r\n", 4096).await;
        let sent = script.to_vec();
        tokio::spawn(async move {
            command(&mut peer).await;
            peer.write_all(&sent).await.unwrap();
        });
        let error = connection
            .body(&article_id("a@b"), None, &mut DiscardBody::new())
            .await
            .unwrap_err();
        let BodyError::Nntp(error) = error;
        assert_eq!(error.kind, ErrorKind::Transient, "{script:?}: {error}");
    }
}

#[tokio::test]
async fn a_greeting_that_never_completes_is_transient_not_a_hang() {
    let (client, mut peer) = duplex(64);
    peer.write_all(b"200 rea").await.unwrap();
    let slow = Timeouts {
        read_idle: Duration::from_millis(200),
        ..timeouts()
    };
    let error = Connection::handshake(client, None, &slow)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Transient);
    drop(peer);
}

#[tokio::test]
async fn a_peer_that_never_reads_cannot_hang_a_send() {
    let (client, mut peer) = duplex(16);
    peer.write_all(b"200 ready\r\n").await.unwrap();
    let slow = Timeouts {
        read_idle: Duration::from_millis(200),
        ..timeouts()
    };
    let mut connection = Connection::handshake(client, None, &slow).await.unwrap();
    let long = format!("{}@x", "a".repeat(200));
    let error = connection.stat(&article_id(&long), None).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Transient, "{error}");
    drop(peer);
}

struct Stuck;

impl BodySink for Stuck {
    type Error = Infallible;

    async fn feed(&mut self, _bytes: &[u8]) -> Result<Fed, Infallible> {
        Ok(Fed {
            consumed: 0,
            done: false,
        })
    }
}

struct Greedy;

impl BodySink for Greedy {
    type Error = Infallible;

    async fn feed(&mut self, bytes: &[u8]) -> Result<Fed, Infallible> {
        Ok(Fed {
            consumed: bytes.len() + 1,
            done: false,
        })
    }
}

#[tokio::test]
async fn a_sink_that_breaks_its_contract_fails_the_request_instead_of_looping_or_panicking() {
    async fn run<K: BodySink>(mut sink: K) -> NntpError
    where
        K::Error: 'static,
    {
        let (mut connection, mut peer) = connect(b"200 ready\r\n", 4096).await;
        tokio::spawn(async move {
            command(&mut peer).await;
            peer.write_all(b"222 0 <a@b>\r\nbody\r\n.\r\n")
                .await
                .unwrap();
            peer
        });
        match connection.body(&article_id("a@b"), None, &mut sink).await {
            Err(BodyError::Nntp(error)) => error,
            other => panic!("expected an NNTP error, got {:?}", other.is_ok()),
        }
    }
    assert_eq!(run(Stuck).await.kind, ErrorKind::Fatal);
    assert_eq!(run(Greedy).await.kind, ErrorKind::Fatal);
}

#[tokio::test]
async fn a_large_body_streams_through_a_small_pipe_without_being_held() {
    let (mut connection, mut peer) = connect(b"200 ready\r\n", 1000).await;
    let line = [b'x'; 126];
    let lines = 40_000usize;
    let server = tokio::spawn(async move {
        command(&mut peer).await;
        peer.write_all(b"222 0 <a@b>\r\n").await.unwrap();
        for _ in 0..lines {
            peer.write_all(&line).await.unwrap();
            peer.write_all(b"\r\n").await.unwrap();
        }
        peer.write_all(b".\r\n").await.unwrap();
        peer
    });
    connection
        .body(&article_id("a@b"), None, &mut DiscardBody::new())
        .await
        .unwrap();
    server.await.unwrap();
}

fn article(data: &[u8]) -> Vec<u8> {
    encode_article(
        data,
        &EncodeOptions {
            name: b"p.bin",
            file_size: data.len() as u64,
            part: Some(PartInfo {
                number: 1,
                total: 1,
                begin: 1,
            }),
            ..EncodeOptions::default()
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However the pipe cuts the stream, the decoder sees the same article, and what follows it
    /// is still there for the next command.
    #[test]
    fn any_read_size_decodes_the_article_and_keeps_what_follows(
        data in proptest::collection::vec(any::<u8>(), 1..4000),
        capacity in 1usize..80,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let (client, peer) = duplex(capacity);
            let mut script = b"200 ready\r\n222 0 <a@b>\r\n".to_vec();
            script.extend_from_slice(&article(&data));
            script.extend_from_slice(b"223 0 <c@d>\r\n");
            play(peer, script);
            let mut connection = Connection::handshake(client, None, &timeouts()).await.unwrap();
            let mut sink = YencSink::new(data.len().max(1));
            connection.body(&article_id("a@b"), None, &mut sink).await.unwrap();
            let (_, decoded) = sink.finish().unwrap();
            assert_eq!(decoded, data);
            assert!(connection.stat(&article_id("c@d"), None).await.unwrap());
        });
    }
}

#[tokio::test]
async fn a_standalone_body_cannot_take_the_answer_owed_to_the_pipeline() {
    let (mut link, mut peer) = connect(b"200 ready\r\n", 4096).await;
    link.send_body(&article_id("first@a")).await.unwrap();
    assert_eq!(command(&mut peer).await, "BODY <first@a>\r\n");
    peer.write_all(b"222 0 <first@a>\r\nfirst\r\n.\r\n")
        .await
        .unwrap();
    let mut wrong = Collect::new();
    assert!(
        link.body(&article_id("second@a"), None, &mut wrong)
            .await
            .is_err()
    );
    assert!(wrong.bytes.is_empty());
    let mut owed = Collect::new();
    link.read_body(&mut owed).await.unwrap();
    assert_eq!(owed.bytes, b"first\r\n.\r\n");
    link.send_body(&article_id("third@a")).await.unwrap();
    assert_eq!(command(&mut peer).await, "BODY <third@a>\r\n");
}

#[tokio::test]
async fn the_wrong_article_never_reaches_a_sink_even_in_a_pipeline() {
    let (mut link, mut peer) = connect(b"200 ready\r\n", 4096).await;
    for id in ["first@a", "second@a", "third@a"] {
        link.send_body(&article_id(id)).await.unwrap();
        assert_eq!(command(&mut peer).await, format!("BODY <{id}>\r\n"));
    }
    peer.write_all(b"222 0 <first@a> body\r\nfirst\r\n.\r\n222 1 <third@a>\r\nwrong\r\n.\r\n")
        .await
        .unwrap();
    let mut sink = Collect::new();
    link.read_body(&mut sink).await.unwrap();
    assert_eq!(sink.bytes, b"first\r\n.\r\n");
    let mut second = Collect::new();
    let Err(BodyError::Nntp(error)) = link.read_body(&mut second).await else {
        panic!("the second request accepted the third article");
    };
    assert_eq!(error.kind, ErrorKind::Fatal);
    assert!(!error.to_string().contains("third@a"));
    assert!(second.bytes.is_empty());
    assert!(link.read_body(&mut second).await.is_err());
}

#[tokio::test]
async fn a_stat_reply_naming_another_article_is_not_evidence_of_availability() {
    for reply in ["223 0 <other@b>\r\n", "223 <other@b>\r\n"] {
        let (mut link, mut peer) = connect(b"200 ready\r\n", 4096).await;
        peer.write_all(reply.as_bytes()).await.unwrap();
        let result = link.stat(&article_id("asked@a"), None).await;
        assert_eq!(result.unwrap_err().kind, ErrorKind::Fatal);
        assert!(link.send_body(&article_id("next@a")).await.is_err());
    }
}
