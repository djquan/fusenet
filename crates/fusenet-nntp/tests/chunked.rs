//! The server cuts its own writes at random points, over TCP and over TLS (where each piece is
//! a TLS record of its own), and the client must still decode every article correctly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::OnceLock;

use fusenet_testserver::{Faults, ServerConfig};
use proptest::prelude::*;
use support::{Rig, Transport, credentials, fetch, files_source, id};
use tokio::runtime::Runtime;

struct Fixture {
    runtime: Runtime,
    rigs: Vec<Rig>,
}

/// One runtime and one server per transport for the whole run: a case only swaps the faults.
fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let runtime = Runtime::new().unwrap();
        let rigs = runtime.block_on(async {
            let mut rigs = Vec::new();
            for transport in [Transport::Tcp, Transport::Tls] {
                let config = ServerConfig {
                    credentials: Some((support::USER.into(), support::PASSWORD.into())),
                    ..ServerConfig::new(files_source(1500))
                };
                rigs.push(Rig::start(transport, config).await);
            }
            rigs
        });
        Fixture { runtime, rigs }
    })
}

fn chunk_sizes() -> impl Strategy<Value = Vec<usize>> {
    let size = prop_oneof![
        3 => 1usize..=4,
        3 => 1usize..=64,
        2 => 1usize..=700,
        1 => 700usize..=5000,
    ];
    proptest::collection::vec(size, 1..8)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn articles_decode_whatever_the_server_does_to_its_write_boundaries(sizes in chunk_sizes()) {
        let fixture = fixture();
        fixture.runtime.block_on(async {
            for rig in &fixture.rigs {
                rig.server.set_faults(Faults {
                    chunk_sizes: sizes.clone(),
                    ..Faults::default()
                });
                let source = files_source(1500);
                let mut connection = rig
                    .connect_with(Some(credentials()), support::patient())
                    .await
                    .unwrap();
                for file in 0..source.file_count() {
                    for part in 1..=source.part_count(file).unwrap() {
                        let got = fetch(&mut connection, &id(&source, file, part), 4096)
                            .await
                            .unwrap();
                        let range = source.part_range(file, part).unwrap();
                        assert_eq!(
                            Some(got),
                            source.read(file, range),
                            "{:?} file {file} part {part}",
                            rig.transport
                        );
                    }
                }
                connection.date().await.unwrap();
            }
        });
    }
}
