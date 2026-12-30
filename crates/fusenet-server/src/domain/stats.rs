//! What each news server has sent, by day, and the sums a client asks for: `server_stats` and the
//! sizes in the header of `history`. The days are UTC days, and a week starts on Monday (Q41 of the
//! plan: no time zone is read from the system).

use std::collections::BTreeMap;

use fusenet_newznab::{civil_from_days, days_from_civil, weekday};

use super::Timestamp;

const SECONDS_PER_DAY: i64 = 86_400;

/// `YYYY-MM-DD` of a day counted from 1970-01-01.
pub(crate) fn day_text(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Today, and the first days of this week and this month, as `YYYY-MM-DD`. Such texts sort as the
/// days do, so a database compares them with `>=`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Calendar {
    pub today: String,
    pub week_start: String,
    pub month_start: String,
}

impl Calendar {
    /// The calendar at `now`.
    pub fn of(now: Timestamp) -> Self {
        let today = now.secs().div_euclid(SECONDS_PER_DAY);
        // `weekday` counts Sunday as 0, so Monday is a day on from the start of the week.
        let since_monday = i64::from((weekday(today) + 6) % 7);
        let (year, month, _) = civil_from_days(today);
        Self {
            today: day_text(today),
            week_start: day_text(today - since_monday),
            month_start: day_text(days_from_civil(year, month, 1)),
        }
    }
}

/// What one server sent on one day: wire bytes, and the articles it answered, as it answered
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayCount {
    pub server: String,
    pub day: String,
    pub bytes: u64,
    /// Articles asked for and answered, one way or the other.
    pub tried: u64,
    /// Articles that arrived intact.
    pub ok: u64,
    /// Distinct segments supplied by this run at the end of a download.
    pub contribution: Contribution,
}

/// Attribution from the final segment table, distinct from wire counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contribution {
    pub supplied: u64,
    pub rescued: u64,
    pub backup_jobs: u64,
}

/// Bytes for all time, this month, this week and today.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sums {
    pub total: u64,
    pub month: u64,
    pub week: u64,
    pub day: u64,
}

/// The sums of the bytes in `rows`.
pub fn sums<'a>(rows: impl IntoIterator<Item = &'a DayCount>, calendar: &Calendar) -> Sums {
    rows.into_iter().fold(Sums::default(), |mut sums, row| {
        sums.add(row.bytes, &row.day, calendar);
        sums
    })
}

impl Sums {
    /// Counts `bytes` of `day` into the sums that day is in.
    fn add(&mut self, bytes: u64, day: &str, calendar: &Calendar) {
        self.total = self.total.saturating_add(bytes);
        if day > calendar.today.as_str() {
            return;
        }
        if day >= calendar.month_start.as_str() {
            self.month = self.month.saturating_add(bytes);
        }
        if day >= calendar.week_start.as_str() {
            self.week = self.week.saturating_add(bytes);
        }
        if day == calendar.today {
            self.day = self.day.saturating_add(bytes);
        }
    }
}

/// One server's days.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerDays {
    pub sums: Sums,
    /// Bytes by day, today included even when nothing came.
    pub daily: BTreeMap<String, u64>,
    pub articles_tried: BTreeMap<String, u64>,
    pub articles_success: BTreeMap<String, u64>,
}

/// Every server's days and the sums over all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerStats {
    pub sums: Sums,
    pub servers: BTreeMap<String, ServerDays>,
}

/// `server_stats`: the servers that are configured, with their days, and the ones that have days
/// and are no longer configured, with theirs. Every server has today.
pub fn server_stats(rows: &[DayCount], configured: &[String], calendar: &Calendar) -> ServerStats {
    let mut stats = ServerStats::default();
    for name in configured {
        stats.servers.entry(name.clone()).or_default();
    }
    for row in rows {
        let server = stats.servers.entry(row.server.clone()).or_default();
        server.sums.add(row.bytes, &row.day, calendar);
        stats.sums.add(row.bytes, &row.day, calendar);
        *server.daily.entry(row.day.clone()).or_default() += row.bytes;
        *server.articles_tried.entry(row.day.clone()).or_default() += row.tried;
        *server.articles_success.entry(row.day.clone()).or_default() += row.ok;
    }
    for server in stats.servers.values_mut() {
        server.daily.entry(calendar.today.clone()).or_default();
        server
            .articles_tried
            .entry(calendar.today.clone())
            .or_default();
        server
            .articles_success
            .entry(calendar.today.clone())
            .or_default();
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-05 is a Saturday.
    fn at(days_from_2026_12_05: i64, seconds_in_day: i64) -> Timestamp {
        // 2026-12-05T00:00:00Z
        const SATURDAY: i64 = 1_796_428_800;
        Timestamp::from_secs(SATURDAY + days_from_2026_12_05 * 86_400 + seconds_in_day)
    }

    fn calendar(now: Timestamp) -> (String, String, String) {
        let calendar = Calendar::of(now);
        (calendar.today, calendar.week_start, calendar.month_start)
    }

    fn texts(today: &str, week: &str, month: &str) -> (String, String, String) {
        (today.to_owned(), week.to_owned(), month.to_owned())
    }

    #[test]
    fn a_week_starts_on_monday_and_a_month_on_the_first_in_utc() {
        assert_eq!(
            calendar(at(0, 10 * 3600)),
            texts("2026-12-05", "2026-11-30", "2026-12-01"),
            "a Saturday"
        );
        assert_eq!(
            calendar(at(-5, 0)),
            texts("2026-11-30", "2026-11-30", "2026-11-01"),
            "a Monday is the first day of its own week, and the month is the one it is in"
        );
        assert_eq!(
            calendar(at(1, 0)),
            texts("2026-12-06", "2026-11-30", "2026-12-01"),
            "a Sunday is the last day of the week before it"
        );
        assert_eq!(
            calendar(at(2, 0)),
            texts("2026-12-07", "2026-12-07", "2026-12-01"),
            "the next Monday"
        );
    }

    #[test]
    fn a_day_ends_at_midnight_utc_to_the_second() {
        assert_eq!(calendar(at(0, 86_399)).0, "2026-12-05");
        assert_eq!(calendar(at(1, 0)).0, "2026-12-06");
        assert_eq!(calendar(at(0, 0)).0, "2026-12-05");
        assert_eq!(calendar(at(-1, 86_399)).0, "2026-12-04");
    }

    #[test]
    fn a_week_and_a_month_cross_the_year_and_a_leap_day() {
        // 2027-01-01 is a Friday.
        assert_eq!(
            calendar(at(27, 0)),
            texts("2027-01-01", "2026-12-28", "2027-01-01")
        );
        // 2024-02-29 is a Thursday.
        let leap = Timestamp::from_secs(1_709_164_800);
        assert_eq!(
            calendar(leap),
            texts("2024-02-29", "2024-02-26", "2024-02-01")
        );
    }

    fn count(server: &str, day: &str, bytes: u64, tried: u64, ok: u64) -> DayCount {
        DayCount {
            server: server.to_owned(),
            day: day.to_owned(),
            bytes,
            tried,
            ok,
            contribution: Default::default(),
        }
    }

    fn rows() -> Vec<DayCount> {
        vec![
            count("a", "2026-11-20", 1, 10, 9),
            count("a", "2026-11-30", 20, 20, 20),
            count("a", "2026-12-05", 300, 30, 30),
            count("b", "2026-12-04", 4_000, 40, 8),
            count("b", "2026-12-05", 50_000, 50, 50),
            count("gone", "2025-01-01", 600_000, 60, 60),
        ]
    }

    #[test]
    fn a_clock_correction_keeps_later_days_out_of_the_current_week_and_month() {
        let today = Calendar::of(at(0, 0));
        let rows = [
            count("news", "2026-12-05", 9, 2, 2),
            count("news", "2026-12-06", 17, 1, 1),
        ];
        let stats = server_stats(&rows, &[], &today);
        let expected = Sums {
            total: 26,
            month: 9,
            week: 9,
            day: 9,
        };
        assert_eq!(stats.sums, expected);
        assert_eq!(stats.servers["news"].sums, expected);
        assert_eq!(stats.servers["news"].daily["2026-12-06"], 17);
        assert_eq!(sums(&rows, &Calendar::of(at(1, 0))).week, 26);
    }

    #[test]
    fn the_sums_are_for_all_time_the_month_the_week_and_the_day() {
        let calendar = Calendar::of(at(0, 100));
        assert_eq!(
            sums(&rows(), &calendar),
            Sums {
                total: 1 + 20 + 300 + 4_000 + 50_000 + 600_000,
                month: 300 + 4_000 + 50_000,
                week: 20 + 300 + 4_000 + 50_000,
                day: 300 + 50_000,
            }
        );
        assert_eq!(sums(&[], &calendar), Sums::default());
        let sunday = Calendar::of(at(1, 0));
        assert_eq!(sums(&rows(), &sunday).day, 0);
        assert_eq!(sums(&rows(), &sunday).week, 20 + 300 + 4_000 + 50_000);
    }

    #[test]
    fn a_server_that_has_days_and_is_not_configured_is_listed_and_a_configured_one_with_none_has_today()
     {
        let calendar = Calendar::of(at(0, 100));
        let stats = server_stats(&rows(), &["a".to_owned(), "quiet".to_owned()], &calendar);
        assert_eq!(
            stats.servers.keys().collect::<Vec<_>>(),
            ["a", "b", "gone", "quiet"]
        );
        assert_eq!(stats.sums, sums(&rows(), &calendar));
        let a = &stats.servers["a"];
        assert_eq!(
            a.sums,
            Sums {
                total: 321,
                month: 300,
                week: 320,
                day: 300
            }
        );
        assert_eq!(
            a.daily
                .iter()
                .map(|(d, n)| (d.as_str(), *n))
                .collect::<Vec<_>>(),
            [("2026-11-20", 1), ("2026-11-30", 20), ("2026-12-05", 300)]
        );
        assert_eq!(a.articles_tried["2026-11-20"], 10);
        assert_eq!(a.articles_success["2026-11-20"], 9);
        let quiet = &stats.servers["quiet"];
        assert_eq!(quiet.sums, Sums::default());
        assert_eq!(quiet.daily.get("2026-12-05"), Some(&0));
        assert_eq!(quiet.articles_tried.get("2026-12-05"), Some(&0));
        assert_eq!(quiet.articles_success.get("2026-12-05"), Some(&0));
        let b = &stats.servers["b"];
        assert_eq!(b.daily.get("2026-12-05"), Some(&50_000));
        assert_eq!(b.articles_success["2026-12-04"], 8);
    }

    #[test]
    fn a_server_with_days_but_not_today_still_has_today_at_zero() {
        let calendar = Calendar::of(at(3, 0));
        let stats = server_stats(&rows(), &[], &calendar);
        assert_eq!(stats.servers["a"].daily.get("2026-12-08"), Some(&0));
        assert_eq!(stats.servers["a"].sums.day, 0);
    }
}
