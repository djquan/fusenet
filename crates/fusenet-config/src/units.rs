//! Rates, sizes and durations as the file writes them.

use std::time::Duration;

use fusenet::ByteRate;

use crate::error::ValueError;

/// A number of bytes, like `10GB`. Zero is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteSize(u64);

impl ByteSize {
    /// A size of `bytes`.
    pub fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The size in bytes.
    pub fn bytes(self) -> u64 {
        self.0
    }
}

/// What a quantity is called in a message, and what a bare unit means for it.
struct Kind {
    noun: &'static str,
    plural: &'static str,
    example: &'static str,
    /// A rate may end in `/s` or `ps`; a size may not.
    per_second: bool,
    /// The smallest value that makes sense: a rate of 0 would mean "never download".
    least: u64,
}

const RATE: Kind = Kind {
    noun: "rate",
    plural: "rates",
    example: "50MB/s",
    per_second: true,
    least: 1,
};

const SIZE: Kind = Kind {
    noun: "size",
    plural: "sizes",
    example: "10GB",
    per_second: false,
    least: 0,
};

/// `50MB/s`, `1.5 MiB/s`, `800k`, `1000000`. KB, MB and GB are powers of 1000; KiB, MiB and
/// GiB powers of 1024. The prefix's case does not matter, but the `B` must be uppercase: a
/// lowercase `b`, or `bit`, means bits, as in a link speed like `100Mbps`, and is refused with
/// the rate in bytes, since read as bytes it would be 8 times the rate meant. A bare number,
/// or a decimal prefix alone (`800k`), is bytes per second.
pub fn parse_rate(text: &str) -> Result<ByteRate, ValueError> {
    let bytes = quantity(text, &RATE)?;
    ByteRate::new(bytes).ok_or_else(|| ValueError::new(format!("`{text}` is not a usable rate")))
}

/// `10GB`, `1.5 GiB`, `500M`, `0`. The units are the rates' without the `/s`, and a size in bits
/// is refused the same way.
pub fn parse_size(text: &str) -> Result<ByteSize, ValueError> {
    quantity(text, &SIZE).map(ByteSize)
}

/// `500ms`, `15s`, `2m`, `1h`: a whole number and a unit. Zero is refused.
pub fn parse_duration(text: &str) -> Result<Duration, ValueError> {
    let bad = || ValueError::new(format!("`{text}` is not a duration like 15s"));
    let trimmed = text.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(bad)?;
    let (number, unit) = trimmed.split_at(split);
    let number: u64 = number.parse().map_err(|_| bad())?;
    let millis = match unit.trim().to_ascii_lowercase().as_str() {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return Err(bad()),
    };
    match number.checked_mul(millis) {
        Some(0) | None => Err(ValueError::new(format!(
            "`{text}` is not a usable duration"
        ))),
        Some(millis) => Ok(Duration::from_millis(millis)),
    }
}

fn quantity(text: &str, kind: &Kind) -> Result<u64, ValueError> {
    let trimmed = text.trim();
    let without_time = if kind.per_second {
        strip_suffix_ignoring_case(trimmed, "/s")
            .or_else(|| strip_suffix_ignoring_case(trimmed, "ps"))
            .unwrap_or(trimmed)
    } else {
        trimmed
    }
    .trim_end();
    let split = without_time
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(without_time.len());
    let (number, unit) = without_time.split_at(split);
    let not_a = || {
        ValueError::new(format!(
            "`{text}` is not a {} like {}",
            kind.noun, kind.example
        ))
    };
    if number.is_empty() {
        return Err(not_a());
    }
    let unit = unit.trim();
    let (family, prefix, rest) = prefix_of(unit);
    let in_bits = match rest {
        "B" => false,
        "" if !prefix.symbol.ends_with('i') => false,
        "b" => true,
        _ if rest.eq_ignore_ascii_case("bit") || rest.eq_ignore_ascii_case("bits") => true,
        _ => {
            return Err(ValueError::new(format!(
                "`{text}` has an unknown unit `{unit}`; use B, KB, MB, GB, KiB, MiB or GiB"
            )));
        }
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if (whole.is_empty() && fraction.is_empty()) || fraction.contains('.') {
        return Err(not_a());
    }
    let unusable = || ValueError::new(format!("`{text}` is not a usable {}", kind.noun));
    if in_bits {
        let bits = number.parse::<f64>().map_err(|_| not_a())? * prefix.scale as f64;
        let bytes = bits / 8.0;
        if bytes < kind.least as f64 || bytes > u64::MAX as f64 {
            return Err(unusable());
        }
        return Err(ValueError::new(format!(
            "`{text}` is {}; {} are in bytes, so write {}",
            prefix.bits,
            kind.plural,
            written_in(family, bytes, kind)
        )));
    }
    let scale = prefix.scale;
    // Multiply from the last decimal place back towards the point. The carry is
    // always below the scale, however many digits follow the point.
    let carry = fraction.bytes().rev().fold(0, |carry, digit| {
        (u64::from(digit - b'0') * scale + carry) / 10
    });
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u64>().map_err(|_| unusable())?
    };
    whole
        .checked_mul(scale)
        .and_then(|n| n.checked_add(carry))
        .filter(|bytes| *bytes >= kind.least)
        .ok_or_else(unusable)
}

/// A unit prefix: how a byte unit writes it, what it multiplies by, and the name of the bits
/// it makes.
#[derive(Clone, Copy)]
struct Prefix {
    symbol: &'static str,
    scale: u64,
    bits: &'static str,
}

/// The prefixes of one family of units, smallest first.
type Family = [Prefix; 4];

const fn prefix(symbol: &'static str, scale: u64, bits: &'static str) -> Prefix {
    Prefix {
        symbol,
        scale,
        bits,
    }
}

const DECIMAL: Family = [
    prefix("", 1, "bits"),
    prefix("K", 1_000, "kilobits"),
    prefix("M", 1_000_000, "megabits"),
    prefix("G", 1_000_000_000, "gigabits"),
];

const BINARY: Family = [
    prefix("", 1, "bits"),
    prefix("Ki", 1024, "kibibits"),
    prefix("Mi", 1024 * 1024, "mebibits"),
    prefix("Gi", 1024 * 1024 * 1024, "gibibits"),
];

/// The prefix `unit` starts with, in any case, its family, and the rest of `unit`.
fn prefix_of(unit: &str) -> (&'static Family, Prefix, &str) {
    for family in [&BINARY, &DECIMAL] {
        for prefix in &family[1..] {
            if let Some((start, rest)) = unit.split_at_checked(prefix.symbol.len())
                && start.eq_ignore_ascii_case(prefix.symbol)
            {
                return (family, *prefix, rest);
            }
        }
    }
    (&DECIMAL, DECIMAL[0], unit)
}

/// `bytes` in the largest unit of `family` it fills, like `12.5MB/s`.
fn written_in(family: &Family, bytes: f64, kind: &Kind) -> String {
    let unit = family
        .iter()
        .rev()
        .find(|prefix| bytes >= prefix.scale as f64)
        .unwrap_or(&family[0]);
    let number = format!("{:.3}", bytes / unit.scale as f64);
    let number = number.trim_end_matches('0').trim_end_matches('.');
    let per_second = if kind.per_second { "/s" } else { "" };
    format!("{number}{}B{per_second}", unit.symbol)
}

fn strip_suffix_ignoring_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(text.len().checked_sub(suffix.len())?)?;
    tail.eq_ignore_ascii_case(suffix).then_some(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_limits_keep_every_whole_byte() {
        for (text, expected) in [
            ("1.001k", 1001),
            (".5KiB", 512),
            ("1.B", 1),
            ("0.99999999999999999999999999999999999999MiB", 1_048_575),
            ("9007199254740993B", 9_007_199_254_740_993),
            ("18446744073.709551615GB", u64::MAX),
        ] {
            assert_eq!(parse_size(text).unwrap().bytes(), expected, "{text}");
            assert_eq!(
                parse_rate(text).unwrap().bytes_per_second(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_limit_one_byte_too_large_is_refused() {
        for text in ["18446744073709551616", "18446744073.709551616GB"] {
            assert!(parse_size(text).is_err(), "{text}");
            assert!(parse_rate(text).is_err(), "{text}");
        }
    }

    #[test]
    fn rates_parse_with_decimal_and_binary_units() {
        let bytes = |text: &str| parse_rate(text).unwrap().bytes_per_second();
        assert_eq!(bytes("50MB/s"), 50_000_000);
        assert_eq!(bytes("50 mB/s"), 50_000_000);
        assert_eq!(bytes("1.5MiB/s"), 1_572_864);
        assert_eq!(bytes("800k"), 800_000);
        assert_eq!(bytes("800K/s"), 800_000);
        assert_eq!(bytes("2GiB"), 2_147_483_648);
        assert_eq!(bytes("2gIB"), 2_147_483_648);
        assert_eq!(bytes("1000000"), 1_000_000);
        assert_eq!(bytes("100B/s"), 100);
        assert_eq!(bytes("100KB/s"), 100_000);
        assert_eq!(bytes("100kBps"), 100_000);
        assert_eq!(bytes("100KiBps"), 102_400);
        assert_eq!(bytes("5MBPS"), 5_000_000);
        for bad in [
            "",
            "MB",
            "0",
            "0MB/s",
            "-5MB/s",
            "12 parsecs",
            "1.2.3MB",
            "inf",
            "800Ki",
            "0Mbps",
            "4bps",
        ] {
            assert!(parse_rate(bad).is_err(), "{bad:?}");
        }
    }

    /// A link speed is quoted in bits; read as bytes it would be 8 times the rate meant.
    #[test]
    fn rates_in_bits_are_refused_with_the_rate_in_bytes() {
        let cases = [
            ("100Mbps", "megabits", "12.5MB/s", 12_500_000),
            ("8Mb/s", "megabits", "1MB/s", 1_000_000),
            ("50 mb/s", "megabits", "6.25MB/s", 6_250_000),
            ("100kbps", "kilobits", "12.5KB/s", 12_500),
            ("1Gbit/s", "gigabits", "125MB/s", 125_000_000),
            ("2 GBits", "gigabits", "250MB/s", 250_000_000),
            ("1Mibps", "mebibits", "128KiB/s", 131_072),
            ("800bps", "bits", "100B/s", 100),
            ("800b", "bits", "100B/s", 100),
        ];
        for (text, unit, bytes, per_second) in cases {
            let error = parse_rate(text)
                .err()
                .unwrap_or_else(|| panic!("{text} parsed"));
            assert_eq!(
                error.to_string(),
                format!("`{text}` is {unit}; rates are in bytes, so write {bytes}")
            );
            assert_eq!(
                parse_rate(bytes).unwrap().bytes_per_second(),
                per_second,
                "{text}"
            );
        }
    }

    #[test]
    fn sizes_use_the_units_of_rates_without_the_time_and_allow_zero() {
        let bytes = |text: &str| parse_size(text).unwrap().bytes();
        assert_eq!(bytes("10GB"), 10_000_000_000);
        assert_eq!(bytes("10 gB"), 10_000_000_000);
        assert_eq!(bytes("1.5GiB"), 1_610_612_736);
        assert_eq!(bytes("500M"), 500_000_000);
        assert_eq!(bytes("2048"), 2048);
        assert_eq!(bytes("0"), 0);
        assert_eq!(bytes("0B"), 0);
        for bad in ["", "GB", "10GB/s", "10 parsecs", "-1GB", "1.2.3GB", "inf"] {
            assert!(parse_size(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_size("fast").unwrap_err().to_string(),
            "`fast` is not a size like 10GB"
        );
        assert_eq!(
            parse_size("10Gb").unwrap_err().to_string(),
            "`10Gb` is gigabits; sizes are in bytes, so write 1.25GB"
        );
    }

    #[test]
    fn durations_are_a_whole_number_and_a_unit() {
        assert_eq!(parse_duration("15s").unwrap(), Duration::from_secs(15));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_duration(" 1 H ").unwrap(), Duration::from_secs(3600));
        for bad in [
            "",
            "15",
            "s",
            "1.5s",
            "-1s",
            "0s",
            "15 parsecs",
            "18446744073709551615h",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_duration("15").unwrap_err().to_string(),
            "`15` is not a duration like 15s"
        );
    }
}
