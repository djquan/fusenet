//! `mode=server_stats`: what each news server sent, by UTC day, as SABnzbd 4.5.4 writes it: sums
//! over all servers, and for each server its sums, its bytes by day and its articles by day. The
//! numbers are integers, which exportarr reads.

use std::collections::BTreeMap;

use serde::Serialize;

use super::reply::SabAnswer;
use crate::domain::stats::{ServerDays, ServerStats, Sums};

#[derive(Serialize)]
struct Server<'a> {
    total: u64,
    month: u64,
    week: u64,
    day: u64,
    daily: &'a BTreeMap<String, u64>,
    articles_tried: &'a BTreeMap<String, u64>,
    articles_success: &'a BTreeMap<String, u64>,
}

#[derive(Serialize)]
struct Reply<'a> {
    total: u64,
    month: u64,
    week: u64,
    day: u64,
    servers: BTreeMap<&'a str, Server<'a>>,
}

fn server(days: &ServerDays) -> Server<'_> {
    let Sums {
        total,
        month,
        week,
        day,
    } = days.sums;
    Server {
        total,
        month,
        week,
        day,
        daily: &days.daily,
        articles_tried: &days.articles_tried,
        articles_success: &days.articles_success,
    }
}

/// The answer to `mode=server_stats` for `stats`.
pub fn answer(stats: &ServerStats) -> SabAnswer {
    let Sums {
        total,
        month,
        week,
        day,
    } = stats.sums;
    SabAnswer::json(&Reply {
        total,
        month,
        week,
        day,
        servers: stats
            .servers
            .iter()
            .map(|(name, days)| (name.as_str(), server(days)))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::domain::Timestamp;
    use crate::domain::stats::{Calendar, DayCount, server_stats};

    fn body(stats: &ServerStats) -> Value {
        serde_json::from_slice(answer(stats).body()).unwrap()
    }

    #[test]
    fn the_answer_has_the_sums_and_each_servers_sums_and_days_as_numbers() {
        let calendar = Calendar::of(Timestamp::from_secs(1_796_428_800 + 100));
        let rows = [DayCount {
            server: "news".into(),
            day: "2026-12-05".into(),
            bytes: 300,
            tried: 4,
            ok: 3,
            contribution: Default::default(),
        }];
        let stats = server_stats(&rows, &["news".to_owned(), "quiet".to_owned()], &calendar);
        assert_eq!(
            body(&stats),
            json!({
                "total": 300, "month": 300, "week": 300, "day": 300,
                "servers": {
                    "news": {
                        "total": 300, "month": 300, "week": 300, "day": 300,
                        "daily": {"2026-12-05": 300},
                        "articles_tried": {"2026-12-05": 4},
                        "articles_success": {"2026-12-05": 3}
                    },
                    "quiet": {
                        "total": 0, "month": 0, "week": 0, "day": 0,
                        "daily": {"2026-12-05": 0},
                        "articles_tried": {"2026-12-05": 0},
                        "articles_success": {"2026-12-05": 0}
                    }
                }
            })
        );
    }

    #[test]
    fn no_servers_and_no_days_is_zeros_and_an_empty_map() {
        assert_eq!(
            body(&ServerStats::default()),
            json!({"total": 0, "month": 0, "week": 0, "day": 0, "servers": {}})
        );
    }
}
