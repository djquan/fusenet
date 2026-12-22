//! What needs attention, in one list: the System page prints it and the rail's System entry shows
//! how long it is, so a problem shows from every page.
//!
//! ```text
//!   news servers (status, engine) ─┐
//!   indexers held or key refused ──┤
//!   apps that cannot sync ─────────┼─► Vec<Notice> ─┬─► System > Needs attention
//!   failed jobs of the last day ───┤                └─► the badge on System in the rail
//!   notifications given up ────────┤
//!   disk, proxy headers, config ───┘
//! ```

use super::Visit;
use crate::domain::{PauseReason, Timestamp};
use crate::indexers::classify;
use crate::indexers::health::Hold;

/// How far back a failed job still counts.
const FAILED_FOR: i64 = 24 * 3600;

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
pub async fn notices(visit: &Visit) -> Vec<Notice> {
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
    if let Some(failed) = failed_jobs(visit).await {
        notices.push(Notice::at(
            failed,
            visit.at("/history?failed=1"),
            "Open History",
        ));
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
    if app.writer().changed_on_disk().await {
        notices.push(Notice {
            reload: true,
            ..Notice::plain(
                "config.toml was changed outside fusenet, so changes made here are refused until it is read again.",
            )
        });
    }
    notices
}

/// "3 jobs failed in the last 24 hours", when some did that the History page has not shown since:
/// a failure counts until History is opened (cross-07). "1 more job" when some of the day's
/// failures were shown already.
async fn failed_jobs(visit: &Visit) -> Option<String> {
    let failed = visit.app.store().failed_since(failed_from()).await.ok()?;
    let more = if failed.unseen < failed.total {
        " more"
    } else {
        ""
    };
    match failed.unseen {
        0 => None,
        1 => Some(format!("1{more} job failed in the last 24 hours.")),
        n => Some(format!("{n}{more} jobs failed in the last 24 hours.")),
    }
}

/// Since when a failed job counts.
pub fn failed_from() -> Timestamp {
    Timestamp::from_secs(Timestamp::now().secs() - FAILED_FOR)
}

/// How many things need attention, for the rail.
pub async fn count(visit: &Visit) -> usize {
    notices(visit).await.len()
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
