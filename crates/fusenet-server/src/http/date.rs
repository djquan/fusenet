//! Dates as Prowlarr's JSON writes and reads them: the `DateTime` of .NET, `2023-11-14T22:13:20Z`.

use fusenet_newznab::{civil_from_days, days_from_civil};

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

/// The seconds after the epoch that a client's date names: `2023-11-14`, or
/// `2023-11-14T22:13:20`, with a fraction of a second, and `Z` or `+hh:mm` (no zone is UTC).
/// ASP.NET binds all of these to a `DateTime`, and Prowlarr's own UI sends the fraction and `Z`.
pub fn parse(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = |from: usize, to: usize| -> Option<u32> {
        let part = text.get(from..to)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let byte_is = |at: usize, wanted: u8| (text.as_bytes().get(at) == Some(&wanted)).then_some(());
    let year = i32::try_from(digits(0, 4)?).ok()?;
    byte_is(4, b'-')?;
    let month = digits(5, 7)?;
    byte_is(7, b'-')?;
    let day = digits(8, 10)?;
    let days = days_from_civil(year, month, day);
    if !(1..=12).contains(&month) || civil_from_days(days) != (year, month, day) {
        return None;
    }
    let mut rest = &text[10..];
    let mut seconds = 0;
    if !rest.is_empty() {
        byte_is(10, b'T').or_else(|| byte_is(10, b' '))?;
        let (hour, minute, second) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
        byte_is(13, b':')?;
        byte_is(16, b':')?;
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        seconds = i64::from(hour * 3600 + minute * 60 + second);
        rest = &text[19..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let length = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if length == 0 {
                return None;
            }
            rest = &fraction[length..];
        }
    }
    let offset = match rest.as_bytes() {
        b"" | b"Z" | b"z" => 0,
        [direction @ (b'+' | b'-'), h1, h2, b':', m1, m2]
            if [h1, h2, m1, m2].iter().all(|byte| byte.is_ascii_digit()) =>
        {
            let hours = i64::from((h1 - b'0') * 10 + (h2 - b'0'));
            let minutes = i64::from((m1 - b'0') * 10 + (m2 - b'0'));
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 3600 + minutes * 60;
            if *direction == b'+' { offset } else { -offset }
        }
        _ => return None,
    };
    Some(days * 86_400 + seconds - offset)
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

    #[test]
    fn what_is_written_is_read_back() {
        for secs in [
            0,
            1,
            86_399,
            86_400,
            951_782_400,
            1_700_000_000,
            4_102_444_800,
            -86_400,
        ] {
            assert_eq!(parse(&iso8601(secs)), Some(secs), "{secs}");
        }
    }

    #[test]
    fn a_date_and_a_time_in_every_form_a_client_sends() {
        let at = Some(1_700_000_000);
        for text in [
            "2023-11-14T22:13:20Z",
            "2023-11-14T22:13:20",
            "2023-11-14 22:13:20Z",
            "2023-11-14T22:13:20.000Z",
            "2023-11-14T22:13:20.9876543Z",
            "2023-11-14T22:13:20+00:00",
            "2023-11-15T00:13:20+02:00",
            "2023-11-14T17:13:20-05:00",
            " 2023-11-14T22:13:20Z ",
        ] {
            assert_eq!(parse(text), at, "{text}");
        }
        assert_eq!(parse("2023-11-14"), Some(1_699_920_000));
        assert_eq!(parse("1970-01-01"), Some(0));
    }

    #[test]
    fn text_that_is_no_date_is_refused() {
        for text in [
            "",
            "yesterday",
            "2023",
            "2023-11",
            "2023-13-01",
            "2023-00-10",
            "2023-02-30",
            "2023-11-14T25:00:00Z",
            "2023-11-14T22:60:00Z",
            "2023-11-14T22:13:60Z",
            "2023-11-14T22:13Z",
            "2023-11-14T22:13:20.Z",
            "2023-11-14T22:13:20+0200",
            "2023-11-14T22:13:20+24:00",
            "2023-11-14T22:13:20 UTC",
            "2023-11-14T22:13:20Zjunk",
            "2023/11/14",
            "14-11-2023",
            "２０２３-11-14",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }
}
