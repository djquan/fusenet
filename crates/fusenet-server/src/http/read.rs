//! The store reads behind `mode=queue` and `mode=history`: what each answer needs of the rows,
//! read as the answer's pure function takes them. The handler calls these with the live store,
//! and the conformance tests call the same functions with a store they filled.

use super::sab::{
    self, Facts, HistoryRequest, HistoryView, LiveProgress, QueueQuery, QueueView, SabAnswer,
    Totals,
};
use crate::domain::{CategoryName, JobRow, NzoId, PhaseKind, Timestamp};
use crate::store::{HistoryQuery, Store, StoreError};

/// The answer to `mode=queue`: every job that is not finished, filtered and paged by `query`.
pub async fn queue(
    store: &Store,
    facts: &Facts<'_>,
    query: &QueueQuery,
    live: &LiveProgress,
) -> Result<SabAnswer, StoreError> {
    let stages = [
        PhaseKind::Grabbing,
        PhaseKind::Waiting,
        PhaseKind::Held,
        PhaseKind::Active,
    ];
    let rows = store.jobs_in(&stages).await?;
    Ok(sab::queue::answer(
        facts,
        query,
        &QueueView {
            rows: &rows,
            live,
            now: Timestamp::now(),
        },
    ))
}

/// The answer to `mode=history`: a page of finished jobs, and the jobs in post-processing.
pub async fn history(
    store: &Store,
    facts: &Facts<'_>,
    request: &HistoryRequest,
    live: &LiveProgress,
) -> Result<SabAnswer, StoreError> {
    let counter = store.history_counter().await?;
    let answer = |page: &[JobRow], total: u64, active: &[JobRow]| {
        sab::history::answer(
            facts,
            request,
            &HistoryView {
                page,
                total,
                active,
                live,
                counter,
                now: Timestamp::now(),
                totals: Totals::default(),
            },
        )
    };
    if request.last_history_update == Some(counter) {
        return Ok(answer(&[], 0, &[]));
    }
    let ids: Vec<NzoId> = request
        .nzo_ids
        .iter()
        .filter_map(|id| NzoId::parse(id))
        .collect();
    let categories: Vec<CategoryName> = request
        .categories
        .iter()
        .filter_map(|name| CategoryName::new(name).ok())
        .collect();
    // A filter whose names cannot be any job's matches nothing, and must not become no filter.
    let nothing_can_match = (!request.nzo_ids.is_empty() && ids.is_empty())
        || (!request.categories.is_empty() && categories.is_empty());
    if nothing_can_match {
        return Ok(answer(&[], 0, &[]));
    }
    let page = store
        .history(HistoryQuery {
            start: request.start,
            limit: request.limit,
            search: request.search.clone(),
            categories,
            nzo_ids: ids,
            failed_only: request.failed_only,
            archived: request.archive,
        })
        .await?;
    let active = store.jobs_in(&[PhaseKind::Active]).await?;
    Ok(answer(&page.jobs, page.total, &active))
}
