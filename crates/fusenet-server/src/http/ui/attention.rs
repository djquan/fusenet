//! What needs attention, in one list: the System page prints it and the rail's System entry shows
//! how long it is, so a problem shows from every page.
//!
//! ```text
//!   news servers (status, engine) ─┐
//!   indexers held or key refused ──┤
//!   apps that cannot sync ─────────┼─► Notices     ─┬─► System > Needs attention
//!   unresolved failed jobs      ───┤                └─► the badge on System in the rail
//!   notifications given up ────────┤
//!   disk, proxy headers, config ───┘
//! ```

use super::Visit;
use super::history::model::{Redo, failure_text};
use crate::domain::{FailKind, JobRow, NzoId, Outcome, PauseReason, Phase, Source};
use crate::indexers::classify;
use crate::indexers::health::Hold;

/// The System page and the largest list its dismiss button may submit.
pub const FAILURE_PAGE: usize = 20;

#[derive(Debug, Clone, Default)]
pub struct Notices {
    pub rows: Vec<Notice>,
    pub failures: Vec<Failure>,
    /// Count across all pages of failed downloads, excluding other notices.
    pub total: usize,
    pub page: usize,
    pub pages: usize,
}

impl Notices {
    pub fn len(&self) -> usize {
        self.rows.len() + self.total
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Hash)]
pub struct Failure {
    pub id: NzoId,
    pub name: String,
    pub reason: &'static str,
    pub kind: FailKind,
    pub finished: i64,
    pub similar: String,
    pub history: String,
    pub activity: Option<String>,
    pub redo: Redo,
    group: Option<Cause>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Cause {
    kind: FailKind,
    scope: String,
}

impl Cause {
    fn of(job: &JobRow, kind: FailKind) -> Option<Self> {
        let scope = match kind {
            FailKind::ServerFailure => String::new(),
            FailKind::DiskFull | FailKind::Io => job.nzb()?.target.output_dir.display().to_string(),
            FailKind::FetchFailed => match &job.release {
                Some(link) => link.indexer.clone(),
                None => {
                    let Source::Url { url } = &job.source else {
                        return None;
                    };
                    reqwest::Url::parse(url).ok()?.host_str()?.to_owned()
                }
            },
            _ => return None,
        };
        Some(Self { kind, scope })
    }
}

pub struct Group<'a> {
    pub rows: Vec<&'a Failure>,
    pub cause: &'static str,
    pub label: &'static str,
    pub context: &'a str,
    pub link: &'static str,
    pub action: &'static str,
}

impl Notices {
    /// Group just the occurrences visible on this page. The first member
    /// determines the group's position. Keep Home's short list chronological.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let mut groups: Vec<Group<'_>> = Vec::new();
        for row in &self.failures {
            if row.group.is_some()
                && let Some(group) = groups.iter_mut().find(|g| g.rows[0].group == row.group)
            {
                group.rows.push(row);
                continue;
            }
            let (cause, context, link, action) = match &row.group {
                Some(c) => {
                    let (path, label) = match c.kind {
                        FailKind::ServerFailure => ("/settings/servers", "News servers"),
                        FailKind::FetchFailed => ("/settings/indexers", "Indexers"),
                        _ => ("/system/storage", "Storage"),
                    };
                    (c.kind.as_str(), c.scope.as_str(), path, label)
                }
                None => ("", "", "", ""),
            };
            groups.push(Group {
                rows: vec![row],
                cause,
                label: row.reason,
                context,
                link,
                action,
            });
        }
        groups
    }
}

/// One thing that needs attention, and where to deal with it.
#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    /// A link to the page that changes it, with its words. Empty for none.
    pub link: String,
    pub link_text: &'static str,
    /// What the link is about, for a screen reader, when two notices' links have the same words:
    /// a server's, an indexer's or an app's name. Empty for none.
    pub subject: String,
    /// Whether the notice is **Reload config**.
    pub reload: bool,
    /// Whether the notice has **Restart now**.
    pub restart: bool,
}

impl Notice {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            link: String::new(),
            link_text: "",
            subject: String::new(),
            reload: false,
            restart: false,
        }
    }

    pub fn at(text: impl Into<String>, link: String, link_text: &'static str) -> Self {
        Self {
            link,
            link_text,
            ..Self::plain(text)
        }
    }

    /// The notice with its link about `subject`.
    fn about(mut self, subject: &str) -> Self {
        subject.clone_into(&mut self.subject);
        self
    }
}

/// A chip's words as they read in a sentence: "Key refused" is "key refused".
fn lower(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Everything that needs attention now.
pub async fn notices(visit: &Visit, size: usize) -> Notices {
    let app = &visit.app;
    let snap = &visit.snap;
    let live = app.live();
    let mut notices = Vec::new();
    let servers_page = visit.at("/settings/servers");
    if !snap.settings.servers.iter().any(|server| server.enabled) {
        notices.push(Notice::at(
            "No news server is turned on, so downloads wait.",
            servers_page.clone(),
            "Add server",
        ));
    }
    if let Some(error) = live.engine_error() {
        notices.push(Notice::at(
            format!("The downloader cannot use the servers in the settings: {error}"),
            servers_page.clone(),
            "Open the servers",
        ));
    }
    for (name, problem, _) in app.server_status().failing() {
        let Some(index) = snap
            .settings
            .servers
            .iter()
            .position(|server| server.name == name)
        else {
            continue;
        };
        notices.push(
            Notice::at(
                problem.of_server(&name),
                format!("{servers_page}#server-{index}"),
                "Edit server",
            )
            .about(&name),
        );
    }
    let causes = live.restart_causes();
    if !causes.is_empty() {
        notices.push(Notice {
            restart: true,
            ..Notice::plain(causes.join(" "))
        });
    }
    let overviews = app.indexers().overview(snap).await;
    let now = app.indexers().clock().now().secs();
    for cfg in snap.settings.indexers.iter().filter(|cfg| cfg.enabled) {
        let Some(overview) = overviews.iter().find(|o| o.id == cfg.id.get()) else {
            continue;
        };
        let standing = overview.standing(cfg, now);
        if standing.look == "bad" {
            let text = match overview.hold {
                Some(Hold::Backoff { until }) => classify::failing(
                    &cfg.name,
                    overview.last_error.as_deref().unwrap_or_default(),
                    u64::try_from(until.saturating_sub(now)).unwrap_or(0),
                ),
                _ if standing.error.is_empty() => {
                    format!("{}: {}.", cfg.name, lower(standing.chip))
                }
                _ => format!("{}: {}", cfg.name, standing.error),
            };
            notices.push(
                Notice::at(
                    text,
                    visit.at(&format!("/settings/indexers#indexer-{}", cfg.id.get())),
                    "Open Indexers",
                )
                .about(&cfg.name),
            );
        }
    }
    for (name, why) in app.apps().trouble() {
        let Some(index) = snap.settings.apps.iter().position(|app| app.name == name) else {
            continue;
        };
        notices.push(
            Notice::at(
                why,
                visit.at(&format!("/settings/apps#app-{index}")),
                "Open Apps",
            )
            .about(&name),
        );
    }
    for (name, why) in crate::notify::trouble(app, snap).await {
        let destinations = &snap.settings.notify;
        let Some(index) = destinations.iter().position(|to| to.name == name) else {
            continue;
        };
        notices.push(
            Notice::at(
                format!("{name}: {why}"),
                visit.at(&format!("/settings/notifications#destination-{index}")),
                "Open Notifications",
            )
            .about(&name),
        );
    }
    if app
        .store()
        .pause_state()
        .await
        .is_ok_and(|pause| pause.has(PauseReason::Disk))
    {
        notices.push(Notice::at(
            super::hub::disk_room(snap).await.sentence(),
            visit.at("/settings/downloads#d-download_free"),
            "Edit limit",
        ));
    }
    if let Some(peer) = app.forwarded_from() {
        notices.push(Notice::at(
            format!(
                "Requests arrive with X-Forwarded-* headers from {peer}, which is not a trusted proxy, so they are ignored and links use the address the request was sent to. If {peer} is your reverse proxy, add it to trusted proxies, or set public_url."
            ),
            visit.at("/settings/security"),
            "Open trusted proxies",
        ));
    }
    if let Ok(Some(summary)) = crate::collect::maintenance::attention(app, snap).await {
        notices.push(Notice::at(
            format!("Library check · {summary}"),
            visit.at("/system/library#daily"),
            "Review files",
        ));
    }
    if app.writer().changed_on_disk().await {
        notices.push(Notice {
            reload: true,
            ..Notice::plain(
                "config.toml was changed outside fusenet, so changes made here are refused until it is read again.",
            )
        });
    }
    match app.store().unfiled(0, 2).await {
        Ok(rows) => match rows.as_slice() {
            [] => {}
            [(job, title)] => {
                let release = crate::add::name::display_release(title);
                notices.push(Notice::at(
                    format!("Unfiled · {release}"),
                    visit.at(&format!("/system/recover?job={job}")),
                    "Import manually",
                ));
            }
            _ => notices.push(Notice::at(
                "Unfiled downloads",
                visit.at("/system/recover"),
                "Review imports",
            )),
        },
        Err(error) => tracing::warn!(%error, "could not read unfiled downloads"),
    }
    let page = visit
        .params
        .get("failures")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let pending = match app.store().pending_failures(page, size).await {
        Ok(pending) => pending,
        Err(error) => {
            tracing::warn!(%error, "could not read failed downloads");
            Default::default()
        }
    };
    let watched = super::watched::of_jobs(app.series(), app.movies(), &pending.jobs).await;
    let mut failures = Vec::with_capacity(pending.jobs.len());
    for job in pending.jobs {
        let Phase::Finished(Outcome::Failed { kind, finished, .. }) = &job.phase else {
            continue;
        };
        let (name, mut similar) = failure_text(&job);
        if let Some(watch) = watched.get(&job.nzo_id) {
            super::search::compare_similar(&mut similar, watch);
        }
        let script_folder = match job.script_folder() {
            Some(path) => tokio::fs::try_exists(path).await.unwrap_or(false),
            None => false,
        };
        let group = if matches!(
            job.phase,
            Phase::Finished(Outcome::Failed {
                journal_untrusted: false,
                ..
            })
        ) {
            Cause::of(&job, *kind)
        } else {
            None
        };
        failures.push(Failure {
            group,
            reason: kind.headline(),
            kind: *kind,
            history: super::history::job_link(&job.nzo_id),
            activity: watched
                .get(&job.nzo_id)
                .map(super::watched::Watched::activity),
            id: job.nzo_id,
            name,
            finished: finished.secs(),
            similar,
            redo: Redo::for_failure(*kind, script_folder),
        });
    }
    Notices {
        rows: notices,
        failures,
        total: pending.total,
        page: pending.page,
        pages: pending.total.div_ceil(size.max(1)),
    }
}

/// Navigation needs only the count, never the job rows.
pub async fn count(visit: &Visit) -> usize {
    notices(visit, 0).await.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chip_reads_in_a_sentence_with_a_small_first_letter() {
        assert_eq!(lower("Key refused"), "key refused");
        assert_eq!(lower("Test failed"), "test failed");
        assert_eq!(lower(""), "");
    }
}
