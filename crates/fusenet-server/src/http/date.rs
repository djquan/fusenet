//! Dates as Prowlarr's JSON writes and reads them: the `DateTime` of .NET, `2023-11-14T22:13:20Z`.

use fusenet_newznab::civil_from_days;

/// What .NET writes for a date that was never set: the first day of year 1.
pub const UNSET: &str = "0001-01-01T00:00:00Z";

/// `secs` after the epoch, as .NET reads a `DateTime`. `i64::MIN` is a date that was never set.
pub fn iso8601(secs: i64) -> String {
    if secs == i64::MIN {
        return UNSET.to_owned();
    }
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_written_as_dotnet_reads_it() {
        assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(-1), "1969-12-31T23:59:59Z");
        assert_eq!(iso8601(253_402_300_799), "9999-12-31T23:59:59Z");
        assert_eq!(iso8601(i64::MIN), UNSET);
    }
}
