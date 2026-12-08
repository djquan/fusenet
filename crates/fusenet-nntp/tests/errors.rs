//! Every error class, each driven by a fault in a real test server, over TCP and
//! over TLS. What a failure does to the connection is checked too: only a missing article
//! leaves it usable.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet_nntp::{
    ArticleId, BodyError, Connection, Credentials, DiscardBody, ErrorKind, NntpStream,
};
use fusenet_testserver::{DeadAddress, Faults, ServerConfig};
use fusenet_yenc::DecodeError;
use support::{
    BOTH, Rig, Transport, credentials, fetch, files_source, id, impatient, nntp_error, patient,
};

const SECOND: Duration = Duration::from_secs(1);

fn faults(faults: Faults) -> ServerConfig {
    ServerConfig {
        faults,
        ..ServerConfig::new(files_source(1000))
    }
}

fn set<const N: usize>(ids: [String; N]) -> std::collections::HashSet<String> {
    ids.into_iter().collect()
}

/// After a failure other than "article missing", the connection refuses further commands
/// without touching the wire.
async fn assert_unusable(connection: &mut Connection<NntpStream>) {
    let error = connection.date().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Transient);
    assert!(error.text.contains("unusable"), "{error}");
}

#[tokio::test]
async fn article_missing_is_a_430_and_the_connection_survives() {
    for transport in BOTH {
        let source = files_source(1000);
        let gone = source.message_id(0, 1);
        let rig = Rig::start(
            transport,
            faults(Faults {
                missing: set([gone.clone()]),
                ..Faults::default()
            }),
        )
        .await;
        let mut connection = rig.connect().await.unwrap();

        let error = fetch(&mut connection, &id(&source, 0, 1), 4096)
            .await
            .unwrap_err();
        let error = nntp_error(error);
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::ArticleMissing, Some(430)),
            "{transport:?}"
        );

        let unknown = ArticleId::parse("never.posted@nowhere").unwrap();
        let error = connection
            .body(&unknown, None, &mut DiscardBody::new())
            .await
            .unwrap_err();
        assert_eq!(nntp_error(error).kind, ErrorKind::ArticleMissing);

        assert!(!connection.stat(&id(&source, 0, 1), None).await.unwrap());
        fetch(&mut connection, &id(&source, 0, 2), 4096)
            .await
            .unwrap();
        assert_eq!(rig.server.stats().connections_opened, 1);
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_400_is_transient_and_the_server_hangs_up() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                transient_400_every: Some(2),
                ..Faults::default()
            }),
        )
        .await;
        let mut connection = rig.connect().await.unwrap();
        fetch(&mut connection, &id(&source, 0, 1), 4096)
            .await
            .unwrap();
        let error = fetch(&mut connection, &id(&source, 0, 2), 4096)
            .await
            .unwrap_err();
        let error = nntp_error(error);
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::Transient, Some(400)),
            "{transport:?}"
        );
        assert_unusable(&mut connection).await;

        let mut fresh = rig.connect().await.unwrap();
        fetch(&mut fresh, &id(&source, 0, 2), 4096).await.unwrap();
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_disconnect_in_the_middle_of_a_body_is_transient() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                disconnect_mid_body: set([source.message_id(0, 1)]),
                ..Faults::default()
            }),
        )
        .await;
        let mut connection = rig.connect().await.unwrap();
        let error = fetch(&mut connection, &id(&source, 0, 1), 4096)
            .await
            .unwrap_err();
        let error = nntp_error(error);
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::Transient, None),
            "{transport:?}: {error}"
        );
        assert_unusable(&mut connection).await;
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_server_that_goes_silent_mid_body_is_cut_off_by_the_idle_timeout() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                stall: set([source.message_id(0, 1)]),
                ..Faults::default()
            }),
        )
        .await;
        let mut connection = rig.connect_with(None, impatient()).await.unwrap();
        let started = Instant::now();
        let error = fetch(&mut connection, &id(&source, 0, 1), 4096)
            .await
            .unwrap_err();
        let error = nntp_error(error);
        assert_eq!(error.kind, ErrorKind::Transient, "{transport:?}: {error}");
        assert!(error.text.contains("timed out"), "{error}");
        // timing: a floor the client's own idle timer sets; load only adds.
        assert!(
            started.elapsed() >= Duration::from_millis(350),
            "{:?}",
            started.elapsed()
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_unusable(&mut connection).await;
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_server_that_never_greets_times_out_the_handshake() {
    for transport in BOTH {
        let rig = Rig::start(
            transport,
            faults(Faults {
                stall_greeting: true,
                ..Faults::default()
            }),
        )
        .await;
        let error = rig.connect_with(None, impatient()).await.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Transient, "{transport:?}: {error}");
        assert!(error.text.contains("timed out"), "{error}");
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_tls_server_that_never_answers_the_hello_times_out_the_handshake() {
    let rig = Rig::start(
        Transport::Tls,
        faults(Faults {
            stall_tls_handshake: true,
            ..Faults::default()
        }),
    )
    .await;
    let started = Instant::now();
    let error = rig.connect_with(None, impatient()).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Transient, "{error}");
    assert!(error.text.contains("TLS handshake"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(20));
    rig.server.shutdown().await;
}

#[tokio::test]
async fn nothing_listening_is_transient() {
    for transport in BOTH {
        let rig = Rig::open(transport, files_source(1000)).await;
        let address = rig.address();
        rig.server.shutdown().await;
        let connector = fusenet_nntp::Connector::new(address, None, patient()).unwrap();
        let error = connector.connect().await.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Transient, "{transport:?}: {error}");
        assert_eq!(error.code, None);
    }
}

/// The kind of the IO failure under `error`, which says whether anything answered.
fn io_kind(error: &fusenet_nntp::NntpError) -> Option<std::io::ErrorKind> {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind)
}

#[tokio::test]
async fn a_connection_nothing_answers_says_it_timed_out_or_was_refused_and_a_silent_greeting_does_not()
 {
    let dead = DeadAddress::start().await.unwrap();
    let port = dead.addr().unwrap().port();
    let address = fusenet_nntp::ServerAddr::new("127.0.0.1", port, fusenet_nntp::TlsMode::None);
    let timeouts = fusenet_nntp::Timeouts {
        connect: Duration::from_millis(300),
        ..patient()
    };
    let error = fusenet_nntp::connect(&address, None, &timeouts)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Transient, "{error}");
    assert_eq!(
        io_kind(&error),
        Some(std::io::ErrorKind::TimedOut),
        "{error}"
    );
    assert!(
        error.to_string().contains("timed out after 300ms"),
        "{error}"
    );
    drop(dead);

    let error = fusenet_nntp::connect(&address, None, &timeouts)
        .await
        .err()
        .unwrap();
    assert_eq!(
        io_kind(&error),
        Some(std::io::ErrorKind::ConnectionRefused),
        "{error}"
    );

    let rig = Rig::start(
        Transport::Tcp,
        faults(Faults {
            stall_greeting: true,
            ..Faults::default()
        }),
    )
    .await;
    let error = rig.connect_with(None, impatient()).await.err().unwrap();
    assert!(error.text.contains("timed out"), "{error}");
    assert_eq!(io_kind(&error), None, "the server answered the connection");
    rig.server.shutdown().await;
}

#[tokio::test]
async fn connecting_to_an_address_that_never_answers_ends_in_a_transient_error_in_time() {
    // 192.0.2.0/24 is reserved for documentation (RFC 5737): packets go nowhere. Depending on
    // the machine the kernel refuses at once or the connect timeout fires; both are transient.
    let address = fusenet_nntp::ServerAddr::new("192.0.2.1", 119, fusenet_nntp::TlsMode::None);
    let timeouts = fusenet_nntp::Timeouts {
        connect: Duration::from_millis(300),
        ..patient()
    };
    let started = Instant::now();
    let error = fusenet_nntp::connect(&address, None, &timeouts)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Transient, "{error}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// The server sends every reply a byte at a time, 20 ms apart, far inside the read-idle
/// timeout of 300 ms: its greeting takes 600 ms and its `381` 440 more. The greeting and the
/// login together get three read-idle timeouts, 900 ms, so the client gives up before it can
/// send its password, however slow the machine: the server's own pacing makes the `381` end
/// after the deadline. A client that timed each read alone logs in, and would wait as long for
/// a line of 2047 bytes: 16 hours a stage with the default timeout.
#[tokio::test]
async fn a_server_that_trickles_its_greeting_and_login_is_given_up_on_before_the_password() {
    let rig = Rig::start(
        Transport::Tcp,
        ServerConfig {
            credentials: Some((support::USER.into(), support::PASSWORD.into())),
            ..faults(Faults {
                slow_bytes_per_sec: Some(1),
                ..Faults::default()
            })
        },
    )
    .await;
    let timeouts = fusenet_nntp::Timeouts {
        read_idle: Duration::from_millis(300),
        ..patient()
    };
    let error = rig.connect_with(Some(credentials()), timeouts).await.err();
    let stats = rig.server.stats();
    assert_eq!(stats.connections_opened, 1);
    assert_eq!(stats.auth_attempts, 0, "the password was sent: {error:?}");
    assert_eq!(error.unwrap().kind, ErrorKind::Transient);
    rig.server.shutdown().await;
}

#[tokio::test]
async fn wrong_credentials_are_auth_failed() {
    for transport in BOTH {
        let rig = Rig::with_auth(transport, files_source(1000)).await;
        for wrong in [
            Credentials::new("tester", "not the password"),
            Credentials::new("somebody else", support::PASSWORD),
        ] {
            let error = rig
                .connect_with(Some(wrong), patient())
                .await
                .err()
                .unwrap();
            assert_eq!(
                (error.kind, error.code),
                (ErrorKind::AuthFailed, Some(481)),
                "{transport:?}"
            );
        }
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn an_auth_failure_fault_rejects_even_the_right_password() {
    for transport in BOTH {
        let rig = Rig::start(
            transport,
            ServerConfig {
                credentials: Some((support::USER.into(), support::PASSWORD.into())),
                faults: Faults {
                    auth_fail: true,
                    ..Faults::default()
                },
                ..ServerConfig::new(files_source(1000))
            },
        )
        .await;
        let error = rig.connect_authenticated().await.err().unwrap();
        assert_eq!(error.kind, ErrorKind::AuthFailed, "{transport:?}");
        let stats = rig.server.stats();
        assert_eq!((stats.auth_attempts, stats.auth_successes), (1, 0));

        rig.server.set_faults(Faults::default());
        rig.connect_authenticated().await.unwrap();
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn no_credentials_for_a_server_that_wants_them_is_a_480_on_the_first_command() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::with_auth(transport, source.clone()).await;
        let mut connection = rig.connect().await.unwrap();
        let error = fetch(&mut connection, &id(&source, 0, 1), 4096)
            .await
            .unwrap_err();
        let error = nntp_error(error);
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::AuthFailed, Some(480)),
            "{transport:?}"
        );
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_full_server_refuses_at_the_greeting_with_connection_limit() {
    for transport in BOTH {
        let rig = Rig::start(
            transport,
            ServerConfig {
                max_connections: Some(2),
                ..ServerConfig::new(files_source(1000))
            },
        )
        .await;
        let _first = rig.connect().await.unwrap();
        let _second = rig.connect().await.unwrap();
        let error = rig.connect().await.err().unwrap();
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::ConnectionLimit, Some(502)),
            "{transport:?}"
        );
        assert!(
            error.text.to_lowercase().contains("too many connections"),
            "{error}"
        );
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn too_many_connections_on_a_481_is_a_connection_limit_not_a_bad_password() {
    for transport in BOTH {
        let rig = Rig::start(
            transport,
            ServerConfig {
                credentials: Some((support::USER.into(), support::PASSWORD.into())),
                faults: Faults {
                    too_many_connections_after: Some(1),
                    ..Faults::default()
                },
                ..ServerConfig::new(files_source(1000))
            },
        )
        .await;
        let _first = rig.connect_authenticated().await.unwrap();
        let error = rig.connect_authenticated().await.err().unwrap();
        assert_eq!(
            (error.kind, error.code),
            (ErrorKind::ConnectionLimit, Some(481)),
            "{transport:?}"
        );
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn other_server_errors_are_fatal() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                respond_with: [
                    (source.message_id(0, 1), (500, "What?".to_owned())),
                    (source.message_id(0, 2), (503, "Not supported".to_owned())),
                    (source.message_id(0, 3), (502, "Access denied".to_owned())),
                ]
                .into(),
                ..Faults::default()
            }),
        )
        .await;
        for (part, code) in [(1, 500), (2, 503), (3, 502)] {
            let mut connection = rig.connect().await.unwrap();
            let error = fetch(&mut connection, &id(&source, 0, part), 4096)
                .await
                .unwrap_err();
            let error = nntp_error(error);
            assert_eq!(
                (error.kind, error.code),
                (ErrorKind::Fatal, Some(code)),
                "{transport:?}"
            );
            assert_unusable(&mut connection).await;
        }
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_412_without_a_group_to_select_is_fatal_and_says_so() {
    let source = files_source(1000);
    let rig = Rig::start(
        Transport::Tcp,
        faults(Faults {
            require_group: Some("alt.binaries.fusenet.test".into()),
            ..Faults::default()
        }),
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    let error = fetch(&mut connection, &id(&source, 0, 1), 4096)
        .await
        .unwrap_err();
    let error = nntp_error(error);
    assert_eq!((error.kind, error.code), (ErrorKind::Fatal, Some(412)));
    rig.server.shutdown().await;
}

#[tokio::test]
async fn the_group_retry_happens_once_even_if_the_server_keeps_saying_412() {
    let source = files_source(1000);
    let rig = Rig::start(
        Transport::Tcp,
        faults(Faults {
            respond_with: [(source.message_id(0, 1), (412, "Still no group".to_owned()))].into(),
            ..Faults::default()
        }),
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    let error = connection
        .body(
            &id(&source, 0, 1),
            Some("any.group"),
            &mut DiscardBody::new(),
        )
        .await
        .unwrap_err();
    let error = nntp_error(error);
    assert_eq!((error.kind, error.code), (ErrorKind::Fatal, Some(412)));
    let stats = rig.server.stats();
    assert_eq!(
        (
            stats.body_count(&source.message_id(0, 1)),
            stats.group_commands
        ),
        (2, 1)
    );
    rig.server.shutdown().await;
}

#[tokio::test]
async fn damage_inside_the_article_is_the_sinks_error_and_poisons_the_connection() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                corrupt: set([source.message_id(0, 1)]),
                bad_crc: set([source.message_id(0, 2)]),
                truncate: set([source.message_id(0, 3)]),
                ..Faults::default()
            }),
        )
        .await;
        for part in 1..=3 {
            let mut connection = rig.connect().await.unwrap();
            let error = fetch(&mut connection, &id(&source, 0, part), 4096)
                .await
                .unwrap_err();
            let BodyError::Sink(decode) = error else {
                panic!("{transport:?} part {part}: expected a sink error");
            };
            match part {
                1 | 2 => assert!(
                    matches!(decode, DecodeError::CrcMismatch { .. }),
                    "{decode:?}"
                ),
                _ => assert!(
                    matches!(decode, DecodeError::SizeMismatch { .. }),
                    "{decode:?}"
                ),
            }
            assert_unusable(&mut connection).await;
        }
        let mut healthy = rig.connect().await.unwrap();
        fetch(&mut healthy, &id(&source, 0, 4), 4096).await.unwrap();
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_body_the_decoder_cannot_hold_is_a_sink_error() {
    let source = files_source(1000);
    let rig = Rig::open(Transport::Tcp, source.clone()).await;
    let mut connection = rig.connect().await.unwrap();
    let error = fetch(&mut connection, &id(&source, 0, 1), 10)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        BodyError::Sink(DecodeError::OutputTooSmall { .. })
    ));
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_dropped_request_leaves_the_connection_unusable() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            faults(Faults {
                stall: set([source.message_id(0, 1)]),
                ..Faults::default()
            }),
        )
        .await;
        let mut connection = rig.connect().await.unwrap();
        let cancelled = tokio::time::timeout(
            Duration::from_millis(300),
            connection.body(&id(&source, 0, 1), None, &mut DiscardBody::new()),
        )
        .await;
        assert!(
            cancelled.is_err(),
            "the stalled body should still be running"
        );
        assert_unusable(&mut connection).await;
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn credentials_that_could_inject_a_command_are_refused_before_anything_is_sent() {
    let rig = Rig::open(Transport::Tcp, files_source(1000)).await;
    for bad in [
        Credentials::new("user\r\nQUIT", "x"),
        Credentials::new("user", "pass\nBODY <x>"),
    ] {
        let error = rig.connect_with(Some(bad), patient()).await.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Fatal, "{error}");
    }
    assert_eq!(rig.server.stats().auth_attempts, 0);
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_host_that_is_not_a_tls_name_is_fatal_before_connecting() {
    let mut address =
        fusenet_nntp::ServerAddr::new("not a host!", 563, fusenet_nntp::TlsMode::Implicit);
    address.tls_roots = fusenet_nntp::TlsRoots::Custom(vec![]);
    let error = fusenet_nntp::Connector::new(address, Some(credentials()), patient())
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Fatal);
}

#[tokio::test]
async fn the_server_closing_after_quit_is_not_an_error_for_the_caller() {
    for transport in BOTH {
        let rig = Rig::open(transport, files_source(1000)).await;
        let connection = rig.connect().await.unwrap();
        connection.quit().await.unwrap();
        tokio::time::sleep(SECOND / 10).await;
        rig.server.shutdown().await;
    }
}
