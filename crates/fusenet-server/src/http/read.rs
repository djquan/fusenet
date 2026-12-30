//! The store reads behind `mode=queue` and `mode=history`: what each answer needs of the rows,
//! read as the answer's pure function takes them. The handler calls these with the live store,
//! and the conformance tests call the same functions with a store they filled.

use std::io;

use fusenet::JobId;
use fusenet::nzb::NzbFile;

use super::measure;
use super::sab::{
    self, Facts, HistoryRequest, HistoryView, LiveProgress, QueueQuery, QueueView, SabAnswer,
    Totals,
};
use crate::add::Parses;
use crate::domain::stats::Calendar;
use crate::domain::{CategoryName, JobRow, NzoId, Phase, PhaseKind, QueueState, Timestamp};
use crate::store::{HistoryQuery, Store, StoreError, WARNING_KEEP};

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
    let now = Timestamp::now();
    let sizes = store.server_sums(Calendar::of(now)).await?;
    let totals = Totals {
        total: sizes.total,
        month: sizes.month,
        week: sizes.week,
        day: sizes.day,
    };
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
                now,
                totals,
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
            words: Vec::new(),
            categories,
            nzo_ids: ids,
            failed_only: request.failed_only,
            failure: None,
            completed_only: false,
            archived: request.archive,
        })
        .await?;
    Ok(answer(&page.jobs, page.total, &page.active))
}

/// The content of the NZB that a job on the queue lists its files from. A job the server is
/// moving is in history, and one that is fetching its NZB has none, as `NzbQueue.get_nzo` finds
/// neither of them in SABnzbd.
fn listed_from(row: &JobRow) -> Option<JobId> {
    match &row.phase {
        Phase::Queued {
            nzb,
            state: QueueState::Waiting | QueueState::Held(_) | QueueState::Active { post: None },
        } => Some(nzb.content),
        _ => None,
    }
}

/// The files of the NZB of the job `id` and its digest, parsed in one of the two places `parses`
/// gives. A job that is not on the queue, an NZB file that is gone and one that does not parse
/// (which only a file changed behind the server's back can be) have none.
async fn files_of(
    store: &Store,
    parses: &Parses,
    id: &NzoId,
) -> Result<Option<(JobId, Vec<NzbFile>)>, StoreError> {
    let Some(content) = store.job(id).await?.as_ref().and_then(listed_from) else {
        return Ok(None);
    };
    let path = store.nzb_path(&content);
    let parsed = parses
        .run(move || -> Result<Vec<NzbFile>, String> {
            match crate::store::read_nzb(&path, content) {
                Ok(bytes) => fusenet::nzb::parse(&bytes)
                    .map(|nzb| nzb.files)
                    .map_err(|error| error.to_string()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(error.to_string()),
            }
        })
        .await;
    Ok(match parsed {
        Some(Ok(files)) => Some((content, files)),
        Some(Err(error)) => {
            tracing::warn!(%error, job = %id, "the NZB of a job could not be read for its files");
            None
        }
        None => None,
    })
}

/// The answer to `mode=get_files`: the files of the job's stored NZB.
pub async fn files(
    store: &Store,
    parses: &Parses,
    id: &NzoId,
    now: Timestamp,
) -> Result<SabAnswer, StoreError> {
    Ok(match files_of(store, parses, id).await? {
        Some((content, files)) => sab::files::answer(&content, &files, now),
        None => sab::files::none(),
    })
}

/// The ids `get_files` gives the files of the job `id`, in the NZB's order, or none for a job it
/// lists no files of.
pub async fn file_ids(
    store: &Store,
    parses: &Parses,
    id: &NzoId,
) -> Result<Vec<String>, StoreError> {
    Ok(files_of(store, parses, id)
        .await?
        .map(|(content, files)| {
            (0..files.len())
                .map(|index| sab::files::nzf_id(&content, index))
                .collect()
        })
        .unwrap_or_default())
}

/// The answer to `mode=warnings`: every warning the store keeps, oldest first.
pub async fn warnings(store: &Store) -> Result<SabAnswer, StoreError> {
    let kept = u32::try_from(WARNING_KEEP).unwrap_or(u32::MAX);
    let rows = store.recent_warnings(kept).await?;
    let list: Vec<_> = rows.into_iter().map(measure::warning).collect();
    Ok(sab::info::warnings(&list))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use fusenet_config::Settings;
    use serde_json::Value;

    use super::*;
    use crate::domain::{Completion, PostInput, Pp, Priority, Report, Source, Target};
    use crate::http::body::Params;
    use crate::http::sab::{DiskSpace, SabParams, StatusInput};
    use crate::store::testing::TempDir;
    use crate::store::{DataDirLock, NewJob};

    /// A job in its server step, as `begin_moving` leaves it.
    async fn moving(store: &Store) -> NzoId {
        let id = NzoId::parse("SABnzbd_nzo_handoff1").unwrap();
        let nzb = store.stage(b"<nzb>handoff</nzb>".to_vec()).await.unwrap();
        store
            .add_job(NewJob {
                nzo_id: id.clone(),
                name: "Some.Movie.2020".into(),
                category: CategoryName::new("movies").unwrap(),
                priority: Priority::Normal,
                pp: Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                source: Source::Upload {
                    file_name: "Some.Movie.2020.nzb".into(),
                },
                target: Target {
                    output_dir: "/data/complete/movies".into(),
                    folder: "Some.Movie.2020".into(),
                },
                bytes_total: 1_000,
                files_total: 1,
                added: Timestamp::from_secs(1_800_000_000),
                nzb,
                dupes: fusenet_config::NoDupes::Off,
            })
            .await
            .unwrap();
        store.submit(&id, Timestamp::now()).await.unwrap();
        store.begin_moving(&id, PostInput::default()).await.unwrap();
        id
    }

    /// The history answer to `query`, as JSON.
    pub(crate) async fn history_of(store: &Store, query: &str, live: &LiveProgress) -> Value {
        let settings = Settings::parse("").unwrap();
        let status = StatusInput {
            scheduled_rate: None,
            uptime: Duration::ZERO,
            pid: 1,
            paused: false,
            pause_left: None,
            download_disk: DiskSpace { free: 1, total: 1 },
            complete_disk: DiskSpace { free: 1, total: 1 },
            warnings: Vec::new(),
            folders: Vec::new(),
            server_errors: Default::default(),
        };
        let facts = Facts {
            settings: &settings,
            api_key: "",
            nzb_key: "",
            password_set: false,
            work_dir: Path::new("/data/incomplete"),
            complete_dir: Path::new("/data/complete"),
            data_dir: Path::new("/data"),
            config_file: Path::new("/data/config.toml"),
            status: &status,
        };
        let params = Params::from_query(Some(query));
        let request = HistoryRequest::parse(&SabParams::new(&params));
        let answer = history(store, &facts, &request, live).await.unwrap();
        serde_json::from_slice(answer.body()).unwrap()
    }

    /// Sonarr reads the queue and then the history. A job in its server step is in history only,
    /// so once the queue has left it out, the history must have it, as moving or as completed,
    /// whenever the step ends. The step ends here after each read the history answer makes in
    /// turn, until it ends after the last.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_that_completes_while_the_history_is_read_is_in_that_answer() {
        for landing in 1.. {
            let dir = TempDir::new("history-handoff");
            let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
            let id = moving(&store).await;

            let (reached, mut reads) = tokio::sync::mpsc::unbounded_channel();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            store.after_each_read(move || {
                let _ = reached.send(());
                let _ = wait.recv();
            });
            let mut reading = tokio::spawn({
                let store = store.clone();
                // What Sonarr, Radarr and Lidarr ask for (`Sabnzbd.GetItems`).
                let query = "start=0&limit=60&category=movies";
                async move { history_of(&store, query, &LiveProgress::default()).await }
            });
            let (mut read, mut completed) = (0, false);
            let answer = loop {
                tokio::select! {
                    answer = &mut reading => break answer.unwrap(),
                    Some(()) = reads.recv() => {
                        read += 1;
                        if read == landing {
                            store
                                .complete(&id, Completion {
                                    storage: PathBuf::from("/data/complete/movies/Some.Movie.2020"),
                                    finished: Timestamp::now(),
                                    report: Report::default(),
                                })
                                .await
                                .unwrap();
                            completed = true;
                        }
                        go.send(()).unwrap();
                    }
                }
            };

            let slots = answer["history"]["slots"].as_array().unwrap();
            let statuses: Vec<&str> = slots
                .iter()
                .filter(|slot| slot["nzo_id"] == id.as_str())
                .map(|slot| slot["status"].as_str().unwrap())
                .collect();
            assert!(
                statuses == ["Moving"] || statuses == ["Completed"],
                "the step ended after read {landing} of the history answer, which showed the job \
                 {statuses:?}: {answer}"
            );
            store.shutdown().await.unwrap();
            if !completed {
                break;
            }
        }
    }
}
