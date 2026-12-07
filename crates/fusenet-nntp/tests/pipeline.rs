//! Pipelined bodies (RFC 3977 section 3.5) against a real test server, over TCP and TLS: the
//! answers come back in order and decode to the source bytes, the server really holds several
//! requests at once, a failure in the middle of a pipeline does what the serial path does, and
//! waiting for an answer can be abandoned without losing any of it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet_nntp::{BodyError, ErrorKind};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig};
use fusenet_yenc::DecodeError;
use support::{BOTH, Rig, Transport, YencSink, files_source, id, nntp_error};

const DEPTHS: [usize; 4] = [1, 2, 4, 8];

fn source() -> ArticleSource {
    files_source(300)
}

/// Every article of the source, in order.
fn every_id(source: &ArticleSource) -> Vec<fusenet_nntp::ArticleId> {
    (0..source.file_count())
        .flat_map(|file| (1..=source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| id(source, file, part))
        .collect()
}

/// Waits for the server's counts to satisfy `condition`, and fails the test if they do not within
/// a minute.
async fn until(rig: &Rig, what: &str, condition: impl Fn(&fusenet_testserver::Stats) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !condition(&rig.server.stats()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn start(transport: Transport, faults: Faults) -> Rig {
    Rig::start(
        transport,
        ServerConfig {
            faults,
            ..ServerConfig::new(source())
        },
    )
    .await
}

type Answer = Result<Vec<u8>, BodyError<DecodeError>>;

async fn read_one(connection: &mut fusenet_nntp::Connection<fusenet_nntp::NntpStream>) -> Answer {
    let mut sink = YencSink::new(4096);
    connection.read_body(&mut sink).await?;
    Ok(sink.finish().unwrap().1)
}

/// Fetches `ids` keeping up to `depth` requests outstanding, as the engine does: send until
/// `depth` are out, read the oldest, send the next. A send that fails stops the sending, and the
/// answers owed are still read. Stops at the first answer that leaves the connection unusable.
async fn pipelined(rig: &Rig, ids: &[fusenet_nntp::ArticleId], depth: usize) -> Vec<Answer> {
    let mut connection = rig.connect().await.unwrap();
    let mut answers = Vec::new();
    let mut sent = 0;
    let mut writable = true;
    while answers.len() < sent || (writable && sent < ids.len()) {
        while writable && sent < ids.len() && sent - answers.len() < depth {
            match connection.send_body(&ids[sent]).await {
                Ok(()) => sent += 1,
                Err(_) => writable = false,
            }
        }
        if answers.len() == sent {
            break;
        }
        let answer = read_one(&mut connection).await;
        let fatal = matches!(&answer, Err(BodyError::Sink(_)))
            || matches!(&answer, Err(BodyError::Nntp(e)) if e.kind != ErrorKind::ArticleMissing);
        answers.push(answer);
        if fatal {
            break;
        }
    }
    answers
}

#[tokio::test]
async fn pipelined_answers_arrive_in_order_and_decode_to_the_source_at_every_depth() {
    for transport in BOTH {
        for depth in DEPTHS {
            let source = source();
            let rig = start(transport, Faults::default()).await;
            let ids = every_id(&source);
            let answers = pipelined(&rig, &ids, depth).await;
            let mut joined = vec![Vec::new(); source.file_count()];
            let mut at = 0;
            for (file, bytes) in joined.iter_mut().enumerate() {
                for _ in 1..=source.part_count(file).unwrap() {
                    bytes.extend(answers[at].as_ref().unwrap());
                    at += 1;
                }
                let want = source.read(file, 0..source.file_size(file).unwrap());
                assert_eq!(Some(bytes.clone()), want, "{transport:?} depth {depth}");
            }
            let stats = rig.server.stats();
            assert_eq!(stats.total_bodies(), ids.len() as u64);
            assert!(
                stats.peak_unanswered <= depth as u64,
                "{transport:?} depth {depth}: the server held {} requests",
                stats.peak_unanswered
            );
            rig.server.shutdown().await;
        }
    }
}

/// The server holds the first answer back until it has read every request, so all of them are
/// out at once however slowly the client sends them.
#[tokio::test]
async fn the_server_holds_as_many_requests_as_the_depth_while_the_first_is_unanswered() {
    for depth in DEPTHS {
        let source = source();
        let ids: Vec<_> = every_id(&source).into_iter().take(depth).collect();
        let held = Faults {
            hold: [source.message_id(0, 1)].into(),
            ..Faults::default()
        };
        let rig = start(Transport::Tcp, held).await;
        let mut connection = rig.connect().await.unwrap();
        for id in &ids {
            connection.send_body(id).await.unwrap();
        }
        until(
            &rig,
            &format!("depth {depth}: every request read"),
            |stats| stats.bodies_read == depth as u64,
        )
        .await;
        rig.server.set_faults(Faults::default());
        for _ in &ids {
            connection.wait_for_answer().await.unwrap();
            read_one(&mut connection).await.unwrap();
        }
        assert_eq!(
            rig.server.stats().peak_unanswered,
            depth as u64,
            "depth {depth}"
        );
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_missing_article_in_the_middle_leaves_the_rest_of_the_pipeline_intact() {
    for transport in BOTH {
        let source = source();
        let ids = every_id(&source);
        let rig = start(
            transport,
            Faults {
                missing: [ids[2].to_string()].into(),
                ..Faults::default()
            },
        )
        .await;
        let answers = pipelined(&rig, &ids, 4).await;
        assert_eq!(answers.len(), ids.len(), "{transport:?}");
        for (at, answer) in answers.iter().enumerate() {
            if at == 2 {
                let Err(BodyError::Nntp(error)) = answer else {
                    panic!("{transport:?}: expected a 430");
                };
                assert_eq!(error.kind, ErrorKind::ArticleMissing);
            } else {
                assert!(answer.is_ok(), "{transport:?} answer {at}");
            }
        }
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_412_in_the_middle_is_a_whole_answer_and_a_group_can_follow() {
    let source = source();
    let ids = every_id(&source);
    let rig = start(
        Transport::Tcp,
        Faults {
            respond_with: [(
                ids[1].to_string(),
                (412, "No newsgroup selected".to_owned()),
            )]
            .into(),
            ..Faults::default()
        },
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    for id in &ids[..3] {
        connection.send_body(id).await.unwrap();
    }
    assert!(read_one(&mut connection).await.is_ok());
    let error = nntp_error(read_one(&mut connection).await.unwrap_err());
    assert_eq!((error.kind, error.code), (ErrorKind::Fatal, Some(412)));
    assert!(read_one(&mut connection).await.is_ok());
    connection.group("alt.binaries.fusenet.test").await.unwrap();
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_disconnect_after_some_answers_fails_the_one_being_read_and_the_connection() {
    for transport in BOTH {
        for depth in [2, 4, 8] {
            let source = source();
            let ids = every_id(&source);
            let rig = start(
                transport,
                Faults {
                    disconnect_mid_body: [ids[3].to_string()].into(),
                    ..Faults::default()
                },
            )
            .await;
            let answers = pipelined(&rig, &ids, depth).await;
            assert_eq!(answers.len(), 4, "{transport:?} depth {depth}");
            assert!(answers[..3].iter().all(Result::is_ok));
            let BodyError::Nntp(error) = answers[3].as_ref().unwrap_err() else {
                panic!("expected an NNTP error");
            };
            assert_eq!(error.kind, ErrorKind::Transient, "{error}");
            assert_eq!(
                rig.server.stats().total_bodies(),
                4,
                "the server stopped at the one it cut off"
            );
            rig.server.shutdown().await;
        }
    }
}

#[tokio::test]
async fn a_damaged_article_in_the_middle_is_the_sinks_error_and_poisons_the_connection() {
    let source = source();
    let ids = every_id(&source);
    let rig = start(
        Transport::Tcp,
        Faults {
            corrupt: [ids[1].to_string()].into(),
            ..Faults::default()
        },
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    for id in &ids[..3] {
        connection.send_body(id).await.unwrap();
    }
    assert!(read_one(&mut connection).await.is_ok());
    assert!(matches!(
        read_one(&mut connection).await,
        Err(BodyError::Sink(DecodeError::CrcMismatch { .. }))
    ));
    let error = nntp_error(read_one(&mut connection).await.unwrap_err());
    assert!(error.text.contains("unusable"), "{error}");
    rig.server.shutdown().await;
}

#[tokio::test]
async fn answers_sent_before_a_hang_up_can_be_read_after_a_send_fails() {
    let source = source();
    let ids = every_id(&source);
    let rig = start(
        Transport::Tcp,
        Faults {
            transient_400_every: Some(3),
            ..Faults::default()
        },
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    for id in &ids[..3] {
        connection.send_body(id).await.unwrap();
    }
    assert!(read_one(&mut connection).await.is_ok());
    assert!(read_one(&mut connection).await.is_ok());
    let error = nntp_error(read_one(&mut connection).await.unwrap_err());
    assert_eq!((error.kind, error.code), (ErrorKind::Transient, Some(400)));
    let mut refused = None;
    for id in &ids[3..] {
        if let Err(error) = connection.send_body(id).await {
            refused = Some(error);
            break;
        }
    }
    assert!(
        refused.is_some(),
        "a closed connection takes no more requests"
    );
    rig.server.shutdown().await;
}

#[tokio::test]
async fn reading_with_nothing_asked_and_other_commands_with_answers_owed_are_refused() {
    let source = source();
    let rig = start(Transport::Tcp, Faults::default()).await;
    let mut connection = rig.connect().await.unwrap();
    let error = nntp_error(read_one(&mut connection).await.unwrap_err());
    assert_eq!(error.kind, ErrorKind::Fatal);
    connection.send_body(&id(&source, 0, 1)).await.unwrap();
    let error = connection.date().await.unwrap_err();
    assert!(error.text.contains("must be read"), "{error}");
    assert!(read_one(&mut connection).await.is_ok());
    connection.date().await.unwrap();
    assert_eq!(rig.server.stats().total_bodies(), 1);
    rig.server.shutdown().await;
}

#[tokio::test]
async fn waiting_for_an_answer_can_be_abandoned_and_reads_none_of_it() {
    for transport in BOTH {
        let source = source();
        let ids = every_id(&source);
        // The first answer is held until the test has abandoned its wait.
        let rig = start(
            transport,
            Faults {
                hold: [source.message_id(0, 1)].into(),
                ..Faults::default()
            },
        )
        .await;
        let mut connection = rig.connect().await.unwrap();
        let error = connection.wait_for_answer().await.unwrap_err();
        assert_eq!(
            error.kind,
            ErrorKind::Fatal,
            "{transport:?}: nothing was asked"
        );
        connection.send_body(&ids[0]).await.unwrap();
        let abandoned =
            tokio::time::timeout(Duration::from_millis(20), connection.wait_for_answer()).await;
        assert!(
            abandoned.is_err(),
            "{transport:?}: the answer is not due yet"
        );
        connection.send_body(&ids[1]).await.unwrap();
        rig.server.set_faults(Faults::default());
        connection.wait_for_answer().await.unwrap();
        connection.wait_for_answer().await.unwrap();
        let first = read_one(&mut connection).await.unwrap();
        let second = read_one(&mut connection).await.unwrap();
        let both = [first, second].concat();
        assert_eq!(
            Some(both.clone()),
            source.read(0, 0..both.len() as u64),
            "{transport:?}"
        );
        rig.server.shutdown().await;
    }
}
