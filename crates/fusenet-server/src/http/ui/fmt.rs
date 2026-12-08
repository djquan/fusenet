//! How the UI writes a size, a speed and a time. Pure functions of numbers, so the page, the
//! stream and the tests all say the same thing.

/// `1.2 GB`: 1,024 to a step, one decimal, no decimal for bytes.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `940 KB/s`, `1.23 MB/s`, `12.3 MB/s`: three significant figures, so a live speed does not
/// flicker in a place that says nothing. 1,024 to a step, whole bytes under a kilobyte.
pub fn rate(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B/s");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value < 9.995 {
        2
    } else if value < 99.95 {
        1
    } else {
        0
    };
    format!("{value:.decimals$} {}/s", UNITS[unit])
}

/// `0:03:21`, or `2d 05:00:00` from a day on. Whole seconds.
pub fn duration(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (hours, minutes, seconds) = (rest / 3600, rest / 60 % 60, rest % 60);
    if days > 0 {
        format!("{days}d {hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// `43.2%`, from tenths of a percent.
pub fn percent(permille: u16) -> String {
    format!("{}.{}%", permille / 10, permille % 10)
}

/// How far `done` is of `total`, in tenths of a percent, at most 1,000. A job of no size is
/// at 0.
pub fn permille(done: u64, total: u64) -> u16 {
    if total == 0 {
        return 0;
    }
    let tenths = u128::from(done.min(total)) * 1000 / u128::from(total);
    u16::try_from(tenths).unwrap_or(1000)
}

/// `5 minutes`, `1 minute`, `2 hours`.
pub fn minutes(n: u64) -> String {
    match n {
        1 => "1 minute".to_owned(),
        n if n % 60 == 0 && n > 60 => format!("{} hours", n / 60),
        60 => "1 hour".to_owned(),
        n => format!("{n} minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_step_by_1024_and_say_one_decimal_from_a_kilobyte_up() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KB");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(1_048_576), "1.0 MB");
        assert_eq!(bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
        assert_eq!(bytes(5 * 1024u64.pow(4)), "5.0 TB");
        assert_eq!(
            bytes(u64::MAX),
            "16384.0 PB",
            "past the last unit it keeps counting in it"
        );
    }

    #[test]
    fn a_rate_has_three_significant_figures() {
        assert_eq!(rate(0), "0 B/s");
        assert_eq!(rate(512), "512 B/s");
        assert_eq!(rate(2048), "2.00 KB/s");
        assert_eq!(rate(962_970), "940 KB/s", "not 940.4 KB/s");
        assert_eq!(rate(1_289_748), "1.23 MB/s");
        assert_eq!(rate(12_897_485), "12.3 MB/s");
        assert_eq!(rate(128_974_848), "123 MB/s");
        assert_eq!(rate(10_234), "9.99 KB/s");
        assert_eq!(rate(10_236), "10.0 KB/s", "9.996 rounds up a place");
        assert_eq!(rate(102_348), "99.9 KB/s");
        assert_eq!(rate(102_349), "100 KB/s", "99.95 rounds up a place");
        assert_eq!(
            rate(1_048_575),
            "1024 KB/s",
            "under a megabyte stays in kilobytes"
        );
    }

    #[test]
    fn a_time_is_hours_minutes_and_seconds_and_days_after_a_day() {
        assert_eq!(duration(0), "0:00:00");
        assert_eq!(duration(201), "0:03:21");
        assert_eq!(duration(3 * 3600 + 5), "3:00:05");
        assert_eq!(duration(86_399), "23:59:59");
        assert_eq!(duration(86_400), "1d 00:00:00");
        assert_eq!(duration(2 * 86_400 + 5 * 3600), "2d 05:00:00");
    }

    #[test]
    fn progress_is_in_tenths_of_a_percent_and_never_past_the_whole() {
        assert_eq!(permille(0, 100), 0);
        assert_eq!(permille(432, 1000), 432);
        assert_eq!(permille(1, 3), 333);
        assert_eq!(
            permille(150, 100),
            1000,
            "more done than the size is all done"
        );
        assert_eq!(permille(5, 0), 0, "no size, no progress");
        assert_eq!(permille(u64::MAX, u64::MAX), 1000);
        assert_eq!(percent(432), "43.2%");
        assert_eq!(percent(1000), "100.0%");
        assert_eq!(percent(0), "0.0%");
    }

    #[test]
    fn minutes_are_said_the_way_a_person_says_them() {
        assert_eq!(minutes(1), "1 minute");
        assert_eq!(minutes(15), "15 minutes");
        assert_eq!(minutes(60), "1 hour");
        assert_eq!(minutes(120), "2 hours");
        assert_eq!(minutes(90), "90 minutes");
    }
}
