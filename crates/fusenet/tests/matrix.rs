//! The fault-injection matrix: every fault the test server has, against a single server and
//! against a primary that has the fault with a clean backup behind it, with one request in
//! flight per connection and with a pipeline of four. Each cell is its own test, named
//! `<fault>::single_server`, `<fault>::primary_and_backup`, `<fault>::single_server_pipelined`
//! or `<fault>::primary_and_backup_pipelined`, and asserts what the job did (the bytes, or the
//! exact typed failure) and what each server was asked. The pipelined cells assert the same as
//! the others: pipelining changes nothing a server or a user can see but the speed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ops::Range;
use std::time::Duration;

use fusenet::{
    CorruptReason, JobError, JobEvent, JobReport, JobWarning, MissingReason, ServerFailure,
    ServerId, Tuning,
};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const PART: usize = 100_000;

/// Two files of 9 and 4 articles. The article the per-article faults hit is the third of the
/// first file.
fn post() -> ArticleSource {
    files_source(&[("a.bin", 900_000), ("b.bin", 350_000)], PART)
}

/// Where the faulty article's bytes belong in `a.bin`.
const HOLE: Range<usize> = 2 * PART..3 * PART;

const CONNECTIONS: u16 = 3;

/// Requests in flight per connection in the pipelined cells.
const PIPELINED: u8 = 4;

struct Cell {
    farm: Farm,
    outcome: Outcome,
    /// The message-id of the faulty article.
    id: String,
}

impl Cell {
    async fn run(
        faults: impl FnOnce(&str) -> Faults,
        backup: bool,
        depth: u8,
        tuning: Tuning,
    ) -> Self {
        let source = post();
        let id = source.message_id(0, 3);
        let mut servers = vec![(faults(&id), None)];
        if backup {
            servers.push((Faults::default(), None));
        }
        let farm = Farm::start_pipelined(source, servers, CONNECTIONS, depth, tuning).await;
        let outcome = farm.run().await;
        Self { farm, outcome, id }
    }

    fn report(&self) -> &JobReport {
        self.outcome
            .0
            .as_ref()
            .unwrap_or_else(|error| panic!("the job failed: {error}"))
    }

    fn events(&self) -> &[JobEvent] {
        &self.outcome.1
    }

    fn asked(&self, server: usize) -> u64 {
        self.farm.asked(server, &self.id)
    }

    /// The segments the job reports missing, as (segment index within `a.bin`, reason).
    fn lost(&self) -> Vec<(u32, MissingReason)> {
        self.report()
            .missing
            .iter()
            .map(|missing| (missing.segment.get(), missing.reason))
            .collect()
    }

    /// Both files are the source, byte for byte.
    fn assert_whole(&self) {
        let report = self.report();
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        assert_eq!(report.unlisted_segments, 0);
        self.farm.assert_identical();
    }

    /// Everything but the faulty article is the source, byte for byte, and the report says
    /// exactly that article is missing for `reason`.
    fn assert_one_article_lost(&self, reason: MissingReason, hole_is_zero: bool) {
        assert_eq!(self.lost(), [(2, reason)]);
        let source = self.farm.source.read(0, 0..900_000).unwrap();
        let output = std::fs::read(self.farm.output("a.bin")).unwrap();
        assert_eq!(output.len(), source.len());
        assert_eq!(output[..HOLE.start], source[..HOLE.start]);
        assert_eq!(output[HOLE.end..], source[HOLE.end..]);
        if hole_is_zero {
            assert!(output[HOLE].iter().all(|&byte| byte == 0));
        }
        assert_eq!(
            sha256_file(&self.farm.output("b.bin")),
            self.farm.source.expected_sha256(1).unwrap()
        );
        let unavailable = self
            .events()
            .iter()
            .any(|event| matches!(event, JobEvent::ServerUnavailable { .. }));
        assert!(
            !unavailable,
            "a damaged article does not take a server away"
        );
    }

    /// The backup was asked for exactly the faulty article and delivered it.
    fn assert_the_backup_covered_it(&self, primary_asked: u64) {
        self.assert_whole();
        assert_eq!(self.asked(0), primary_asked, "the primary was asked for it");
        assert_eq!(self.asked(1), 1, "the backup was asked for it once");
        let others: u64 = self
            .farm
            .every_id()
            .iter()
            .filter(|id| **id != self.id)
            .map(|id| self.farm.asked(1, id))
            .sum();
        assert_eq!(others, 0, "the backup was asked for nothing else");
        assert_eq!(self.report().servers[1].articles_fetched, 1);
    }
}

macro_rules! cells {
    ($($fault:ident {
        faults: $faults:expr,
        tuning: $tuning:expr,
        single: $single:expr,
        backup: $backup:expr $(,)?
    })*) => {$(
        mod $fault {
            use super::*;

            #[tokio::test]
            async fn single_server() {
                let cell = Cell::run($faults, false, 1, $tuning).await;
                ($single)(&cell);
            }

            #[tokio::test]
            async fn primary_and_backup() {
                let cell = Cell::run($faults, true, 1, $tuning).await;
                ($backup)(&cell);
            }

            #[tokio::test]
            async fn single_server_pipelined() {
                let cell = Cell::run($faults, false, PIPELINED, $tuning).await;
                ($single)(&cell);
            }

            #[tokio::test]
            async fn primary_and_backup_pipelined() {
                let cell = Cell::run($faults, true, PIPELINED, $tuning).await;
                ($backup)(&cell);
            }
        }
    )*};
}

fn only(id: &str) -> std::collections::HashSet<String> {
    [id.to_owned()].into()
}

/// [`Tuning::quick`] with a read-idle timeout of 5 s, for every cell whose fault is not silence:
/// an answer a starved runner delays by 400 ms would otherwise be one more retry.
fn steady() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(5);
    tuning
}

/// [`Tuning::quick`]'s read-idle timeout of 400 ms, for the cell whose article goes silent.
fn short_reads() -> Tuning {
    Tuning::quick()
}

cells! {
    missing {
        faults: |id: &str| Faults { missing: only(id), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::ArticleNotFound, true);
            assert_eq!(cell.asked(0), 1, "a 430 is an answer, so it is asked once");
            assert_eq!(cell.report().servers[0].retries, 0);
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
    corrupt {
        faults: |id: &str| Faults { corrupt: only(id), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::Corrupt(CorruptReason::CrcMismatch), true);
            assert_eq!(cell.asked(0), 1, "a damaged article is not asked for again");
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
    bad_crc {
        faults: |id: &str| Faults { bad_crc: only(id), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::Corrupt(CorruptReason::CrcMismatch), false);
            assert_eq!(cell.asked(0), 1);
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
    truncate {
        faults: |id: &str| Faults { truncate: only(id), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            let lost = cell.lost();
            assert_eq!(lost.len(), 1);
            assert_eq!(lost[0].0, 2);
            assert!(
                matches!(lost[0].1, MissingReason::Corrupt(CorruptReason::SizeMismatch | CorruptReason::Truncated)),
                "{lost:?}"
            );
            assert_eq!(cell.asked(0), 1);
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
    disconnect_mid_body {
        faults: |id: &str| Faults { disconnect_mid_body: only(id), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::ServerFailed, true);
            assert_eq!(cell.asked(0), 4, "one try and three retries");
            assert_eq!(cell.report().servers[0].retries, 3);
        },
        backup: |cell: &Cell| {
            cell.assert_the_backup_covered_it(4);
            assert_eq!(cell.report().servers[0].retries, 3);
        },
    }
    stall {
        faults: |id: &str| Faults { stall: only(id), ..Faults::default() },
        tuning: short_reads(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::ServerFailed, true);
            assert_eq!(cell.asked(0), 4, "the idle timeout cuts it off, and it is retried three times");
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(4),
    }
    slow_bytes_per_sec {
        faults: |_: &str| Faults { slow_bytes_per_sec: Some(600_000), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.report().servers[0].retries, 0, "slow is not failing");
            // timing: a floor the server's own pacing sets; load only lengthens the download.
            assert!(cell.report().timings.download >= Duration::from_millis(500));
        },
        backup: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.farm.servers[1].stats().connections_opened, 0, "slow is not missing");
        },
    }
    auth_fail {
        faults: |_: &str| Faults { auth_fail: true, ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            match cell.outcome.0.as_ref().unwrap_err() {
                JobError::AllServersFailed { failures } => {
                    assert_eq!(failures.len(), 1);
                    assert_eq!(failures[0].0, ServerId::new(0));
                    assert!(matches!(failures[0].1, ServerFailure::AuthFailed(_)));
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(cell.farm.servers[0].stats().total_bodies(), 0);
        },
        backup: |cell: &Cell| {
            cell.assert_whole();
            assert!(matches!(
                cell.report().servers[0].unavailable,
                Some(ServerFailure::AuthFailed(_))
            ));
            assert_eq!(cell.farm.servers[0].stats().total_bodies(), 0);
            assert_eq!(cell.report().servers[1].articles_fetched as usize, cell.farm.every_id().len());
        },
    }
    too_many_connections_after {
        faults: |_: &str| Faults { too_many_connections_after: Some(1), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_whole();
            let limits: Vec<u16> = warnings(cell.events())
                .into_iter()
                .filter_map(|warning| match warning {
                    JobWarning::ConnectionLimit { connections, .. } => Some(connections),
                    _ => None,
                })
                .collect();
            assert!(!limits.is_empty(), "the server turned connections away");
            assert!(limits.iter().all(|&connections| connections >= 1));
            assert_eq!(cell.report().servers[0].unavailable, None);
        },
        backup: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.farm.servers[1].stats().connections_opened, 0, "the primary could serve it");
        },
    }
    transient_400_every {
        faults: |_: &str| Faults { transient_400_every: Some(4), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_whole();
            let report = cell.report();
            assert!(report.servers[0].retries >= 1);
            let asked = cell.farm.servers[0].stats().total_bodies();
            let ids = cell.farm.every_id().len() as u64;
            assert_eq!(asked, ids + u64::from(report.servers[0].retries), "each failure costs exactly one more request");
        },
        backup: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.farm.servers[1].stats().total_bodies(), 0, "retries on the primary were enough");
        },
    }
    wrong_file_size {
        faults: |id: &str| Faults { wrong_file_size: [(id.to_owned(), 5_000_000)].into(), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::Outlier, false);
            assert_eq!(cell.asked(0), 1);
            assert!(warnings(cell.events()).iter().any(|w| matches!(w, JobWarning::DisputedFileLayout { .. })));
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
    wrong_name {
        faults: |id: &str| Faults { wrong_name: [(id.to_owned(), "other.bin".to_owned())].into(), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.asked(0), 1);
            assert!(!warnings(cell.events()).iter().any(|w| matches!(w, JobWarning::DisputedFileLayout { .. })));
        },
        backup: |cell: &Cell| {
            cell.assert_whole();
            assert_eq!(cell.farm.servers[1].stats().total_bodies(), 0, "a name says nothing against an article");
        },
    }
    pad_body {
        faults: |id: &str| Faults { pad_body: [(id.to_owned(), 2_000_000)].into(), ..Faults::default() },
        tuning: steady(),
        single: |cell: &Cell| {
            cell.assert_one_article_lost(MissingReason::Corrupt(CorruptReason::TooLarge), true);
            assert_eq!(cell.asked(0), 1);
        },
        backup: |cell: &Cell| cell.assert_the_backup_covered_it(1),
    }
}
