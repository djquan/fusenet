//! A change to a selection is one writer command. IDs are never reused.
use super::{LibraryKind, Store, StoreError, library, movies, series};
use fusenet_tv::choose::ResolutionFilter;
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

pub(crate) struct Item {
    pub id: i64,
    pub title: String,
    pub profile: ResolutionFilter,
    pub monitored: bool,
    pub upgrade: bool,
    pub tags: String,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Monitoring {
    On,
    Off,
    All,
    Latest,
    Missing,
    Future,
}

pub(crate) const PAGE_SIZE: usize = 100;

#[derive(Clone, Copy)]
pub(crate) enum Scope {
    All,
    Monitored(bool),
    Upgrades(bool),
    Missing,
    Cutoff,
}

pub(crate) struct Filter {
    pub scope: Scope,
    pub title: String,
    pub tag: String,
    pub page: usize,
}

pub(crate) struct Matches {
    pub tags: BTreeSet<String>,
    pub rows: Vec<Item>,
    pub total: usize,
    pub page: usize,
}

pub(crate) struct Edit {
    pub selection: BTreeSet<i64>,
    pub profile: Option<ResolutionFilter>,
    pub monitor: Option<Monitoring>,
    pub upgrade: Option<bool>,
    pub add: String,
    pub remove: String,
}

fn table(movies: bool) -> &'static str {
    if movies { "movie" } else { "series" }
}

fn items(conn: &Connection, movies: bool, only: &BTreeSet<i64>) -> Result<Vec<Item>, StoreError> {
    let ids = serde_json::to_string(only).map_err(|_| StoreError::Unrepresentable("selection"))?;
    let sql = format!(
        "SELECT id, title, resolution, monitored, tags, upgrade FROM {} \
         WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY title COLLATE NOCASE, id",
        table(movies)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([ids], |r| {
        let text: String = r.get(2)?;
        let profile = text.parse::<ResolutionFilter>().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
        })?;
        Ok(Item {
            id: r.get(0)?,
            title: r.get(1)?,
            profile,
            monitored: r.get(3)?,
            upgrade: r.get(5)?,
            tags: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn episodes(conn: &Connection, id: i64, mode: Monitoring, now: i64) -> Result<(), StoreError> {
    let (condition, new) = match mode {
        Monitoring::On | Monitoring::Off => return Ok(()),
        Monitoring::All => ("1", true),
        Monitoring::Latest => (
            "season=(SELECT max(season) FROM episode WHERE series=?1 AND number IS NOT NULL AND season>0)",
            false,
        ),
        Monitoring::Missing => ("file IS NULL", true),
        Monitoring::Future => ("aired IS NULL OR aired>?2", true),
    };
    conn.execute("DELETE FROM series_asked WHERE series=?1", [id])?;
    conn.execute(
        "UPDATE series SET monitor_new=?2,by_season=0 WHERE id=?1",
        params![id, new],
    )?;
    let sql = format!(
        "UPDATE episode SET monitored=coalesce(({condition}),0) WHERE series=?1 AND number IS NOT NULL"
    );
    if mode == Monitoring::Future {
        conn.execute(&sql, params![id, now])?;
    } else {
        conn.execute(&sql, [id])?;
    }
    if mode == Monitoring::Latest {
        conn.execute(
            "INSERT OR IGNORE INTO series_asked (series, season) \
             SELECT series, season FROM episode WHERE series = ?1 AND monitored = 1 AND number IS NOT NULL",
            [id],
        )?;
    }
    Ok(())
}

// Only parse full profiles for the visible page. The short scan supplies all
// tag choices and keeps Unicode matching independent of SQLite's ASCII lower().
fn matching(
    conn: &Connection,
    movies: bool,
    filter: Filter,
    now: i64,
) -> Result<Matches, StoreError> {
    let (condition, at) = match filter.scope {
        Scope::All => ("1".to_owned(), None),
        Scope::Monitored(on) => (format!("monitored = {}", u8::from(on)), None),
        Scope::Upgrades(on) => (format!("upgrade = {}", u8::from(on)), None),
        Scope::Missing => {
            let ids = if movies {
                movies::missing_ids()
            } else {
                series::MISSING_IDS.to_owned()
            };
            (format!("id IN ({ids})"), Some(now))
        }
        Scope::Cutoff => {
            let kind = if movies {
                LibraryKind::Movies
            } else {
                LibraryKind::Series
            };
            (
                format!("id IN (SELECT s.id {})", library::cutoff_files(kind)),
                None,
            )
        }
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT id,title,tags,({condition}) FROM {} ORDER BY title COLLATE NOCASE, id",
        table(movies)
    ))?;
    let mut rows = stmt.query(rusqlite::params_from_iter(at))?;
    let mut tags = BTreeSet::new();
    let mut ids = Vec::new();
    let query = filter.title.to_lowercase();
    while let Some(row) = rows.next()? {
        let text: String = row.get(2)?;
        let mut tagged = filter.tag.is_empty();
        for tag in text.split(", ").filter(|s| !s.is_empty()) {
            tagged |= tag.eq_ignore_ascii_case(&filter.tag);
            tags.insert(tag.to_owned());
        }
        if tagged
            && row.get::<_, bool>(3)?
            && (query.is_empty() || row.get::<_, String>(1)?.to_lowercase().contains(&query))
        {
            ids.push(row.get::<_, i64>(0)?);
        }
    }
    let total = ids.len();
    let page = filter.page.clamp(1, total.div_ceil(PAGE_SIZE).max(1));
    let selection = ids
        .into_iter()
        .skip((page - 1) * PAGE_SIZE)
        .take(PAGE_SIZE)
        .collect();
    let rows = items(conn, movies, &selection)?;
    Ok(Matches {
        rows,
        tags,
        total,
        page,
    })
}

impl Store {
    pub(crate) async fn manage(
        &self,
        movies: bool,
        filter: Filter,
        now: i64,
    ) -> Result<Matches, StoreError> {
        self.inner
            .readers
            .read(move |c| {
                let tx = c.unchecked_transaction()?;
                let result = matching(&tx, movies, filter, now)?;
                tx.commit()?;
                Ok(result)
            })
            .await
    }

    pub(crate) async fn edit_selection(
        &self,
        movies: bool,
        edit: Edit,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            let selected = items(conn, movies, &edit.selection)?;
            if selected.len() != edit.selection.len() {
                return Ok(false);
            }

            // Check every tag limit before the first write. A refusal is a successful
            // writer command and would commit any work already done.
            let mut changes = Vec::with_capacity(selected.len());
            for row in selected {
                let mut tags: Vec<_> = row
                    .tags
                    .split(", ")
                    .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(&edit.remove))
                    .collect();
                if !edit.add.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&edit.add)) {
                    tags.push(&edit.add);
                }
                if tags.len() > 32 {
                    return Ok(false);
                }
                let profile = match &edit.profile {
                    Some(p) => p.with_rules(row.profile.rules().clone()),
                    None => row.profile,
                };
                let monitored = edit.monitor.map_or(row.monitored, |m| m != Monitoring::Off);
                changes.push((row.id, profile.to_string(), monitored, tags.join(", ")));
            }

            let sql = format!(
                "UPDATE {} SET resolution = ?2, monitored = ?3, tags = ?4, \
                 upgrade = coalesce(?5, upgrade) WHERE id = ?1",
                table(movies),
            );
            let mut update = conn.prepare(&sql)?;
            for (id, profile, monitored, tags) in changes {
                update.execute(params![id, profile, monitored, tags, edit.upgrade])?;
                if !movies && let Some(mode) = edit.monitor {
                    episodes(conn, id, mode, now)?;
                }
            }
            Ok(true)
        })
        .await
    }
}
