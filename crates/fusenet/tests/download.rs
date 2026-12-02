//! Downloads through the real engine, from a real test server, over TCP and TLS.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::PostProcess;
use support::*;

fn expected(rig: &Rig, file: usize) -> [u8; 32] {
    rig.source.expected_sha256(file).unwrap()
}

#[tokio::test]
async fn a_clean_multi_file_post_is_byte_identical_over_tcp_and_tls() {
    for tls in [false, true] {
        let source = files_source(
            &[
                ("movie.part1.rar", 1_234_567),
                ("movie.part2.rar", 700_000),
                ("movie.nfo", 1_500),
                ("one-byte.bin", 1),
            ],
            100_000,
        );
        let rig = Rig::start(source, Default::default(), tls, 4).await;
        let report = rig.run(PostProcess::DownloadOnly).await.unwrap();
        assert_eq!(report.files.len(), 4, "tls {tls}");
        assert!(report.missing.is_empty() && report.unlisted_segments == 0);
        for (file, name) in rig.source_names().into_iter().enumerate() {
            assert_eq!(
                sha256_file(&rig.output(&name)),
                expected(&rig, file),
                "{tls} {name}"
            );
        }
        assert!(!rig.scratch.work().join(report.id.to_string()).exists());
        rig.server.shutdown().await;
    }
}
