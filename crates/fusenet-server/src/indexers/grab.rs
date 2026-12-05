//! The download proxy, `GET /{id}/download` (HP7 of `docs/web-server/plan.md`): a link from a
//! feed becomes the NZB, fetched with the indexer's key that no app ever sees, checked, kept in
//! `nzb/` for a day so that a replayed link costs the indexer nothing, and handed back as it
//! came.
//!
//! The order of the checks is the plan's table. A link whose MAC does not verify is a 404 before
//! the key is looked at. One whose MAC verifies and whose key is wrong is 410, because the link
//! provably was ours and has been revoked, and Sonarr drops one release on a 410 where a 401
//! would back its whole indexer off.

use std::sync::Arc;

use fusenet::JobId;
use fusenet_config::DownloadMode;
use fusenet_newznab::{ApiError, ReadError, read_feed};

use super::Indexers;
use super::answer::{Answer, Who};
use super::classify::{Failure, Verdict};
use super::run::{Counted, View};
use super::scrub::{content_disposition, reveal};
use super::token;
use crate::add::Intake;
use crate::http::key::{KeyLevel, Presented};
use crate::outbound::BodyCap;
use crate::settings::Snapshot;
use crate::store::{GrabOrigin, GrabRecord, NZB_KEEP_SECS, ReleaseRow};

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
            return api_error(
                410,
                ApiError::new(
                    fusenet_newznab::code::API_DISABLED,
                    "The indexer is disabled",
                ),
            );
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        if cfg.download == DownloadMode::Proxy
            && let Some(bytes) = self.repeat(&release).await
        {
            self.keep(&release, &call, None, release.content, true, None)
                .await;
            return Answer::nzb(bytes, content_disposition(&release.title));
        }
        if let Err(failure) = self
            .blocked(&view)
            .and_then(|()| self.reserve(&view, Counted::Grab))
        {
            return Answer::failure(&failure);
        }
        let url = reveal(&release.upstream_url, key.unwrap_or(""));
        if cfg.download == DownloadMode::Redirect {
            self.keep(&release, &call, None, None, false, None).await;
            return Answer::redirect(url);
        }
        self.proxy(&view, &release, &call, &url).await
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

    /// Fetches the NZB and answers with it.
    async fn proxy(
        &self,
        view: &View<'_>,
        release: &ReleaseRow,
        call: &DownloadCall<'_>,
        url: &str,
    ) -> Answer {
        let fetched = self.fetch(view, url, BodyCap::Nzb, GRAB_TIMEOUT).await;
        let looked = self.judge(&fetched, |body| {
            if body.len() <= ERROR_DOCUMENT_MAX
                && let Err(error @ ReadError::Api(_)) = read_feed(body)
            {
                return Err(error);
            }
            Ok(())
        });
        if let Err(judged) = looked {
            self.settle(view, judged.verdict, &judged.text, None).await;
            self.keep(
                release,
                call,
                Some(fetched.millis),
                None,
                false,
                Some(judged.text),
            )
            .await;
            return Answer::failure(&judged.failure);
        }
        let Ok(reply) = fetched.reply else {
            return Answer::failure(&Failure::of(Verdict::Unavailable, None));
        };
        self.settle(view, Verdict::Ok, "", None).await;
        let body = reply.body;
        let intake = match self.inner.parses.run(move || Intake::from_vec(body)).await {
            Some(Ok(intake)) => intake,
            Some(Err(error)) => {
                let text = self.shown(&format!("the indexer sent no NZB: {error}"));
                self.keep(
                    release,
                    call,
                    Some(fetched.millis),
                    None,
                    false,
                    Some(text.clone()),
                )
                .await;
                return api_error(
                    404,
                    ApiError::new(fusenet_newznab::code::NO_SUCH_ITEM, text),
                );
            }
            None => return Answer::failure(&Failure::of(Verdict::Unavailable, None)),
        };
        let bytes: Arc<[u8]> = intake.bytes.into();
        let staged = match self.inner.store.stage(Arc::clone(&bytes)).await {
            Ok(staged) => staged,
            Err(error) => {
                tracing::warn!(%error, "could not stage a proxied NZB");
                return api_error(
                    500,
                    ApiError::new(
                        fusenet_newznab::code::UNKNOWN,
                        "fusenet could not keep the NZB",
                    ),
                );
            }
        };
        let content = staged.content();
        let record = GrabRecord {
            release_id: release.id,
            indexer_id: view.id(),
            origin: GrabOrigin::NewznabLink,
            user_agent: call.who.user_agent.clone(),
            staged: Some(staged),
            content: Some(content),
            from_cache: false,
            error: None,
            at: self.now(),
            millis: Some(fetched.millis),
            host: call.who.host.clone(),
            reached_indexer: true,
        };
        if let Err(error) = self.inner.store.record_grab(record).await {
            tracing::warn!(%error, "could not record a grab");
        }
        Answer::nzb(bytes.to_vec(), content_disposition(&release.title))
    }

    /// Writes a grab that did not fetch an NZB now: a repeat from `nzb/` (with its `content`), a
    /// redirect, or a failure.
    async fn keep(
        &self,
        release: &ReleaseRow,
        call: &DownloadCall<'_>,
        millis: Option<u64>,
        content: Option<JobId>,
        from_cache: bool,
        error: Option<String>,
    ) {
        let record = GrabRecord {
            release_id: release.id,
            indexer_id: call.id,
            origin: GrabOrigin::NewznabLink,
            user_agent: call.who.user_agent.clone(),
            staged: None,
            content,
            from_cache,
            error,
            at: self.now(),
            millis,
            host: call.who.host.clone(),
            reached_indexer: !from_cache,
        };
        if let Err(error) = self.inner.store.record_grab(record).await {
            tracing::warn!(%error, "could not record a grab");
        }
    }
}
