//! A manual sample of the articles of one failed download. Only the counts go to the page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet::nzb::{FileKind, Nzb};
use fusenet::{Engine, JobId};
use tokio::task::JoinSet;

use crate::app::AppState;
use crate::domain::{FailKind, LiveStage, NzoId, Outcome, Phase};
use crate::http::reply;
use crate::server_status::{Probe, locks_out, problem_of};

pub(super) fn content(outcome: &Outcome) -> Option<JobId> {
    match outcome {
        Outcome::Failed {
            kind:
                FailKind::Incomplete
                | FailKind::Damaged
                | FailKind::Unrepairable
                | FailKind::ServerFailure,
            nzb: Some(nzb),
            ..
        } => Some(nzb.content),
        _ => None,
    }
}

/// Select evenly spaced segments across the payload, including its first and last.
/// Skip recovery files and avoid collecting every id of a large post.
fn select(nzb: &Nzb) -> Vec<String> {
    let payload = || {
        nzb.files
            .iter()
            .filter(|file| !matches!(file.kind, FileKind::Par2Index | FileKind::Par2Volume { .. }))
    };
    let total: usize = payload().map(|file| file.segments.len()).sum();
    let count = total.min(Engine::SAMPLE_LIMIT);
    let mut ids = Vec::with_capacity(count);
    let mut index = 0;
    let mut start = 0;
    for file in payload() {
        let end = start + file.segments.len();
        while index < count {
            let at = index * (total - 1) / (count - 1).max(1);
            if at >= end {
                break;
            }
            if let Some(segment) = file.segments.get(at - start) {
                let id = segment.message_id.as_str();
                if !ids.iter().any(|seen| seen == id) {
                    ids.push(id.to_owned());
                }
            }
            index += 1;
        }
        start = end;
    }
    ids
}

#[derive(Debug, Default, serde::Serialize, PartialEq, Eq)]
struct Counts {
    sampled: usize,
    available: usize,
    missing: usize,
    unknown: usize,
}

/// A single yes is conclusive. A no requires an answer from every enabled provider,
/// including those we skipped after a refused login.
fn counts(sampled: usize, enabled: usize, replies: &[Vec<bool>]) -> Counts {
    let mut result = Counts {
        sampled,
        ..Counts::default()
    };
    for i in 0..sampled {
        if replies.iter().any(|r| r.get(i) == Some(&true)) {
            result.available += 1;
        } else if enabled > 0
            && replies.len() == enabled
            && replies.iter().all(|r| r.get(i) == Some(&false))
        {
            result.missing += 1;
        } else {
            result.unknown += 1;
        }
    }
    result
}

fn downloading(app: &AppState) -> bool {
    app.dispatcher().board().view().jobs.iter().any(|job| {
        matches!(
            job.stage,
            LiveStage::Submitted | LiveStage::Downloading | LiveStage::Fetching
        )
    })
}

pub(super) async fn check(app: &AppState, id: &NzoId) -> Response<Body> {
    let missing = || reply::empty(StatusCode::NOT_FOUND);
    let Some(permit) = app.try_sample() else {
        return reply::empty(StatusCode::TOO_MANY_REQUESTS);
    };
    let content = match app.store().job(id).await {
        Ok(Some(row)) => match &row.phase {
            Phase::Finished(outcome) => content(outcome),
            _ => None,
        },
        Ok(None) => None,
        Err(error) => return super::failed(&error),
    };
    let Some(content) = content else {
        return missing();
    };
    if downloading(app) {
        return reply::empty(StatusCode::CONFLICT);
    }
    let path = app.store().nzb_path(&content);
    // Keep the permit while parsing even if the HTTP client goes away.
    let read = tokio::task::spawn_blocking(move || {
        let bytes = crate::store::read_nzb(&path, content).ok()?;
        let nzb = fusenet::nzb::parse(&bytes).ok()?;
        Some((permit, Arc::new(select(&nzb))))
    })
    .await;
    let Ok(Some((_permit, ids))) = read else {
        return missing();
    };
    if ids.is_empty() {
        return reply::empty(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let Some(engine) = app.live().engine().get() else {
        return reply::empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    let status = app.server_status();
    let (enabled, targets) = status.sample_targets();
    let mut replies = Vec::new();
    let mut servers = targets.into_iter();
    let mut pending = JoinSet::new();
    let mut changes = app.dispatcher().board().subscribe();
    let deadline = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(deadline);
    loop {
        if downloading(app) {
            // Keep partial evidence. Without any, explain the interruption
            // just as we would for a check started during a download.
            if replies.iter().all(Vec::is_empty) {
                return reply::empty(StatusCode::CONFLICT);
            }
            break;
        }
        while pending.len() < crate::http::sab::server_test::AT_ONCE {
            let Some(server) = servers.next() else { break };
            let ids = Arc::clone(&ids);
            let engine = engine.clone();
            let status = status.clone();
            pending.spawn(async move {
                let start = Instant::now();
                let result = engine.check_availability(&server.config, &ids).await.ok()?;
                if let Some(failure) = result.failure.filter(locks_out) {
                    status.record(
                        &server.name,
                        server.login,
                        Probe::Failed(problem_of(&failure, &server.target(), start.elapsed())),
                    );
                }
                Some(result.answers)
            });
        }
        tokio::select! {
            _ = &mut deadline => break,
            event = changes.recv() => {
                if event.is_err() { break; }
            }
            answer = pending.join_next() => match answer {
                Some(Ok(Some(answers))) => replies.push(answers),
                Some(_) => {}
                None => break,
            },
        }
    }
    reply::json(
        StatusCode::OK,
        &serde_json::json!(counts(ids.len(), enabled, &replies)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_reply_is_evidence_only_for_the_articles_it_names() {
        let answers = [vec![true, false, false], vec![false, false]];
        assert_eq!(
            counts(3, 2, &answers),
            Counts {
                sampled: 3,
                available: 1,
                missing: 1,
                unknown: 1
            }
        );
        let refused = counts(3, 3, &answers);
        assert_eq!(
            (refused.available, refused.missing, refused.unknown),
            (1, 0, 2)
        );
        assert_eq!(counts(3, 0, &[]).unknown, 3);
        assert_eq!(
            counts(2, 2, &[vec![true, false], vec![false, true]]).available,
            2
        );
    }

    fn file(name: &str, ids: std::ops::Range<usize>) -> String {
        let segments = ids
            .enumerate()
            .map(|(i, id)| {
                format!(
                    r#"<segment bytes="100" number="{}">{id}@test</segment>"#,
                    i + 1
                )
            })
            .collect::<String>();
        format!(
            r#"<file poster="p" date="0" subject="&quot;{name}&quot; yEnc"><groups><group>a.b</group></groups><segments>{segments}</segments></file>"#
        )
    }

    #[test]
    fn sampling_spans_the_payload_once_and_leaves_out_recovery_articles() {
        let files = [
            file("a.bin", 0..11),
            file("a.par2", 70..71),
            file("a.vol01+03.par2", 71..74),
            file("b.bin", 11..23),
        ];
        let parse = |files: &[String]| {
            fusenet::nzb::parse(format!("<nzb>{}</nzb>", files.concat()).as_bytes()).unwrap()
        };
        assert_eq!(
            select(&parse(&files)),
            (0..23)
                .step_by(2)
                .map(|n| format!("{n}@test"))
                .collect::<Vec<_>>()
        );
        assert!(select(&parse(&files[1..3])).is_empty());
        assert_eq!(
            select(&parse(&[file("a", 1..2), file("b", 1..2)])),
            ["1@test"]
        );
        assert_eq!(select(&parse(&[file("a", 1..2)])), ["1@test"]);
    }
}
