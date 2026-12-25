//! Filtered Newznab RSS subscriptions share the indexer client, limits, cache, source
//! fallback and job history with interactive searches. The initial read is a baseline.
use crate::{
    app::AppState,
    domain::{GrabOrigin, Timestamp},
    indexers::{
        Who,
        aggregate::{Post, Scope, Search},
        classify::Why,
    },
    release,
    store::{MetaKey, StoreError},
};
use fusenet_newznab::{Function, Request};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, time::Duration};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Rules {
    pub last: u64,
    pub feeds: Vec<Feed>,
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub(crate) struct Filter {
    pub query: String,
    pub include: String,
    pub exclude: String,
    pub indexer: Option<u16>,
    pub category: String,
    pub min: String,
    pub max: String,
    pub interval: u16,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Feed {
    pub id: u64,
    pub filter: Filter,
    seen: VecDeque<String>,
    #[serde(default)]
    resume_after: Option<String>,
    pub next: i64,
    pub grabbed: u64,
    pub failed: bool,
}

impl Rules {
    pub async fn load(app: &AppState) -> Result<Self, StoreError> {
        let Some(data) = app.store().meta(MetaKey::Subscriptions).await? else {
            return Ok(Self::default());
        };
        serde_json::from_slice(&data).map_err(|_| StoreError::Unrepresentable("subscriptions"))
    }
    pub async fn save(&self, app: &AppState) -> Result<(), StoreError> {
        let data =
            serde_json::to_vec(self).map_err(|_| StoreError::Unrepresentable("subscriptions"))?;
        app.store().set_meta(MetaKey::Subscriptions, data).await
    }
}

fn who() -> Who {
    Who {
        user_agent: Some("fusenet RSS".to_owned()),
        host: None,
    }
}
fn terms(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

impl Filter {
    fn range(&self) -> Option<(u64, u64)> {
        let size = |s: &str, default| {
            if s.is_empty() {
                Some(default)
            } else {
                fusenet_config::parse_size(s).ok().map(|b| b.bytes())
            }
        };
        let min = size(&self.min, 0)?;
        let max = size(&self.max, u64::MAX)?;
        (min <= max).then_some((min, max))
    }
    pub fn valid(&self, settings: &fusenet_config::Settings) -> bool {
        (!self.query.is_empty() || terms(&self.include).next().is_some())
            && [
                &self.query,
                &self.include,
                &self.exclude,
                &self.min,
                &self.max,
            ]
            .iter()
            .all(|s| s.len() <= 200 && !s.chars().any(char::is_control))
            && (15..=1440).contains(&self.interval)
            && self.range().is_some()
            && (self.category.is_empty()
                || settings.categories.iter().any(|c| c.name == self.category))
            && settings
                .indexers
                .iter()
                .any(|source| source.enabled && self.indexer.is_none_or(|id| source.id.get() == id))
    }

    pub async fn matches(&self, app: &AppState) -> Option<Vec<Post>> {
        let snap = app.snapshot();
        if !self.valid(&snap.settings) {
            return None;
        }
        let mut request = Request::new(Function::Search);
        request.query = (!self.query.is_empty()).then(|| self.query.clone());
        let only = self.indexer.map(|id| [id]);
        let scope = only.as_ref().map_or(Scope::All, |ids| Scope::Only(ids));
        let searched = app
            .indexers()
            .search_newest(
                Search {
                    snap: &snap,
                    request: &request,
                    scope,
                    who: &who(),
                },
                100,
            )
            .await;
        // Never baseline an incomplete response: when a source returns, old releases
        // on that source would look new.
        if searched.failed.iter().any(|(_, f)| f.why != Why::Off) {
            return None;
        }
        let (min, max) = self.range()?;
        let include: Vec<_> = terms(&self.include).collect();
        let exclude: Vec<_> = terms(&self.exclude).collect();
        let keep = |post: &Post| {
            let item = &post.best().item;
            let title = item.title.to_lowercase();
            include.iter().all(|s| title.contains(s))
                && !exclude.iter().any(|s| title.contains(s))
                && item
                    .size
                    .map_or(self.min.is_empty() && self.max.is_empty(), |b| {
                        (min..=max).contains(&b)
                    })
        };
        Some(
            searched
                .found
                .ok()?
                .posts
                .into_iter()
                .filter(keep)
                .collect(),
        )
    }
}

impl Feed {
    pub fn new(id: u64, filter: Filter) -> Self {
        Self {
            id,
            filter,
            ..Self::default()
        }
    }
    pub async fn check(
        &mut self,
        app: &AppState,
        posts: &[Post],
        baseline: bool,
    ) -> Result<(), StoreError> {
        let snap = app.snapshot();
        let ids: Vec<_> = posts
            .iter()
            .flat_map(Post::copies)
            .map(|c| c.release)
            .collect();
        let marked = app.store().release_marks(&ids).await?;
        let mut budget = 10;
        self.failed = false;
        // Continue past failed links on a busy feed. A title survives indexer reordering.
        let mut ordered: Vec<_> = posts
            .iter()
            .map(|post| {
                let id: String = Sha256::digest(post.title().as_bytes())
                    .iter()
                    .map(|n| format!("{n:02x}"))
                    .collect();
                (id, post)
            })
            .collect();
        if let Some(last) = self.resume_after.take()
            && let Some(i) = ordered.iter().position(|(id, _)| *id == last)
        {
            ordered.rotate_left(i + 1);
        }
        for (id, post) in ordered {
            if self.seen.contains(&id) {
                continue;
            }
            if !baseline && !post.copies().any(|c| marked.contains_key(&c.release)) {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                if budget == 0 {
                    self.resume_after = Some(id.clone());
                }
                let mut copies = Vec::new();
                for copy in post.copies() {
                    if let Some(row) = app.store().release_by_id(copy.release).await? {
                        copies.push(row);
                    }
                }
                let category =
                    (!self.filter.category.is_empty()).then_some(self.filter.category.as_str());
                if copies.is_empty()
                    || release::grab_first(
                        app,
                        &snap,
                        &copies,
                        category,
                        GrabOrigin::Ui,
                        &who(),
                        None,
                    )
                    .await
                    .is_err()
                {
                    self.failed = true;
                    continue;
                }
                self.grabbed = self.grabbed.saturating_add(1);
            }
            if self.seen.len() >= 2048 {
                self.seen.pop_front();
            }
            self.seen.push_back(id);
        }
        self.next = Timestamp::now().secs() + i64::from(self.filter.interval) * 60;
        Ok(())
    }
}

pub(crate) async fn run(app: AppState) {
    loop {
        if let Err(error) = poll(&app).await {
            tracing::warn!(%error,"cannot refresh RSS subscriptions");
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

async fn poll(app: &AppState) -> Result<(), StoreError> {
    let now = Timestamp::now().secs();
    for feed in Rules::load(app).await?.feeds {
        if feed.next > now {
            continue;
        }
        let matches = feed.filter.matches(app).await;
        let _guard = app.feeds().lock().await;
        let mut rules = Rules::load(app).await?;
        let Some(current) = rules
            .feeds
            .iter_mut()
            .find(|f| f.id == feed.id && f.next == feed.next)
        else {
            continue;
        };
        match matches {
            Some(posts) => current.check(app, &posts, false).await?,
            None => {
                current.failed = true;
                current.next = now + i64::from(current.filter.interval) * 60;
            }
        }
        rules.save(app).await?;
    }
    Ok(())
}
