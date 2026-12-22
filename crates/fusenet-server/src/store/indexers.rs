//! What the indexer client keeps in SQLite and in `nzb/`: the releases it has served, the
//! events that its limits count, each indexer's caps and health, the grabs, and the hourly prune
//! of what no longer earns its place (the plan's data model and retention rules).
//!
//! Every write is one command on the writer thread. A search writes its event and its releases
//! in one transaction, and a download writes the NZB file, the grab, the release's content and
//! the event in one, so a crash leaves all of it or none.

use std::fs;

use fusenet::JobId;
use rusqlite::{Connection, OptionalExtension, params};

use super::writer::Sql;
use super::{Store, StoreError};
use crate::domain::{GrabOrigin, NzoId, ReleaseLink, Timestamp};
use crate::store::StagedNzb;

/// How long a served NZB stays in `nzb/` for repeat downloads, in seconds.
pub const NZB_KEEP_SECS: i64 = 24 * 3600;

/// How long a release nothing points at is kept, in seconds.
pub const RELEASE_KEEP_SECS: i64 = 30 * 86_400;

/// How long `indexer_event` rows are kept, in seconds.
pub const EVENT_KEEP_SECS: i64 = 90 * 86_400;

/// How long `grab` rows are kept, in seconds: as long as the events, and longer than a release
/// nothing points at, so an upload still finds the release its grab was for.
pub const GRAB_KEEP_SECS: i64 = 90 * 86_400;

/// How many `warning` rows are kept.
pub const WARNING_KEEP: i64 = 1000;

/// What an `indexer_event` row is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventKind {
    /// A search that was not an RSS sync.
    Query,
    /// A request with no search text and no id, which is what an RSS sync sends.
    Rss,
    /// A download of an NZB.
    Grab,
    /// The fetch of the indexer's caps.
    Caps,
}

impl EventKind {
    /// Every kind there is.
    pub const ALL: [Self; 4] = [Self::Query, Self::Rss, Self::Grab, Self::Caps];

    /// The value of the `kind` column.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Rss => "rss",
            Self::Grab => "grab",
            Self::Caps => "caps",
        }
    }

    /// The kind a `kind` column holds, if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

/// A request that reached an indexer, or tried to.
#[derive(Debug, Clone)]
pub struct NewEvent {
    /// The indexer.
    pub indexer_id: u16,
    /// When.
    pub at: Timestamp,
    /// What for.
    pub kind: EventKind,
    /// Whether the indexer gave a usable answer.
    pub ok: bool,
    /// How long it took.
    pub millis: Option<u64>,
    /// The `User-Agent` of the app that caused it.
    pub user_agent: Option<String>,
    /// The address of that app.
    pub host: Option<String>,
    /// What went wrong, with no key in it.
    pub error: Option<String>,
}

/// A release an indexer listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRelease {
    /// The indexer's id for it, with any key replaced.
    pub guid: String,
    /// Its title.
    pub title: String,
    /// Bytes, if the indexer said.
    pub size: Option<u64>,
    /// When it was posted.
    pub posted: Option<i64>,
    /// The first of its Newznab categories.
    pub category: Option<u32>,
    /// Where its NZB is, with the key replaced by `{{indexer_key}}`.
    pub upstream_url: String,
    /// A web page about it.
    pub info_url: Option<String>,
    /// The url the indexer had when it listed it.
    pub indexer_url: String,
}

/// A `release` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRow {
    /// The row's id, which a link's token names.
    pub id: i64,
    /// The indexer that listed it.
    pub indexer_id: u16,
    /// Its guid.
    pub guid: String,
    /// Its title.
    pub title: String,
    /// Where its NZB is, with the key replaced.
    pub upstream_url: String,
    /// The NZB last served for it.
    pub content: Option<JobId>,
    /// When that was.
    pub content_at: Option<Timestamp>,
    /// Bytes, if the indexer said.
    pub size: Option<u64>,
    /// When it was posted.
    pub posted: Option<i64>,
    /// The first of its Newznab categories, which a grab picks the category by.
    pub category: Option<u32>,
    /// A web page about it.
    pub info_url: Option<String>,
    /// The url the indexer had when it listed it, if fusenet kept it.
    pub indexer_url: Option<String>,
}

/// What `indexer_state` holds of one indexer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateRow {
    /// The caps document as the indexer sent it.
    pub caps: Option<Vec<u8>>,
    /// When it was fetched.
    pub caps_fetched: Option<i64>,
    /// Failures in a row.
    pub failures: u32,
    /// When the indexer may be asked again.
    pub disabled_until: Option<i64>,
    /// Why it is held: `auth`, `backoff` or `limit`, beside `disabled_until`.
    pub hold_kind: Option<String>,
    /// What went wrong last.
    pub last_error: Option<String>,
    /// The last `<newznab:apilimits>` it sent, as JSON.
    pub apilimits: Option<String>,
}

/// A download of an NZB, with what it did to the store.
#[derive(Debug)]
pub struct GrabRecord {
    /// The release it was for.
    pub release_id: i64,
    /// The indexer, which is the release's.
    pub indexer_id: u16,
    /// Where it came from.
    pub origin: GrabOrigin,
    /// The `User-Agent` of the app that asked.
    pub user_agent: Option<String>,
    /// The NZB it served, staged and validated, if it served one the indexer sent. It becomes
    /// the release's content. A repeat from `nzb/` stages nothing.
    pub staged: Option<StagedNzb>,
    /// The content served, whether it was fetched now or came from `nzb/`. `None` on a failure.
    pub content: Option<JobId>,
    /// Whether the app got its NZB.
    pub from_cache: bool,
    /// What went wrong, if the app did not get it.
    pub error: Option<String>,
    /// When the app asked.
    pub at: Timestamp,
    /// How long the indexer took, when it was asked.
    pub millis: Option<u64>,
    /// The address of the app.
    pub host: Option<String>,
    /// Whether the indexer was asked at all: a repeat from `nzb/` and a refusal by a limit are
    /// not requests to it, so they are not events its limits count.
    pub reached_indexer: bool,
}

/// What a grab links a release to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabLink {
    /// The `release` row, if it is still there.
    pub release_id: i64,
    /// The indexer.
    pub indexer_id: u16,
    /// The release's title.
    pub title: String,
}

/// What the hourly prune removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    /// NZB files in `nzb/` that no row needs and no grab of the last day names.
    pub nzb_files: u64,
    /// Releases nothing points at that have not been seen for 30 days.
    pub releases: u64,
    /// Events older than 90 days.
    pub events: u64,
    /// Grabs older than 90 days.
    pub grabs: u64,
    /// Warnings past the newest 1,000.
    pub warnings: u64,
}

fn secs(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

fn insert_event(conn: &Connection, event: &NewEvent) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT INTO indexer_event (indexer_id, at, kind, ok, millis, user_agent, host, error) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        event.indexer_id,
        event.at.secs(),
        event.kind.as_str(),
        event.ok,
        event.millis.and_then(secs),
        event.user_agent,
        event.host,
        event.error,
    ])?;
    Ok(())
}

fn upsert_releases(
    conn: &Connection,
    indexer_id: u16,
    now: Timestamp,
    releases: &[NewRelease],
) -> Result<Vec<i64>, StoreError> {
    let mut statement = conn.prepare(
        "INSERT INTO release (indexer_id, guid, title, size, posted, category, upstream_url, \
         info_url, last_seen, indexer_url) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT (indexer_id, guid) DO UPDATE SET title = excluded.title, \
         size = excluded.size, posted = excluded.posted, category = excluded.category, \
         upstream_url = excluded.upstream_url, info_url = excluded.info_url, \
         last_seen = excluded.last_seen, indexer_url = excluded.indexer_url RETURNING id",
    )?;
    let mut ids = Vec::with_capacity(releases.len());
    for release in releases {
        ids.push(statement.query_row(
            params![
                indexer_id,
                release.guid,
                release.title,
                release.size.and_then(secs),
                release.posted,
                release.category,
                release.upstream_url,
                release.info_url,
                now.secs(),
                release.indexer_url,
            ],
            |row| row.get(0),
        )?);
    }
    Ok(ids)
}

const RELEASE_COLUMNS: &str = "id, indexer_id, guid, title, upstream_url, content, content_at, size, posted, category, info_url, indexer_url";

fn read_release(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReleaseRow> {
    let content: Option<Vec<u8>> = row.get(5)?;
    Ok(ReleaseRow {
        id: row.get(0)?,
        indexer_id: row.get(1)?,
        guid: row.get(2)?,
        title: row.get(3)?,
        upstream_url: row.get(4)?,
        content: content.and_then(|bytes| {
            <[u8; 32]>::try_from(bytes.as_slice())
                .ok()
                .and_then(|raw| JobId::from_hex(&hex(&raw)))
        }),
        content_at: row.get::<_, Option<i64>>(6)?.map(Timestamp::from_secs),
        size: row
            .get::<_, Option<i64>>(7)?
            .and_then(|size| u64::try_from(size).ok()),
        posted: row.get(8)?,
        category: row
            .get::<_, Option<i64>>(9)?
            .and_then(|number| u32::try_from(number).ok()),
        info_url: row.get(10)?,
        indexer_url: row.get(11)?,
    })
}

fn release_row(conn: &Connection, id: i64) -> Result<Option<ReleaseRow>, StoreError> {
    Ok(conn
        .prepare(&format!(
            "SELECT {RELEASE_COLUMNS} FROM release WHERE id = ?1"
        ))?
        .query_row([id], read_release)
        .optional()?)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn record_grab(conn: &Connection, grab: &GrabRecord) -> Result<(), StoreError> {
    let content = grab.content.as_ref().map(|id| id.as_bytes().to_vec());
    conn.prepare(
        "INSERT INTO grab (release_id, indexer_id, at, origin, user_agent, content, ok, \
         from_cache, error) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        grab.release_id,
        grab.indexer_id,
        grab.at.secs(),
        grab.origin.as_str(),
        grab.user_agent,
        content,
        grab.error.is_none(),
        grab.from_cache,
        grab.error,
    ])?;
    if let (Some(content), false) = (&content, grab.from_cache) {
        conn.prepare("UPDATE release SET content = ?1, content_at = ?2 WHERE id = ?3")?
            .execute(params![content, grab.at.secs(), grab.release_id])?;
    }
    if grab.reached_indexer {
        insert_event(
            conn,
            &NewEvent {
                indexer_id: grab.indexer_id,
                at: grab.at,
                kind: EventKind::Grab,
                ok: grab.error.is_none(),
                millis: grab.millis,
                user_agent: grab.user_agent.clone(),
                host: grab.host.clone(),
                error: grab.error.clone(),
            },
        )?;
    }
    Ok(())
}

impl Store {
    /// Writes a search's event and upserts the releases it listed, in one transaction, and says
    /// each release's id in the order given.
    pub async fn record_search(
        &self,
        event: NewEvent,
        releases: Vec<NewRelease>,
    ) -> Result<Vec<i64>, StoreError> {
        self.sql(move |conn| {
            insert_event(conn, &event)?;
            upsert_releases(conn, event.indexer_id, event.at, &releases)
        })
        .await
    }

    /// Writes one event, for the fetch of caps or a request that listed nothing.
    pub async fn record_event(&self, event: NewEvent) -> Result<(), StoreError> {
        self.sql(move |conn| insert_event(conn, &event)).await
    }

    /// A release by its id.
    pub async fn release_by_id(&self, id: i64) -> Result<Option<ReleaseRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| release_row(conn, id))
            .await
    }

    /// The release an indexer listed under `guid`, as its search left it.
    pub async fn release_by_guid(
        &self,
        indexer_id: u16,
        guid: &str,
    ) -> Result<Option<ReleaseRow>, StoreError> {
        let guid = guid.to_owned();
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(&format!(
                        "SELECT {RELEASE_COLUMNS} FROM release WHERE indexer_id = ?1 AND guid = ?2"
                    ))?
                    .query_row(params![indexer_id, guid], read_release)
                    .optional()?)
            })
            .await
    }

    /// When the requests of `kinds` to `indexer_id` were made after `since`, for the limits.
    pub async fn event_times(
        &self,
        indexer_id: u16,
        kinds: &[EventKind],
        since: i64,
    ) -> Result<Vec<i64>, StoreError> {
        let kinds: Vec<&'static str> = kinds.iter().map(|kind| kind.as_str()).collect();
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT at FROM indexer_event WHERE indexer_id = ?1 AND at > ?2 \
                     AND kind IN (SELECT value FROM json_each(?3)) ORDER BY at",
                )?;
                let kinds = serde_json::to_string(&kinds).unwrap_or_default();
                let rows =
                    statement.query_map(params![indexer_id, since, kinds], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// What `indexer_state` holds of an indexer.
    pub async fn indexer_state(&self, indexer_id: u16) -> Result<Option<StateRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT caps, caps_fetched, failures, disabled_until, last_error, \
                         apilimits, hold_kind FROM indexer_state WHERE indexer_id = ?1",
                    )?
                    .query_row([indexer_id], |row| {
                        Ok(StateRow {
                            caps: row.get(0)?,
                            caps_fetched: row.get(1)?,
                            failures: row.get(2)?,
                            disabled_until: row.get(3)?,
                            last_error: row.get(4)?,
                            apilimits: row.get(5)?,
                            hold_kind: row.get(6)?,
                        })
                    })
                    .optional()?)
            })
            .await
    }

    /// Keeps the caps document an indexer sent and when it was fetched.
    pub async fn save_caps(
        &self,
        indexer_id: u16,
        caps: Vec<u8>,
        fetched: Timestamp,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            conn.prepare(
                "INSERT INTO indexer_state (indexer_id, caps, caps_fetched) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (indexer_id) DO UPDATE SET caps = excluded.caps, \
                 caps_fetched = excluded.caps_fetched",
            )?
            .execute(params![indexer_id, caps, fetched.secs()])?;
            Ok(())
        })
        .await
    }

    /// Keeps an indexer's health and the last `apilimits` it sent. `hold` is the hold's two
    /// columns, `disabled_until` and `hold_kind`, or none when nothing holds it.
    pub async fn save_health(
        &self,
        indexer_id: u16,
        failures: u32,
        hold: Option<(i64, &'static str)>,
        last_error: Option<String>,
        apilimits: Option<String>,
    ) -> Result<(), StoreError> {
        let (disabled_until, hold_kind) = hold.unzip();
        self.sql(move |conn| {
            conn.prepare(
                "INSERT INTO indexer_state (indexer_id, failures, disabled_until, hold_kind, \
                 last_error, apilimits) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT (indexer_id) DO UPDATE SET failures = excluded.failures, \
                 disabled_until = excluded.disabled_until, hold_kind = excluded.hold_kind, \
                 last_error = excluded.last_error, \
                 apilimits = COALESCE(excluded.apilimits, indexer_state.apilimits)",
            )?
            .execute(params![
                indexer_id,
                failures,
                disabled_until,
                hold_kind,
                last_error,
                apilimits
            ])?;
            Ok(())
        })
        .await
    }

    /// Writes a download: the NZB file it carries, the `grab` row, the release's content and,
    /// when the indexer was asked, the event, in one transaction.
    pub async fn record_grab(&self, grab: GrabRecord) -> Result<(), StoreError> {
        let mut grab = grab;
        let staged = grab.staged.take();
        self.write(|reply| {
            super::writer::Command::Sql(Sql::new(staged, reply, move |conn| {
                record_grab(conn, &grab)
            }))
        })
        .await
    }

    /// The release the newest successful grab of `content` was for, if the release is still
    /// there. Sonarr, Radarr and Lidarr upload the bytes they downloaded unchanged, so an add
    /// finds the release this way.
    pub async fn release_for_content(
        &self,
        content: &JobId,
    ) -> Result<Option<GrabLink>, StoreError> {
        let content = content.as_bytes().to_vec();
        self.inner
            .readers
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT r.id, r.indexer_id, r.title FROM grab g \
                         JOIN release r ON r.id = g.release_id \
                         WHERE g.content = ?1 AND g.ok = 1 ORDER BY g.at DESC, g.id DESC LIMIT 1",
                    )?
                    .query_row([content], |row| {
                        Ok(GrabLink {
                            release_id: row.get(0)?,
                            indexer_id: row.get(1)?,
                            title: row.get(2)?,
                        })
                    })
                    .optional()?)
            })
            .await
    }

    /// Names the release a job was grabbed as. A job that has one keeps it.
    pub async fn link_release(&self, id: &NzoId, link: ReleaseLink) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            let linked = conn
                .prepare(
                    "UPDATE job SET release_id = ?1, release_indexer = ?2, release_title = ?3 \
                     WHERE nzo_id = ?4 AND release_indexer IS NULL",
                )?
                .execute(params![link.id, link.indexer, link.title, id.as_str()])?;
            if linked == 1 {
                tracing::info!(
                    job = %id,
                    name = %link.title,
                    indexer = %link.indexer,
                    "job is a release grabbed from an indexer"
                );
            }
            Ok(())
        })
        .await
    }

    /// The hourly prune, run by the writer after every other command of its batch, so a file an
    /// add published a moment ago has its row. It removes the NZB files nothing needs, the old
    /// releases, events, grabs and warnings, and says how many of each. A removed grab that
    /// served an app is still counted in `grab_pruned`.
    ///
    /// An NZB file in `nzb/` stays while a job that is not finished or that failed has its
    /// content (a failed job can be retried), and while a grab of it is under a day old. Any
    /// other file goes, including one a crash left between the rename and the commit.
    pub async fn prune(&self, now: Timestamp) -> Result<Pruned, StoreError> {
        let layout = std::sync::Arc::clone(&self.inner.layout);
        self.write(|reply| {
            super::writer::Command::Sql(
                Sql::new(None, reply, move |conn| {
                    let mut pruned = Pruned::default();
                    let dir = layout.nzb_dir();
                    for entry in fs::read_dir(&dir)?.flatten() {
                        let name = entry.file_name();
                        let Some(content) = name
                            .to_str()
                            .and_then(|name| name.strip_suffix(".nzb"))
                            .filter(|stem| stem.len() == 64)
                            .and_then(JobId::from_hex)
                        else {
                            continue;
                        };
                        if !needed(conn, &content, now)? {
                            match fs::remove_file(entry.path()) {
                                Ok(()) => pruned.nzb_files += 1,
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                                Err(error) => return Err(error.into()),
                            }
                        }
                    }
                    pruned.releases = deleted(conn.execute(
                        "DELETE FROM release WHERE last_seen < ?1 \
                         AND id NOT IN (SELECT release_id FROM job WHERE release_id IS NOT NULL)",
                        [now.secs() - RELEASE_KEEP_SECS],
                    )?);
                    pruned.events = deleted(conn.execute(
                        "DELETE FROM indexer_event WHERE at < ?1",
                        [now.secs() - EVENT_KEEP_SECS],
                    )?);
                    let grabs_before = now.secs() - GRAB_KEEP_SECS;
                    conn.execute(
                        "INSERT INTO grab_pruned (indexer_id, served) \
                         SELECT indexer_id, COUNT(*) FROM grab WHERE at < ?1 AND ok = 1 \
                         GROUP BY indexer_id \
                         ON CONFLICT (indexer_id) DO UPDATE SET served = served + excluded.served",
                        [grabs_before],
                    )?;
                    pruned.grabs =
                        deleted(conn.execute("DELETE FROM grab WHERE at < ?1", [grabs_before])?);
                    pruned.warnings = deleted(conn.execute(
                        "DELETE FROM warning WHERE id NOT IN \
                         (SELECT id FROM warning ORDER BY id DESC LIMIT ?1)",
                        [WARNING_KEEP],
                    )?);
                    Ok(pruned)
                })
                .late(),
            )
        })
        .await
    }
}

fn deleted(rows: usize) -> u64 {
    u64::try_from(rows).unwrap_or(u64::MAX)
}

/// Whether `content` is still wanted in `nzb/`.
fn needed(conn: &Connection, content: &JobId, now: Timestamp) -> Result<bool, StoreError> {
    let content = content.as_bytes().as_slice();
    let by_a_job: bool = conn
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM job WHERE content = ?1 \
             AND (outcome IS NULL OR outcome = 'failed'))",
        )?
        .query_row([content], |row| row.get(0))?;
    if by_a_job {
        return Ok(true);
    }
    Ok(conn
        .prepare("SELECT EXISTS (SELECT 1 FROM grab WHERE content = ?1 AND at > ?2)")?
        .query_row(params![content, now.secs() - NZB_KEEP_SECS], |row| {
            row.get(0)
        })?)
}
