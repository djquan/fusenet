//! The server's NNTP behaviour, spoken by hand over a plain socket. These tests know nothing
//! about the client crate; they only hold the server to RFC 3977 and RFC 4643 and to its faults.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use fusenet_testserver::{ArticleSource, Faults, GROUP, ServerConfig, TestServer};
use fusenet_yenc::{Decoder, Status};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

const WAIT: Duration = Duration::from_secs(20);

struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn connect(server: &TestServer) -> Self {
        let stream = TcpStream::connect(server.addr()).await.unwrap();
        let (reader, writer) = stream.into_split();
        Self {
            reader: BufReader::new(reader),
            writer,
        }
    }

    async fn send(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
    }

    async fn status(&mut self) -> (u16, String) {
        let mut line = String::new();
        tokio::time::timeout(WAIT, self.reader.read_line(&mut line))
            .await
            .expect("no response")
            .unwrap();
        assert!(line.ends_with("\r\n"), "line {line:?}");
        let (code, text) = line
            .trim_end()
            .split_once(' ')
            .unwrap_or((line.trim_end(), ""));
        (code.parse().unwrap(), text.to_owned())
    }

    async fn code(&mut self, command: &str) -> u16 {
        self.send(command).await;
        self.status().await.0
    }

    /// The multi-line block after a status line, including its terminator.
    async fn block(&mut self) -> Vec<u8> {
        let mut block = Vec::new();
        loop {
            let read = tokio::time::timeout(WAIT, self.reader.read_until(b'\n', &mut block))
                .await
                .expect("block stalled")
                .unwrap();
            assert!(read > 0, "connection closed inside a block");
            if block.ends_with(b"\r\n.\r\n") || block == b".\r\n" {
                return block;
            }
        }
    }

    async fn reads_eof(&mut self) -> bool {
        let mut rest = Vec::new();
        tokio::time::timeout(WAIT, self.reader.read_to_end(&mut rest))
            .await
            .expect("connection stayed open")
            .map(|_| true)
            .unwrap_or(true)
    }
}

fn files() -> ArticleSource {
    ArticleSource::Files {
        files: vec![
            ("one.bin".into(), (0..=255u8).cycle().take(3000).collect()),
            (
                "two.txt".into(),
                b"second file\r\n.\r\n..dots\r\n".repeat(40),
            ),
        ],
        part_size: 1000,
    }
}

async fn start(config: ServerConfig) -> TestServer {
    TestServer::start(config).await.unwrap()
}

async fn open() -> TestServer {
    start(ServerConfig::new(files())).await
}

fn decode(body: &[u8], capacity: usize) -> Vec<u8> {
    let mut out = vec![0; capacity];
    let feed = Decoder::new().feed(body, &mut out).unwrap();
    let Status::Done(part) = feed.status else {
        panic!("body not complete");
    };
    assert_eq!(feed.consumed, body.len());
    out.truncate(part.len);
    out
}

#[tokio::test]
async fn greets_serves_and_quits() {
    let server = open().await;
    let source = files();
    let mut client = Client::connect(&server).await;
    assert_eq!(client.status().await.0, 200);

    client.send("CAPABILITIES").await;
    assert_eq!(client.status().await.0, 101);
    let capabilities = String::from_utf8(client.block().await).unwrap();
    assert!(capabilities.contains("VERSION 2") && capabilities.contains("READER"));
    assert!(!capabilities.contains("AUTHINFO"));

    let date = {
        client.send("DATE").await;
        client.status().await
    };
    assert_eq!(date.0, 111);
    assert_eq!(date.1.len(), 14);
    assert!(date.1.bytes().all(|b| b.is_ascii_digit()));

    for part in 1..=3 {
        let id = source.message_id(0, part);
        client.send(&format!("body <{id}>")).await;
        let (code, text) = client.status().await;
        assert_eq!(
            (code, text.as_str()),
            (222, format!("0 <{id}> body follows").as_str())
        );
        let body = client.block().await;
        let range = source.part_range(0, part).unwrap();
        assert_eq!(decode(&body, 1000), source.read(0, range).unwrap());
    }

    assert_eq!(client.code("NOSUCHCOMMAND").await, 500);
    assert_eq!(client.code("MODE READER").await, 201);
    assert_eq!(client.code("MODE STREAM").await, 501);
    client.send("QUIT").await;
    assert_eq!(client.status().await.0, 205);
    assert!(client.reads_eof().await);
    server.shutdown().await;
}

#[tokio::test]
async fn stat_and_missing_articles() {
    let server = open().await;
    let source = files();
    let mut client = Client::connect(&server).await;
    client.status().await;
    let id = source.message_id(1, 1);
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 223);
    for unknown in ["9.1@fusenet.test", "0.4@fusenet.test", "nonsense", ""] {
        assert_eq!(
            client.code(&format!("STAT <{unknown}>")).await,
            430,
            "{unknown}"
        );
        assert_eq!(
            client.code(&format!("BODY <{unknown}>")).await,
            430,
            "{unknown}"
        );
    }
    assert_eq!(client.code(&format!("BODY {id}")).await, 412);
    assert_eq!(client.code("BODY").await, 412);
    assert_eq!(client.code("BODY 12").await, 412);
    server.shutdown().await;
}

#[tokio::test]
async fn counts_requests_per_message_id_and_connections() {
    let server = open().await;
    let source = files();
    let (a, b) = (source.message_id(0, 1), source.message_id(0, 2));
    let mut one = Client::connect(&server).await;
    let mut two = Client::connect(&server).await;
    one.status().await;
    two.status().await;
    for (client, id) in [(0, &a), (1, &a), (0, &b)] {
        let client = if client == 0 { &mut one } else { &mut two };
        client.send(&format!("BODY <{id}>")).await;
        client.status().await;
        client.block().await;
    }
    assert_eq!(one.code(&format!("STAT <{b}>")).await, 223);
    assert_eq!(one.code("GROUP any.group").await, 211);
    assert_eq!(one.code("BODY <unknown@x>").await, 430);

    let stats = server.stats();
    assert_eq!(stats.body_count(&a), 2);
    assert_eq!(stats.body_count(&b), 1);
    assert_eq!(stats.body_count("unknown@x"), 1);
    assert_eq!(stats.stat_count(&b), 1);
    assert_eq!(stats.total_bodies(), 4);
    assert_eq!((stats.connections_opened, stats.peak_connections), (2, 2));
    assert_eq!(stats.group_commands, 1);
    assert_eq!(stats.quits, 0);
    assert_eq!(one.code("QUIT").await, 205);
    assert_eq!(server.stats().quits, 1);
    server.shutdown().await;
}

#[tokio::test]
async fn remembers_the_order_of_the_first_body_requests() {
    let server = open().await;
    let source = files();
    let mut client = Client::connect(&server).await;
    client.status().await;
    let wanted = [
        source.message_id(1, 1),
        source.message_id(0, 3),
        "nope@nowhere".to_owned(),
        source.message_id(0, 1),
    ];
    for id in &wanted {
        client.send(&format!("BODY <{id}>")).await;
        if client.status().await.0 == 222 {
            client.block().await;
        }
    }
    client
        .send(&format!("STAT <{}>", source.message_id(0, 2)))
        .await;
    client.status().await;
    assert_eq!(server.stats().body_order, wanted);
    server.shutdown().await;
}

#[tokio::test]
async fn authentication_follows_rfc_4643() {
    let server = start(ServerConfig {
        credentials: Some(("alice".into(), "s3cret word".into())),
        ..ServerConfig::new(files())
    })
    .await;
    let source = files();
    let id = source.message_id(0, 1);
    let mut client = Client::connect(&server).await;
    client.status().await;

    assert_eq!(client.code(&format!("BODY <{id}>")).await, 480);
    assert_eq!(client.code("DATE").await, 480);
    client.send("CAPABILITIES").await;
    assert_eq!(client.status().await.0, 101);
    assert!(
        String::from_utf8(client.block().await)
            .unwrap()
            .contains("AUTHINFO USER")
    );

    assert_eq!(client.code("AUTHINFO PASS s3cret word").await, 482);
    assert_eq!(client.code("AUTHINFO USER alice").await, 381);
    assert_eq!(client.code("AUTHINFO PASS wrong").await, 481);
    assert_eq!(client.code("AUTHINFO PASS s3cret word").await, 482);
    assert_eq!(client.code("AUTHINFO USER mallory").await, 381);
    assert_eq!(client.code("AUTHINFO PASS s3cret word").await, 481);
    assert_eq!(client.code("AUTHINFO USER alice").await, 381);
    assert_eq!(client.code("AUTHINFO PASS s3cret word").await, 281);
    assert_eq!(client.code("AUTHINFO USER alice").await, 502);
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 223);

    let stats = server.stats();
    assert_eq!((stats.auth_attempts, stats.auth_successes), (3, 1));
    server.shutdown().await;
}

#[tokio::test]
async fn a_server_without_credentials_accepts_any_user_and_can_still_refuse() {
    let server = open().await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    assert_eq!(client.code("AUTHINFO USER anyone").await, 281);
    server.set_faults(Faults {
        auth_fail: true,
        ..Faults::default()
    });
    let mut second = Client::connect(&server).await;
    second.status().await;
    assert_eq!(second.code("AUTHINFO USER anyone").await, 481);
    server.shutdown().await;
}

#[tokio::test]
async fn auth_fail_rejects_the_right_password_too_and_clears_with_the_fault() {
    let server = start(ServerConfig {
        credentials: Some(("u".into(), "p".into())),
        faults: Faults {
            auth_fail: true,
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    assert_eq!(client.code("AUTHINFO USER u").await, 381);
    assert_eq!(client.code("AUTHINFO PASS p").await, 481);
    server.set_faults(Faults::default());
    assert_eq!(client.code("AUTHINFO USER u").await, 381);
    assert_eq!(client.code("AUTHINFO PASS p").await, 281);
    server.shutdown().await;
}

#[tokio::test]
async fn max_connections_refuses_at_the_greeting_and_frees_slots() {
    let server = start(ServerConfig {
        max_connections: Some(1),
        ..ServerConfig::new(files())
    })
    .await;
    let mut first = Client::connect(&server).await;
    assert_eq!(first.status().await.0, 200);

    let mut second = Client::connect(&server).await;
    let (code, text) = second.status().await;
    assert_eq!(code, 502);
    assert!(
        text.to_lowercase().contains("too many connections"),
        "{text}"
    );
    assert!(second.reads_eof().await);

    first.send("QUIT").await;
    first.status().await;
    assert!(first.reads_eof().await);
    let deadline = Instant::now() + WAIT;
    let third = loop {
        let mut candidate = Client::connect(&server).await;
        if candidate.status().await.0 == 200 {
            break candidate;
        }
        assert!(Instant::now() < deadline, "the slot was never freed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    drop(third);
    let stats = server.stats();
    assert!(stats.connections_refused >= 1);
    assert_eq!(stats.peak_connections, 1);
    server.shutdown().await;
}

#[tokio::test]
async fn too_many_connections_after_refuses_authentication_with_a_481() {
    let server = start(ServerConfig {
        credentials: Some(("u".into(), "p".into())),
        faults: Faults {
            too_many_connections_after: Some(1),
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let mut first = Client::connect(&server).await;
    first.status().await;
    assert_eq!(first.code("AUTHINFO USER u").await, 381);
    assert_eq!(first.code("AUTHINFO PASS p").await, 281);

    let mut second = Client::connect(&server).await;
    second.status().await;
    assert_eq!(second.code("AUTHINFO USER u").await, 381);
    second.send("AUTHINFO PASS p").await;
    let (code, text) = second.status().await;
    assert_eq!(code, 481);
    assert!(text.contains("Too many connections"));
    server.shutdown().await;
}

#[tokio::test]
async fn transient_400_closes_every_nth_body_across_sessions() {
    let server = start(ServerConfig {
        faults: Faults {
            transient_400_every: Some(2),
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let id = files().message_id(0, 1);
    let mut first = Client::connect(&server).await;
    first.status().await;
    first.send(&format!("BODY <{id}>")).await;
    assert_eq!(first.status().await.0, 222);
    first.block().await;

    first.send(&format!("BODY <{id}>")).await;
    assert_eq!(first.status().await.0, 400);
    assert!(first.reads_eof().await);

    let mut second = Client::connect(&server).await;
    second.status().await;
    second.send(&format!("BODY <{id}>")).await;
    assert_eq!(second.status().await.0, 222);
    server.shutdown().await;
}

#[tokio::test]
async fn faults_change_while_the_server_runs() {
    let server = open().await;
    let id = files().message_id(0, 1);
    let mut client = Client::connect(&server).await;
    client.status().await;
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 223);
    server.set_faults(Faults {
        missing: [id.clone()].into(),
        ..Faults::default()
    });
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 430);
    assert_eq!(client.code(&format!("BODY <{id}>")).await, 430);
    server.set_faults(Faults::default());
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 223);
    server.shutdown().await;
}

#[tokio::test]
async fn the_first_bodies_of_an_id_drop_the_connection_and_later_ones_are_served() {
    let source = files();
    let (flaky, steady) = (source.message_id(0, 1), source.message_id(0, 2));
    let server = start(ServerConfig {
        faults: Faults {
            drop_first_bodies: [(flaky.clone(), 2)].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source)
    })
    .await;
    for _ in 0..2 {
        let mut client = Client::connect(&server).await;
        client.status().await;
        client.send(&format!("BODY <{flaky}>")).await;
        assert!(client.reads_eof().await, "closed without a reply");
    }
    let mut client = Client::connect(&server).await;
    client.status().await;
    assert_eq!(client.code(&format!("BODY <{steady}>")).await, 222);
    client.block().await;
    assert_eq!(client.code(&format!("BODY <{flaky}>")).await, 222);
    client.block().await;
    assert_eq!(server.stats().body_count(&flaky), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn closed_new_sessions_answer_nothing_and_a_session_that_began_earlier_is_unaffected() {
    let server = open().await;
    let id = files().message_id(0, 1);
    let mut before = Client::connect(&server).await;
    before.status().await;
    server.set_faults(Faults {
        close_new_sessions: true,
        ..Faults::default()
    });
    let mut closed = Client::connect(&server).await;
    assert!(closed.reads_eof().await);
    assert_eq!(before.code(&format!("STAT <{id}>")).await, 223);
    server.set_faults(Faults::default());
    let mut after = Client::connect(&server).await;
    assert_eq!(after.status().await.0, 200);
    assert_eq!(server.stats().connections_opened, 3);
    server.shutdown().await;
}

#[tokio::test]
async fn a_held_id_is_counted_and_answered_only_once_the_hold_is_lifted_under_the_new_faults() {
    let source = files();
    let (held, free) = (source.message_id(0, 1), source.message_id(0, 2));
    let server = start(ServerConfig {
        faults: Faults {
            hold: [held.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source)
    })
    .await;
    let mut waiting = Client::connect(&server).await;
    waiting.status().await;
    waiting.send(&format!("BODY <{held}>")).await;
    let started = Instant::now();
    while server.stats().body_count(&held) == 0 {
        assert!(started.elapsed() < WAIT, "the held BODY never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let mut other = Client::connect(&server).await;
    other.status().await;
    assert_eq!(
        other.code(&format!("BODY <{free}>")).await,
        222,
        "another id is served while one is held"
    );
    other.block().await;
    let mut line = String::new();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(300),
            waiting.reader.read_line(&mut line)
        )
        .await
        .is_err(),
        "the held BODY is not answered: {line:?}"
    );

    server.set_faults(Faults {
        missing: [held.clone()].into(),
        ..Faults::default()
    });
    assert_eq!(
        waiting.status().await.0,
        430,
        "answered once lifted, under the faults that lifted it"
    );
    assert_eq!(server.stats().body_count(&held), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn bodies_pipelined_behind_a_held_one_are_counted_as_read_before_they_are_reached_and_finished_once_answered()
 {
    let source = files();
    let ids = [1, 2, 3].map(|part| source.message_id(0, part));
    let server = start(ServerConfig {
        faults: Faults {
            hold: [ids[0].clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source)
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    for id in &ids {
        client.send(&format!("BODY <{id}>")).await;
    }
    let started = Instant::now();
    while server.stats().bodies_read < 3 {
        assert!(
            started.elapsed() < WAIT,
            "the pipelined BODYs never arrived"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let stats = server.stats();
    assert_eq!(
        stats.body_order,
        [ids[0].clone()],
        "the server has reached only the held one"
    );
    assert_eq!(
        stats.bodies_finished, 0,
        "none is answered while the first is held"
    );

    server.set_faults(Faults::default());
    for _ in &ids {
        assert_eq!(client.status().await.0, 222);
        client.block().await;
    }
    // The server counts an answer once it has written it, which may be just after the client
    // has read it.
    let started = Instant::now();
    while server.stats().bodies_finished < 3 {
        assert!(started.elapsed() < WAIT, "the answers were never counted");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let stats = server.stats();
    assert_eq!(stats.bodies_read, 3, "an answer does not count again");
    assert_eq!(stats.bodies_finished, 3);
    assert_eq!(stats.total_bodies(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn sessions_and_bodies_are_stamped_with_the_time_since_the_server_started() {
    let server = open().await;
    let source = files();
    let mut first = Client::connect(&server).await;
    first.status().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let mut second = Client::connect(&server).await;
    second.status().await;
    for id in [source.message_id(0, 1), source.message_id(0, 2)] {
        second.send(&format!("BODY <{id}>")).await;
        second.status().await;
        second.block().await;
    }
    let stats = server.stats();
    assert_eq!(stats.connection_times.len(), 2);
    assert!(stats.connection_times[1] >= stats.connection_times[0] + Duration::from_millis(50));
    assert_eq!(stats.body_times.len(), stats.body_order.len());
    assert!(stats.body_times[0] >= stats.connection_times[1]);
    assert!(stats.body_times[1] >= stats.body_times[0]);
    server.shutdown().await;
}

#[tokio::test]
async fn respond_with_replaces_the_article_for_that_id_only() {
    let server = start(ServerConfig {
        faults: Faults {
            respond_with: [("0.1@fusenet.test".to_owned(), (503, "Not today".to_owned()))].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send("BODY <0.1@fusenet.test>").await;
    assert_eq!(client.status().await, (503, "Not today".to_owned()));
    assert_eq!(client.code("STAT <0.2@fusenet.test>").await, 223);
    server.shutdown().await;
}

#[tokio::test]
async fn require_group_answers_412_until_the_group_is_selected() {
    let server = start(ServerConfig {
        faults: Faults {
            require_group: Some(GROUP.to_owned()),
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let id = files().message_id(0, 1);
    let mut client = Client::connect(&server).await;
    client.status().await;
    assert_eq!(client.code(&format!("BODY <{id}>")).await, 412);
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 412);
    assert_eq!(client.code("GROUP alt.binaries.other").await, 411);
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 412);
    assert_eq!(client.code(&format!("GROUP {GROUP}")).await, 211);
    assert_eq!(client.code(&format!("STAT <{id}>")).await, 223);
    assert_eq!(client.code("GROUP").await, 501);

    let mut fresh = Client::connect(&server).await;
    fresh.status().await;
    assert_eq!(fresh.code(&format!("STAT <{id}>")).await, 412);
    server.shutdown().await;
}

#[tokio::test]
async fn a_body_fault_damages_only_its_own_article() {
    let source = files();
    let (id, other) = (source.message_id(0, 1), source.message_id(0, 2));
    let server = start(ServerConfig {
        faults: Faults {
            truncate: [id.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    let short = client.block().await;
    assert!(short.len() < source.article(0, 1).unwrap().len());
    assert!(!short.windows(5).any(|w| w == b"=yend"));
    client.send(&format!("BODY <{other}>")).await;
    assert_eq!(client.status().await.0, 222);
    assert_eq!(client.block().await, source.article(0, 2).unwrap());
    server.shutdown().await;
}

#[tokio::test]
async fn a_lying_begin_line_changes_the_declared_size_and_name_of_its_article_only() {
    let source = files();
    let (id, other) = (source.message_id(0, 2), source.message_id(0, 3));
    let server = start(ServerConfig {
        faults: Faults {
            wrong_file_size: [(id.clone(), 4096)].into(),
            wrong_name: [(id.clone(), "../liar.bin".to_owned())].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    let body = client.block().await;
    let mut out = vec![0; 1000];
    let feed = Decoder::new().feed(&body, &mut out).unwrap();
    let Status::Done(part) = feed.status else {
        panic!("body not complete");
    };
    assert_eq!(
        (part.file_size, part.name.as_slice()),
        (4096, &b"../liar.bin"[..])
    );
    assert_eq!(&out[..part.len], &source.read(0, 1000..2000).unwrap()[..]);
    client.send(&format!("BODY <{other}>")).await;
    assert_eq!(client.status().await.0, 222);
    assert_eq!(client.block().await, source.article(0, 3).unwrap());
    server.shutdown().await;
}

#[tokio::test]
async fn serve_instead_answers_an_id_with_another_ids_article_and_its_own_faults() {
    let source = files();
    let (asked, served, other) = (
        source.message_id(0, 2),
        source.message_id(0, 1),
        source.message_id(0, 3),
    );
    let server = start(ServerConfig {
        faults: Faults {
            serve_instead: [
                (asked.clone(), served.clone()),
                (other.clone(), served.clone()),
            ]
            .into(),
            disconnect_mid_body: [other.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send(&format!("BODY <{asked}>")).await;
    let (code, text) = client.status().await;
    assert_eq!(code, 222);
    assert!(text.contains(&asked), "{text}");
    assert_eq!(client.block().await, source.article(0, 1).unwrap());
    client.send(&format!("BODY <{served}>")).await;
    assert_eq!(client.status().await.0, 222);
    assert_eq!(client.block().await, source.article(0, 1).unwrap());
    client.send(&format!("BODY <{other}>")).await;
    assert_eq!(client.status().await.0, 222);
    let mut received = Vec::new();
    tokio::time::timeout(WAIT, client.reader.read_to_end(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, source.article(0, 1).unwrap()[..received.len()]);
    assert_eq!(received.len(), source.article(0, 1).unwrap().len() / 2);
    assert_eq!(server.stats().body_count(&asked), 1);
    assert_eq!(server.stats().body_count(&served), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn disconnect_mid_body_sends_half_then_closes() {
    let source = files();
    let id = source.message_id(0, 1);
    let server = start(ServerConfig {
        faults: Faults {
            disconnect_mid_body: [id.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    let mut received = Vec::new();
    tokio::time::timeout(WAIT, client.reader.read_to_end(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received.len(), source.article(0, 1).unwrap().len() / 2);
    server.shutdown().await;
}

#[tokio::test]
async fn stall_goes_silent_but_keeps_the_connection_open() {
    let source = files();
    let id = source.message_id(0, 1);
    let server = start(ServerConfig {
        faults: Faults {
            stall: [id.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    let half = source.article(0, 1).unwrap().len() / 2;
    let mut received = vec![0u8; half];
    client.reader.read_exact(&mut received).await.unwrap();
    let more = tokio::time::timeout(Duration::from_millis(400), client.reader.read_u8()).await;
    assert!(more.is_err(), "the server should have gone quiet");
    drop(client);
    server.shutdown().await;
}

#[tokio::test]
async fn stalled_greeting_sends_nothing() {
    let server = start(ServerConfig {
        faults: Faults {
            stall_greeting: true,
            ..Faults::default()
        },
        ..ServerConfig::new(files())
    })
    .await;
    let mut client = Client::connect(&server).await;
    let mut line = String::new();
    let waited = tokio::time::timeout(
        Duration::from_millis(400),
        client.reader.read_line(&mut line),
    )
    .await;
    assert!(waited.is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn chunked_and_slow_output_is_the_same_bytes() {
    let source = files();
    let id = source.message_id(1, 1);
    let server = start(ServerConfig {
        faults: Faults {
            chunk_sizes: vec![1, 0, 7, 300],
            ..Faults::default()
        },
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    assert_eq!(client.status().await.0, 200);
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    assert_eq!(client.block().await, source.article(1, 1).unwrap());

    server.set_faults(Faults {
        slow_bytes_per_sec: Some(20_000),
        ..Faults::default()
    });
    let started = Instant::now();
    client.send(&format!("BODY <{id}>")).await;
    client.status().await;
    let body = client.block().await;
    assert_eq!(body, source.article(1, 1).unwrap());
    let floor = Duration::from_secs_f64(body.len() as f64 / 20_000.0 * 0.5);
    // timing: a floor the server's own pacing sets; load only adds.
    assert!(
        started.elapsed() >= floor,
        "{:?} < {floor:?}",
        started.elapsed()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn cached_articles_are_served_identically() {
    let source = files();
    let id = source.message_id(0, 3);
    let server = start(ServerConfig {
        cache_articles: true,
        ..ServerConfig::new(source.clone())
    })
    .await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    for _ in 0..3 {
        client.send(&format!("BODY <{id}>")).await;
        client.status().await;
        assert_eq!(client.block().await, source.article(0, 3).unwrap());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn several_servers_run_at_once_with_their_own_faults_and_counters() {
    let source = files();
    let id = source.message_id(0, 1);
    let primary = open().await;
    let backup = open().await;
    assert_ne!(primary.addr(), backup.addr());
    primary.set_faults(Faults {
        missing: [id.clone()].into(),
        ..Faults::default()
    });
    let mut on_primary = Client::connect(&primary).await;
    let mut on_backup = Client::connect(&backup).await;
    on_primary.status().await;
    on_backup.status().await;
    assert_eq!(on_primary.code(&format!("BODY <{id}>")).await, 430);
    assert_eq!(on_backup.code(&format!("BODY <{id}>")).await, 222);
    assert_eq!(primary.stats().body_count(&id), 1);
    assert_eq!(backup.stats().body_count(&id), 1);
    assert_eq!(backup.stats().connections_opened, 1);
    primary.shutdown().await;
    backup.shutdown().await;
}

#[tokio::test]
async fn shutdown_closes_sessions_and_stops_listening() {
    let server = open().await;
    let addr = server.addr();
    let mut client = Client::connect(&server).await;
    client.status().await;
    tokio::time::timeout(WAIT, server.shutdown()).await.unwrap();
    assert!(client.reads_eof().await);
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn dropping_the_server_stops_it() {
    let server = open().await;
    let addr = server.addr();
    let mut client = Client::connect(&server).await;
    client.status().await;
    drop(server);
    assert!(client.reads_eof().await);
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn an_overlong_command_line_ends_the_session() {
    let server = open().await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    client.writer.write_all(&vec![b'x'; 20_000]).await.unwrap();
    assert!(client.reads_eof().await);
    server.shutdown().await;
}

#[tokio::test]
async fn serves_a_synthetic_post_without_storing_it() {
    let source = ArticleSource::Synthetic {
        seed: 42,
        files: vec![("huge.bin".into(), 50_000_000_000)],
        part_size: 716_800,
    };
    let last = source.part_count(0).unwrap();
    let server = start(ServerConfig::new(source.clone())).await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    let id = source.message_id(0, last);
    client.send(&format!("BODY <{id}>")).await;
    assert_eq!(client.status().await.0, 222);
    let body = client.block().await;
    let range = source.part_range(0, last).unwrap();
    assert_eq!(decode(&body, 716_800), source.read(0, range).unwrap());
    assert_eq!(
        client
            .code(&format!("STAT <{}.{}@fusenet.test>", 0, last + 1))
            .await,
        430
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_generated_nzb_parses_and_names_every_article_the_server_has() {
    let source = files();
    let nzb = fusenet_nzb::parse(source.nzb("news.example").as_bytes()).unwrap();
    assert!(nzb.warnings.is_empty(), "{:?}", nzb.warnings);
    assert_eq!(nzb.files.len(), 2);
    let server = open().await;
    let mut client = Client::connect(&server).await;
    client.status().await;
    let mut segments = 0;
    for file in &nzb.files {
        for segment in &file.segments {
            segments += 1;
            let id = segment.message_id.as_str();
            assert_eq!(client.code(&format!("STAT <{id}>")).await, 223, "{id}");
        }
    }
    assert_eq!(segments, 4);
    let names: Vec<_> = nzb.files.iter().map(|f| f.name_guess.as_deref()).collect();
    assert_eq!(names, [Some("one.bin"), Some("two.txt")]);
    assert!(
        nzb.files
            .iter()
            .all(|f| f.groups == [GROUP] && f.gaps.is_empty())
    );
    assert_eq!(nzb.files[0].poster, "poster@news.example");
    server.shutdown().await;
}
