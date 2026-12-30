//! A small shelf of matches for a submitted Home search. Only names and
//! identifiers cross the reader boundary, even for a library of many seasons.

use fusenet_tv::title::Name;

use super::{LibraryKind, Store, StoreError};

const LIMIT: usize = 12;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    score: u8,
    label: String,
    series: bool,
    id: i64,
}

fn score(name: &str, query: &Name, year: Option<u16>) -> u8 {
    let mut name = Name::new(name);
    // A final number can be the word the user is looking for, even when
    // the work was released in a different year.
    if query.year.is_some() && query.year != year && query.year != name.year {
        return 3;
    }
    if let Some(number) = name.year
        && name.year != query.year
    {
        name.key.push_str(&number.to_string());
    }
    if name.key == query.key {
        0
    } else if name.key.starts_with(&query.key) {
        1
    } else if name.key.contains(&query.key) {
        2
    } else {
        3
    }
}

pub(crate) struct Match {
    pub kind: LibraryKind,
    pub id: i64,
    pub title: String,
    pub year: Option<u16>,
}

impl Store {
    pub(crate) async fn find_titles(
        &self,
        words: &str,
        include_movies: bool,
    ) -> Result<Vec<Match>, StoreError> {
        let query = Name::new(words);
        if query.key.is_empty() {
            return Ok(Vec::new());
        }
        self.inner
            .readers
            .read(move |conn| {
                // Read aliases with their title so one series can occupy at most
                // one place. Prefer a full name to a prefix and a prefix to an infix.
                let mut names = conn.prepare(
                    "SELECT 0, id, title, year, original FROM movie WHERE ?1
                 UNION ALL
                 SELECT 1, s.id, s.title, s.year, a.title
                 FROM series s LEFT JOIN series_title a ON a.series = s.id AND a.removed = 0",
                )?;
                let mut rows = names.query([include_movies])?;
                let mut best = Vec::<(Rank, Match)>::new();
                while let Some(row) = rows.next()? {
                    let year = row.get::<_, Option<u16>>(3)?;
                    let title: String = row.get(2)?;
                    let alias: Option<String> = row.get(4)?;
                    let order = score(&title, &query, year).min(
                        alias
                            .as_deref()
                            .map_or(3, |alias| score(alias, &query, year)),
                    );
                    if order == 3 {
                        continue;
                    }
                    let series: bool = row.get(0)?;
                    let id = row.get(1)?;
                    let kind = if series {
                        LibraryKind::Series
                    } else {
                        LibraryKind::Movies
                    };
                    if let Some(at) = best
                        .iter()
                        .position(|(_, item)| item.kind == kind && item.id == id)
                    {
                        if best[at].0.score <= order {
                            continue;
                        }
                        best.remove(at);
                    }
                    let rank = Rank {
                        score: order,
                        label: title.to_lowercase(),
                        series,
                        id,
                    };
                    let at = best.partition_point(|(existing, _)| existing < &rank);
                    if at < LIMIT {
                        best.insert(
                            at,
                            (
                                rank,
                                Match {
                                    kind,
                                    id,
                                    title,
                                    year,
                                },
                            ),
                        );
                        best.truncate(LIMIT);
                    }
                }
                Ok(best.into_iter().map(|(_, item)| item).collect())
            })
            .await
    }
}
