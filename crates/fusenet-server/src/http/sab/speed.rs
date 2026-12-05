//! `config&name=speedlimit`: what `value` asks for, read as SABnzbd's `Downloader.limit_speed`
//! reads it, and what rate that comes to once `bandwidth_max` is known.
//!
//! A value is a percent of `bandwidth_max` when it has a `%` or is a number from 1 to 100, so
//! `50`, `50%` and `12.5` are shares and `500K`, `2M` and `101` are bytes a second. `0`, nothing,
//! and text with no number in it lift the limit. `K`, `M`, `G`, `T` and `P` count in 1024s.

use fusenet::ByteRate;

/// The number `sabnzbd.misc.from_units` finds in `text`, times 1024 for each of K, M, G, T, P:
/// the first run of digits with an optional fraction, then an optional unit letter after any
/// white space. Text with no number is 0.
pub fn from_units(text: &str) -> f64 {
    let text = text.trim();
    let bytes = text.as_bytes();
    let Some(start) = bytes.iter().position(u8::is_ascii_digit) else {
        return 0.0;
    };
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let mut end = start + digits(start);
    end += bytes[end..]
        .iter()
        .take_while(|byte| **byte == b'.')
        .count();
    end += digits(end);
    let number: f64 = text[start..end].parse().unwrap_or(0.0);
    let power = match text[end..].trim_start().bytes().next() {
        Some(b'K' | b'k') => 1,
        Some(b'M' | b'm') => 2,
        Some(b'G' | b'g') => 3,
        Some(b'T' | b't') => 4,
        Some(b'P' | b'p') => 5,
        _ => 0,
    };
    number * 1024f64.powi(power)
}

/// What a `speedlimit` request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedLimit {
    /// No limit.
    Off,
    /// This share of `bandwidth_max`, in hundredths of a percent.
    Percent(u64),
    /// Bytes a second.
    Absolute(ByteRate),
}

/// What a request comes to once the maximum is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// The rate to run at, or none.
    Rate(Option<ByteRate>),
    /// A percent was asked for and there is no `bandwidth_max` to take it of.
    NeedsMaximum,
}

fn saturating(value: f64) -> u64 {
    if value.is_finite() && value > 0.0 {
        value.round() as u64
    } else {
        0
    }
}

impl SpeedLimit {
    /// `value` as `limit_speed` reads it.
    pub fn parse(value: &str) -> Self {
        let number = from_units(value);
        if value.contains('%') || (0.0 < number && number < 101.0) {
            let hundredths = saturating(from_units(value.trim_matches([' ', '%'])) * 100.0);
            return if hundredths == 0 {
                Self::Off
            } else {
                Self::Percent(hundredths)
            };
        }
        ByteRate::new(saturating(number)).map_or(Self::Off, Self::Absolute)
    }

    /// The rate this is, given what 100 percent is. A percent that comes to less than a byte a
    /// second is a byte a second, since no rate is 0.
    pub fn resolve(self, bandwidth_max: Option<ByteRate>) -> Resolved {
        match self {
            Self::Off => Resolved::Rate(None),
            Self::Absolute(rate) => Resolved::Rate(Some(rate)),
            Self::Percent(hundredths) => match bandwidth_max {
                None => Resolved::NeedsMaximum,
                Some(max) => {
                    let bytes =
                        u128::from(max.bytes_per_second()) * u128::from(hundredths) / 10_000;
                    Resolved::Rate(ByteRate::new(
                        u64::try_from(bytes).unwrap_or(u64::MAX).max(1),
                    ))
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(bytes: u64) -> ByteRate {
        ByteRate::new(bytes).unwrap()
    }

    #[test]
    fn units_count_in_1024s_with_the_unit_after_the_number_and_any_white_space() {
        for (text, bytes) in [
            ("2M", 2.0 * 1_048_576.0),
            ("2m", 2.0 * 1_048_576.0),
            ("500K", 512_000.0),
            ("1.5G", 1.5 * 1_073_741_824.0),
            ("2 MB", 2.0 * 1_048_576.0),
            ("1T", 1_099_511_627_776.0),
            ("1P", 1_125_899_906_842_624.0),
            ("50", 50.0),
            ("  7  ", 7.0),
            ("1.5.2", 1.5),
            ("x40y", 40.0),
        ] {
            assert_eq!(from_units(text), bytes, "{text:?}");
        }
    }

    #[test]
    fn text_with_no_number_or_an_unreadable_one_is_zero() {
        for text in ["", "abc", "%", "M", "5..3", "-"] {
            assert_eq!(from_units(text), 0.0, "{text:?}");
        }
    }

    #[test]
    fn a_number_from_1_to_100_or_one_with_a_percent_sign_is_a_share() {
        for (text, hundredths) in [
            ("50", 5_000),
            ("50%", 5_000),
            (" 50 % ", 5_000),
            ("1", 100),
            ("100", 10_000),
            ("12.5", 1_250),
            ("12.5%", 1_250),
            ("150%", 15_000),
            ("0.5", 50),
        ] {
            assert_eq!(
                SpeedLimit::parse(text),
                SpeedLimit::Percent(hundredths),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_number_over_100_or_with_a_unit_is_bytes_a_second() {
        for (text, bytes) in [
            ("101", 101),
            ("500", 500),
            ("2M", 2_097_152),
            ("500K", 512_000),
            ("1000000", 1_000_000),
            ("100K", 102_400),
        ] {
            assert_eq!(
                SpeedLimit::parse(text),
                SpeedLimit::Absolute(rate(bytes)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn zero_nothing_and_words_lift_the_limit() {
        for text in ["0", "", "  ", "off", "0%", "0K", "none"] {
            assert_eq!(SpeedLimit::parse(text), SpeedLimit::Off, "{text:?}");
        }
    }

    #[test]
    fn a_share_is_of_bandwidth_max_and_an_absolute_rate_is_its_own() {
        let max = Some(rate(1_000_000));
        let share = |text: &str| SpeedLimit::parse(text).resolve(max);
        assert_eq!(share("50"), Resolved::Rate(Some(rate(500_000))));
        assert_eq!(share("12.5%"), Resolved::Rate(Some(rate(125_000))));
        assert_eq!(share("150%"), Resolved::Rate(Some(rate(1_500_000))));
        assert_eq!(share("2M"), Resolved::Rate(Some(rate(2_097_152))));
        assert_eq!(share("0"), Resolved::Rate(None));
        assert_eq!(
            SpeedLimit::parse("2M").resolve(None),
            Resolved::Rate(Some(rate(2_097_152)))
        );
        assert_eq!(SpeedLimit::parse("0").resolve(None), Resolved::Rate(None));
    }

    #[test]
    fn a_share_with_no_maximum_is_not_a_rate() {
        assert_eq!(
            SpeedLimit::parse("50").resolve(None),
            Resolved::NeedsMaximum
        );
        assert_eq!(
            SpeedLimit::parse("50%").resolve(None),
            Resolved::NeedsMaximum
        );
    }

    #[test]
    fn a_share_too_small_for_a_byte_is_a_byte_and_a_huge_one_does_not_overflow() {
        assert_eq!(
            SpeedLimit::parse("1").resolve(Some(rate(10))),
            Resolved::Rate(Some(rate(1)))
        );
        let huge = Some(rate(u64::MAX));
        assert_eq!(
            SpeedLimit::parse("9999999999999%").resolve(huge),
            Resolved::Rate(Some(rate(u64::MAX)))
        );
    }
}
