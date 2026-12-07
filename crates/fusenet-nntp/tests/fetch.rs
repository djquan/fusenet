//! The client against a real test server, over TCP and over TLS: authentication and bodies
//! decoded by the real yEnc decoder, checked against the source bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_nntp::{ArticleId, ErrorKind, TlsMode, TlsRoots};
use fusenet_testserver::{ArticleSource, Faults, GROUP, ServerConfig};
use sha2::{Digest, Sha256};
use support::{
    BOTH, Rig, Transport, credentials, fetch, fetch_in, files_source, id, impatient, patient,
};

#[tokio::test]
async fn authenticates_and_fetches_every_part_decoded_to_the_source_bytes() {
    for transport in BOTH {
        let source = files_source(700);
        let rig = Rig::with_auth(transport, source.clone()).await;
        let mut connection = rig.connect_authenticated().await.unwrap();
        for file in 0..source.file_count() {
            let mut joined = Vec::new();
            for part in 1..=source.part_count(file).unwrap() {
                joined.extend(
                    fetch(&mut connection, &id(&source, file, part), 4096)
                        .await
                        .unwrap(),
                );
            }
            let want = source.read(file, 0..source.file_size(file).unwrap());
            assert_eq!(Some(joined), want, "{transport:?} file {file}");
        }
        let stats = rig.server.stats();
        assert_eq!(stats.auth_successes, 1, "{transport:?}");
        assert_eq!(stats.connections_opened, 1);
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_server_that_needs_no_login_works_with_or_without_credentials() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::open(transport, source.clone()).await;
        let mut anonymous = rig.connect().await.unwrap();
        fetch(&mut anonymous, &id(&source, 0, 1), 4096)
            .await
            .unwrap();
        let mut named = rig.connect_authenticated().await.unwrap();
        fetch(&mut named, &id(&source, 0, 1), 4096).await.unwrap();
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn one_connection_serves_many_requests_in_a_row() {
    for transport in BOTH {
        let source = files_source(300);
        let rig = Rig::with_auth(transport, source.clone()).await;
        let mut connection = rig.connect_authenticated().await.unwrap();
        let parts = source.part_count(0).unwrap();
        for round in 0..3 {
            for part in 1..=parts {
                let got = fetch(&mut connection, &id(&source, 0, part), 4096)
                    .await
                    .unwrap();
                let range = source.part_range(0, part).unwrap();
                assert_eq!(
                    Some(got),
                    source.read(0, range),
                    "{transport:?} round {round} part {part}"
                );
            }
        }
        assert_eq!(rig.server.stats().connections_opened, 1);
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn stat_date_and_quit() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::with_auth(transport, source.clone()).await;
        let mut connection = rig.connect_authenticated().await.unwrap();
        assert!(connection.stat(&id(&source, 0, 1), None).await.unwrap());
        let absent = ArticleId::parse("nothing.here@fusenet.test").unwrap();
        assert!(!connection.stat(&absent, None).await.unwrap());
        connection.date().await.unwrap();
        assert!(connection.stat(&id(&source, 1, 1), None).await.unwrap());
        connection.quit().await.unwrap();
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_server_that_wants_a_group_gets_one_and_the_request_is_repeated_once() {
    for transport in BOTH {
        let source = files_source(1000);
        let rig = Rig::start(
            transport,
            ServerConfig {
                faults: Faults {
                    require_group: Some(GROUP.into()),
                    ..Faults::default()
                },
                ..ServerConfig::new(source.clone())
            },
        )
        .await;
        let mut connection = rig.connect().await.unwrap();
        let article = id(&source, 0, 1);
        let got = fetch_in(&mut connection, &article, Some(GROUP), 4096)
            .await
            .unwrap();
        assert_eq!(Some(got), source.read(0, 0..1000));

        let stats = rig.server.stats();
        assert_eq!(
            stats.body_count(article.as_str()),
            2,
            "{transport:?}: 412, then the retry"
        );
        assert_eq!(stats.group_commands, 1);

        let again = fetch_in(&mut connection, &id(&source, 0, 2), Some(GROUP), 4096).await;
        assert!(again.is_ok());
        assert_eq!(
            rig.server.stats().group_commands,
            1,
            "the group stays selected"
        );

        assert!(
            connection
                .stat(&id(&source, 1, 1), Some(GROUP))
                .await
                .unwrap()
        );
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_group_the_server_does_not_have_means_the_article_is_missing_here() {
    let source = files_source(1000);
    let rig = Rig::start(
        Transport::Tcp,
        ServerConfig {
            faults: Faults {
                require_group: Some(GROUP.into()),
                ..Faults::default()
            },
            ..ServerConfig::new(source.clone())
        },
    )
    .await;
    let mut connection = rig.connect().await.unwrap();
    let error = fetch_in(&mut connection, &id(&source, 0, 1), Some("alt.other"), 4096)
        .await
        .unwrap_err();
    let error = support::nntp_error(error);
    assert_eq!(
        (error.kind, error.code),
        (ErrorKind::ArticleMissing, Some(411))
    );
    connection.date().await.unwrap();
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_synthetic_file_fetched_part_by_part_hashes_to_expected_sha256() {
    for transport in BOTH {
        let source = ArticleSource::Synthetic {
            seed: 2024,
            files: vec![("synthetic.bin".into(), 3_000_000)],
            part_size: 700_000,
        };
        let rig = Rig::open(transport, source.clone()).await;
        let mut connection = rig.connect().await.unwrap();
        let mut hasher = Sha256::new();
        for part in 1..=source.part_count(0).unwrap() {
            hasher.update(
                fetch(&mut connection, &id(&source, 0, part), 700_000)
                    .await
                    .unwrap(),
            );
        }
        let got: [u8; 32] = hasher.finalize().into();
        assert_eq!(Some(got), source.expected_sha256(0), "{transport:?}");
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn a_few_articles_of_a_50_gb_virtual_post_are_the_bytes_the_generator_defines() {
    const GB50: u64 = 50_000_000_000;
    const PART: usize = 716_800;
    for transport in BOTH {
        let source = ArticleSource::Synthetic {
            seed: 7,
            files: vec![("huge-a.bin".into(), GB50), ("huge-b.bin".into(), GB50)],
            part_size: PART,
        };
        let parts = source.part_count(0).unwrap();
        assert_eq!(parts, 69_755);
        let rig = Rig::open(transport, source.clone()).await;
        let mut connection = rig.connect().await.unwrap();
        for (file, part) in [
            (0, 1),
            (0, parts / 2),
            (0, parts),
            (1, 1),
            (1, parts - 1),
            (1, parts),
        ] {
            let got = fetch(&mut connection, &id(&source, file, part), PART)
                .await
                .unwrap();
            let range = source.part_range(file, part).unwrap();
            assert_eq!(got.len() as u64, range.end - range.start);
            assert_eq!(
                Some(got),
                source.read(file, range),
                "{transport:?} file {file} part {part}"
            );
        }
        let (a, b) = (
            fetch(&mut connection, &id(&source, 0, parts / 2), PART)
                .await
                .unwrap(),
            fetch(&mut connection, &id(&source, 1, parts / 2), PART)
                .await
                .unwrap(),
        );
        assert_ne!(a, b, "files are different streams");
        rig.server.shutdown().await;
    }
}

#[tokio::test]
async fn tls_connects_by_name_as_well_as_by_address() {
    let source = files_source(1000);
    let rig = Rig::open(Transport::Tls, source.clone()).await;
    let mut address = rig.address();
    address.host = "localhost".into();
    let connector = fusenet_nntp::Connector::new(address, None, patient()).unwrap();
    let mut connection = connector.connect().await.unwrap();
    fetch(&mut connection, &id(&source, 0, 1), 4096)
        .await
        .unwrap();
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_tls_server_whose_ca_is_not_trusted_is_fatal_not_transient() {
    let rig = Rig::open(Transport::Tls, files_source(1000)).await;
    for roots in [TlsRoots::Platform, TlsRoots::Custom(vec![])] {
        let mut address = rig.address();
        address.tls_roots = roots;
        let error = fusenet_nntp::connect(&address, None, &patient())
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::Fatal, "{error}");
    }
    rig.server.shutdown().await;
}

#[tokio::test]
async fn a_plain_connection_to_a_tls_port_times_out_instead_of_hanging() {
    let rig = Rig::open(Transport::Tls, files_source(1000)).await;
    let mut address = rig.address();
    address.tls = TlsMode::None;
    let started = std::time::Instant::now();
    let error = fusenet_nntp::connect(&address, Some(&credentials()), &impatient())
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Transient, "{error}");
    // timing: a hang guard 50 times the 400 ms timeouts it waits on.
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    rig.server.shutdown().await;
}
