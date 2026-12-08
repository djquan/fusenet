//! The download proxy, `GET /{id}/download` (HP7 of `docs/web-server/plan.md`): a link from a
//! feed becomes the NZB, fetched with the indexer's key that no app ever sees, checked, kept in
//! `nzb/` for a day so that a replayed link costs the indexer nothing, and handed back as it
//! came.
//!
//! The order of the checks is the plan's table. A link whose MAC does not verify is a 404 before
//! the key is looked at. One whose MAC verifies and whose key is wrong is 410, because the link
//! provably was ours and has been revoked, and Sonarr drops one release on a 410 where a 401
//! would back its whole indexer off.
//!
//! The same fetch serves `POST /api/v1/search`: [`Indexers::take`] gives the parsed NZB of a
//! release to the add path, with the same limits, backoff, `nzb/` copy and `grab` row.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fusenet::JobId;
use fusenet_config::{DownloadMode, Indexer};
use fusenet_newznab::{ApiError, ReadError, read_feed};

use super::answer::{Answer, Who};
use super::classify::{Failure, Verdict, Why};
use super::run::{Asked, Counted, Outcome, View};
use super::scrub::{content_disposition, reveal};
use super::token;
use super::{Indexers, lock};
use crate::add::Intake;
use crate::domain::GrabOrigin;
use crate::http::key::{KeyLevel, Presented};
use crate::outbound::BodyCap;
use crate::settings::Snapshot;
use crate::store::{GrabRecord, NZB_KEEP_SECS, ReleaseRow};

/// How long the indexer has to send an NZB, in seconds.
const GRAB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The largest body that is looked at for an error document: the document is a few hundred bytes.
const ERROR_DOCUMENT_MAX: usize = 64 * 1024;

/// What a download request is made of.
pub struct DownloadCall<'a> {
    /// The settings the request is judged by.
    pub snap: &'a Snapshot,
    /// The indexer in the path.
    pub id: u16,
    /// The `link` parameter, the token.
    pub link: Option<&'a str>,
    /// What key the request showed.
    pub presented: Presented,
    /// Who asked.
    pub who: Who,
}

fn api_error(status: u16, error: ApiError) -> Answer {
    Answer::api_error(status, &error)
}

/// Who a grab is for and which door it came through, for the rows it writes.
struct Asker<'a> {
    who: &'a Who,
    origin: GrabOrigin,
}

/// The NZB of a release: fetched now and parsed, or the copy `nzb/` kept.
enum Obtained {
    Fresh(Intake),
    Kept(Vec<u8>),
}

fn indexer_disabled() -> Failure {
    Failure {
        status: 410,
        error: ApiError::new(
            fusenet_newznab::code::API_DISABLED,
            "The indexer is disabled",
        ),
        retry_after: None,
        why: Why::Off,
    }
}

/// Whether `release` was listed by the indexer at the url it has now. A grab puts the indexer's
/// key into the release's upstream URL, so a release listed before the indexer was pointed
/// somewhere else, or before fusenet kept the url, is not grabbed: the new key would go to the old
/// address.
fn listed_here(release: &ReleaseRow, cfg: &Indexer) -> bool {
    release.indexer_url.as_deref() == Some(cfg.url.as_str())
}

/// The failure of a grab of a release that was not listed at its indexer's address: listed at
/// another, or before fusenet kept the address.
fn moved(release: &ReleaseRow) -> Failure {
    let text = match release.indexer_url {
        Some(_) => "The indexer's address changed since this release was listed. Search again.",
        None => "This release was listed before fusenet kept its indexer's address. Search again.",
    };
    Failure {
        status: 410,
        error: ApiError::no_such_item(),
        retry_after: None,
        why: Why::Failed(text.to_owned()),
    }
}

/// The failure of a parse that never ran: the server is stopping.
fn not_parsed() -> Failure {
    Failure::of(
        Verdict::Unavailable,
        None,
        Why::Failed("fusenet could not read the NZB. Its log says why.".to_owned()),
    )
}

impl Indexers {
    /// Answers a download.
    pub async fn download(&self, call: DownloadCall<'_>) -> Answer {
        let Some(link) = call.link.filter(|link| !link.is_empty()) else {
            return match call.presented.level() {
                Some(KeyLevel::Full | KeyLevel::Feed) => api_error(404, ApiError::no_such_item()),
                _ => api_error(401, ApiError::incorrect_credentials()),
            };
        };
        let Ok(token) = token::verify(&self.inner.secret, call.id, link) else {
            return api_error(404, ApiError::no_such_item());
        };
        let release = match i64::try_from(token.release) {
            Ok(id) => self
                .inner
                .store
                .release_by_id(id)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "could not read a release");
                    None
                }),
            Err(_) => None,
        };
        if release
            .as_ref()
            .is_some_and(|row| row.indexer_id != call.id)
        {
            return api_error(404, ApiError::no_such_item());
        }
        match call.presented {
            Presented::Nothing => return api_error(401, ApiError::incorrect_credentials()),
            Presented::Wrong | Presented::Key(KeyLevel::Nzb) => {
                return api_error(410, ApiError::no_such_item());
            }
            Presented::Key(KeyLevel::Full | KeyLevel::Feed) => {}
        }
        let Some(release) = release.filter(|_| !token.expired(self.now())) else {
            return api_error(410, ApiError::no_such_item());
        };
        let Some((cfg, key)) = call.snap.indexer(call.id).filter(|(cfg, _)| cfg.enabled) else {
            return Answer::failure(&indexer_disabled());
        };
        if !listed_here(&release, cfg) {
            return api_error(410, ApiError::no_such_item());
        }
        let view = View { cfg, key };
        self.ready(&view).await;
        let asker = Asker {
            who: &call.who,
            origin: GrabOrigin::NewznabLink,
        };
        if cfg.download == DownloadMode::Redirect {
            if let Err(failure) = self
                .blocked(&view)
                .and_then(|()| self.reserve(&view, Counted::Grab))
            {
                return Answer::failure(&failure);
            }
            let url = reveal(&release.upstream_url, key.unwrap_or(""));
            self.keep(&release, &asker, None, None, false, None).await;
            return Answer::redirect(url);
        }
        match self.obtain(&view, &release, &asker).await {
            Ok(Obtained::Fresh(intake)) => {
                Answer::nzb(intake.bytes, content_disposition(&release.title))
            }
            Ok(Obtained::Kept(bytes)) => Answer::nzb(bytes, content_disposition(&release.title)),
            Err(failure) => Answer::failure(&failure),
        }
    }

    /// The parsed NZB of `release`, for a grab that adds it as a job at once: the copy of the last
    /// day if `nzb/` has one, else the indexer's, through its backoff and its grab limit. The
    /// indexer's `download = redirect` does not apply, because the NZB is needed here.
    pub async fn take(
        &self,
        snap: &Snapshot,
        release: &ReleaseRow,
        who: &Who,
        origin: GrabOrigin,
    ) -> Result<Intake, Failure> {
        let Some((cfg, key)) = snap
            .indexer(release.indexer_id)
            .filter(|(cfg, _)| cfg.enabled)
        else {
            return Err(indexer_disabled());
        };
        if !listed_here(release, cfg) {
            return Err(moved(release));
        }
        let view = View { cfg, key };
        self.ready(&view).await;
        match self.obtain(&view, release, &Asker { who, origin }).await? {
            Obtained::Fresh(intake) => Ok(intake),
            Obtained::Kept(bytes) => {
                match self.inner.parses.run(move || Intake::from_vec(bytes)).await {
                    Some(Ok(intake)) => Ok(intake),
                    Some(Err(error)) => Err(no_nzb(
                        &self.shown(&format!("the copy of the NZB on disk is no NZB: {error}")),
                        "The copy of the NZB that fusenet kept is damaged.",
                    )),
                    None => Err(not_parsed()),
                }
            }
        }
    }

    /// The NZB of a release, with the checks of HP7 in their order: the copy from the last day,
    /// then the backoff and the grab limit, then the indexer. One grab of a release does this at
    /// a time, and reads the row again once its turn comes, so a grab that waited for a fetch is
    /// served that fetch's copy. A row that a search at a new address moved while the grab
    /// waited is refused, as the first read would have been.
    async fn obtain(
        &self,
        view: &View<'_>,
        release: &ReleaseRow,
        asker: &Asker<'_>,
    ) -> Result<Obtained, Failure> {
        let slot = Slot::take(&self.inner.obtaining, release.id);
        let _turn = slot.turn.lock().await;
        let fresh = self
            .inner
            .store
            .release_by_id(release.id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read a release");
                None
            });
        let release = fresh.as_ref().unwrap_or(release);
        if !listed_here(release, view.cfg) {
            return Err(moved(release));
        }
        if let Some(bytes) = self.repeat(release).await {
            self.keep(release, asker, None, release.content, true, None)
                .await;
            return Ok(Obtained::Kept(bytes));
        }
        self.blocked(view)
            .and_then(|()| self.reserve(view, Counted::Grab))?;
        let url = reveal(&release.upstream_url, view.key.unwrap_or(""));
        self.proxy(view, release, asker, &url).await
    }

    /// The NZB served for this release in the last day, if `nzb/` still holds it whole.
    async fn repeat(&self, release: &ReleaseRow) -> Option<Vec<u8>> {
        let (content, at) = release.content.zip(release.content_at)?;
        if self.now().secs() - at.secs() >= NZB_KEEP_SECS {
            return None;
        }
        let path = self.inner.store.nzb_path(&content);
        tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(path).ok()?;
            (JobId::from_nzb_bytes(&bytes) == content).then_some(bytes)
        })
        .await
        .ok()
        .flatten()
    }

    /// Fetches the NZB, checks it, keeps it in `nzb/` and writes the grab down.
    async fn proxy(
        &self,
        view: &View<'_>,
        release: &ReleaseRow,
        asker: &Asker<'_>,
        url: &str,
    ) -> Result<Obtained, Failure> {
        let fetched = self.fetch(view, url, BodyCap::Nzb, GRAB_TIMEOUT).await;
        let looked = self.judge(&fetched, Asked::Grab, |body| {
            if body.len() <= ERROR_DOCUMENT_MAX
                && let Err(error @ ReadError::Api(_)) = read_feed(body)
            {
                return Err(error);
            }
            Ok(())
        });
        if let Err(judged) = looked {
            let failure = self.failed(view, &judged, Asked::Grab).await;
            self.keep(
                release,
                asker,
                Some(fetched.millis),
                None,
                false,
                Some(judged.text),
            )
            .await;
            return Err(failure);
        }
        let Ok(reply) = fetched.reply else {
            return Err(not_parsed());
        };
        self.settle(view, Outcome::Good, None).await;
        let body = reply.body;
        let intake = match self.inner.parses.run(move || Intake::from_vec(body)).await {
            Some(Ok(intake)) => intake,
            Some(Err(error)) => {
                let text = self.shown(&format!("the indexer sent no NZB: {error}"));
                self.keep(
                    release,
                    asker,
                    Some(fetched.millis),
                    None,
                    false,
                    Some(text.clone()),
                )
                .await;
                return Err(no_nzb(
                    &text,
                    "The indexer sent something that is not an NZB.",
                ));
            }
            None => return Err(not_parsed()),
        };
        let staged = match self.inner.store.stage(intake.bytes.clone()).await {
            Ok(staged) => staged,
            Err(error) => {
                tracing::warn!(%error, "could not stage a fetched NZB");
                return Err(Failure {
                    status: 500,
                    error: ApiError::new(
                        fusenet_newznab::code::UNKNOWN,
                        "fusenet could not keep the NZB",
                    ),
                    why: Why::Failed(
                        "fusenet could not keep the NZB. Its log says why.".to_owned(),
                    ),
                    retry_after: None,
                });
            }
        };
        let content = staged.content();
        let record = GrabRecord {
            release_id: release.id,
            indexer_id: view.id(),
            origin: asker.origin,
            user_agent: asker.who.user_agent.clone(),
            staged: Some(staged),
            content: Some(content),
            from_cache: false,
            error: None,
            at: self.now(),
            millis: Some(fetched.millis),
            host: asker.who.host.clone(),
            reached_indexer: true,
        };
        if let Err(error) = self.inner.store.record_grab(record).await {
            tracing::warn!(%error, "could not record a grab");
        }
        Ok(Obtained::Fresh(intake))
    }

    /// Writes a grab that did not fetch an NZB now: a repeat from `nzb/` (with its `content`), a
    /// redirect, or a failure.
    async fn keep(
        &self,
        release: &ReleaseRow,
        asker: &Asker<'_>,
        millis: Option<u64>,
        content: Option<JobId>,
        from_cache: bool,
        error: Option<String>,
    ) {
        let record = GrabRecord {
            release_id: release.id,
            indexer_id: release.indexer_id,
            origin: asker.origin,
            user_agent: asker.who.user_agent.clone(),
            staged: None,
            content,
            from_cache,
            error,
            at: self.now(),
            millis,
            host: asker.who.host.clone(),
            reached_indexer: !from_cache,
        };
        if let Err(error) = self.inner.store.record_grab(record).await {
            tracing::warn!(%error, "could not record a grab");
        }
    }
}

/// The releases whose NZB is being obtained, each with how many grabs hold its turn.
pub(super) type Obtaining = Mutex<HashMap<i64, Place>>;

/// A release being obtained: the grabs that hold its slot, and the turn they take one at a time.
#[derive(Default)]
pub(super) struct Place {
    holders: usize,
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// A release's place in `obtaining`, which it leaves when its last holder drops it, so the map
/// holds only the releases being obtained.
struct Slot<'a> {
    map: &'a Obtaining,
    release: i64,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl<'a> Slot<'a> {
    fn take(map: &'a Obtaining, release: i64) -> Self {
        let mut places = lock(map);
        let place = places.entry(release).or_default();
        place.holders += 1;
        let turn = Arc::clone(&place.turn);
        Self { map, release, turn }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut map = lock(self.map);
        if let Some(place) = map.get_mut(&self.release) {
            place.holders -= 1;
            if place.holders == 0 {
                map.remove(&self.release);
            }
        }
    }
}

/// What the app is told when the indexer sent something that is no NZB, and what the web UI says.
fn no_nzb(text: &str, plain: &str) -> Failure {
    Failure {
        status: 404,
        error: ApiError::new(fusenet_newznab::code::NO_SUCH_ITEM, text),
        retry_after: None,
        why: Why::Failed(plain.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_releases_slot_is_shared_while_held_and_leaves_with_its_last_holder() {
        let map = Mutex::default();
        let first = Slot::take(&map, 7);
        let second = Slot::take(&map, 7);
        assert!(Arc::ptr_eq(&first.turn, &second.turn));
        drop(first);
        assert_eq!(lock(&map).len(), 1);
        drop(second);
        assert!(lock(&map).is_empty());
    }

    #[test]
    fn two_holders_that_leave_at_once_leave_no_place_behind() {
        let map = Mutex::default();
        for round in 0..20_000 {
            let first = Slot::take(&map, 7);
            let second = Slot::take(&map, 7);
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    drop(first);
                });
                start.wait();
                drop(second);
            });
            assert!(lock(&map).is_empty(), "a place was left at round {round}");
        }
    }
}
