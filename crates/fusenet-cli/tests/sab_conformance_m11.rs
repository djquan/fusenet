//! The SABnzbd conformance replay of M11's Tier 3 recordings against the running binary: each
//! recorded 4.5.4 request that a lane of M11 has built (`REPLAYED_M11` in
//! `fusenet-server/tests/support/replay.rs`) is sent over HTTP to a real `fusenet serve`, with the
//! recording's keys swapped for the server's own, and the answer is compared with the recording by
//! status, content type and JSON type tree. The only differences allowed are those of
//! `crates/fusenet-server/tests/sab-deviations.toml`, each with its reason.
//!
//! The recordings that no lane has built are `NOT_YET`, and `sab_conformance.rs` of the server
//! crate fails if one is in neither list. A lane that builds one:
//!
//! 1. moves its name from `NOT_YET` to `REPLAYED_M11`;
//! 2. gives it, in the loop below, the state its request needs, which is what the recording's
//!    session had at that point: a job, a file, a setting. `sab_conformance.rs` does the same for
//!    M9's recordings, and `conformance/mod.rs` has the server and the request writer;
//! 3. answers a recording that needs a server of its own (`shutdown` ends the process) from a
//!    second server that the test starts for it, and adds its answer to the map before it is
//!    judged.
//!
//! What a mode writes, and what it leaves alone, is the mode's own test (`serve_config_default.rs`
//! for `set_config_default`); this file holds the answer's shape.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod conformance;
mod support;

/// The harness of `fusenet-server/tests/support`, which the server's own tests use.
#[path = "../../fusenet-server/tests/support/kit.rs"]
mod kit;

use std::collections::BTreeMap;

use conformance::{Swaps, answer_with, start};
use fusenet_testserver::{Faults, ServerConfig, TestServer};
use kit::replay;
use support::{PASSWORD, USER, files_source};

/// The recordings that change the key, in the order the recording made them.
const ROTATION: [&str; 3] = [
    "config_set_apikey_refused",
    "config_set_apikey_rotates",
    "old_key_after_rotation",
];

/// The recording that ends the process, which is asked of a server of its own, last.
const SHUTDOWN: &str = "shutdown";

/// The folder `browse` was recorded on, `/tmp/sabrun/dl` with two folders in it. The replay makes
/// one like it in the scratch folder of the server and asks about that.
const RECORDED_FOLDER: &str = "/tmp/sabrun/dl";

#[tokio::test(flavor = "multi_thread")]
async fn every_m11_fixture_that_is_built_matches_its_recording_or_deviates_on_purpose_through_the_binary()
 {
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap();
    let serve = start(&news, "").await;

    // The rotation changes the key every other request is sent with, so it goes last: the NZB key
    // is refused first, the key is rotated, and the recorded old key, which the replay swaps for
    // the key the server started with, is refused after it. The swap reads the key the server had
    // at its start, so no other recording is affected by where the rotation is.
    let (rotation, rest): (Vec<_>, Vec<_>) = replay::selected_m11()
        .into_iter()
        .filter(|(fixture, _)| fixture.name != SHUTDOWN)
        .partition(|(fixture, _)| ROTATION.contains(&fixture.name.as_str()));
    let mut answers = BTreeMap::new();
    for (fixture, mut request) in rest {
        // The state a recording needs goes here, from its name, before its request is sent.
        // `set_config_default` asks for a key that 4.5.4 does not have, so it needs none, and the
        // others need nothing of the server's. `browse` needs the folder it was recorded on, with
        // the two folders that the recording lists in it.
        let swaps = Swaps::default();
        if fixture.name == "browse" {
            let folder = serve.scratch.root.join("sabrun/dl");
            for sub in ["complete", "incomplete"] {
                std::fs::create_dir_all(folder.join(sub)).unwrap();
            }
            request.target = request
                .target
                .replace(RECORDED_FOLDER, folder.to_str().unwrap());
        }
        answers.insert(
            fixture.name.clone(),
            answer_with(&serve, &swaps, &request).await,
        );
    }
    for name in ROTATION {
        let (fixture, request) = rotation
            .iter()
            .find(|(fixture, _)| fixture.name == name)
            .unwrap();
        answers.insert(
            fixture.name.clone(),
            answer_with(&serve, &Swaps::default(), request).await,
        );
    }

    // `shutdown` answers and then ends the process, so it has a server of its own. The recording
    // is a note for the body (4.5.4 exited before it was sent): the status and the content type
    // are compared, and the body is asked of `serve_process.rs`.
    let (fixture, request) = replay::selected_m11()
        .into_iter()
        .find(|(fixture, _)| fixture.name == SHUTDOWN)
        .unwrap();
    let mut ending = start(&news, "").await;
    let answer = answer_with(&ending, &Swaps::default(), &request).await;
    assert_eq!(answer.body, br#"{"status":true}"#, "the body is sent whole");
    answers.insert(fixture.name.clone(), answer);
    let status = ending.exit_status(std::time::Duration::from_secs(20)).await;
    assert_eq!(status.code(), Some(0), "the process ended");
    replay::judge_m11(&answers).assert_clean("through the binary, M11");
}
