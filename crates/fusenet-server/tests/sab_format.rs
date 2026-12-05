//! The formatters of the SABnzbd answers. Every expected string below was printed by
//! `sabnzbd.misc.to_units` and `%.2f` of 4.5.4 for the same number.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_server::http::sab::format::{age, gib2, units, units_b};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

#[test]
fn units_count_in_1024s_and_show_a_decimal_from_m_up() {
    for (bytes, expected) in [
        (0, "0"),
        (1, "1"),
        (512, "512"),
        (1023, "1023"),
        (KIB, "1 K"),
        (1025, "1 K"),
        (608 * KIB, "608 K"),
        (300 * KIB, "300 K"),
        (MIB - 1, "1024 K"),
        (MIB, "1.0 M"),
        (MIB + MIB / 2, "1.5 M"),
        (47_770_000_000, "44.5 G"),
        (3 * GIB, "3.0 G"),
        (KIB * GIB, "1.0 T"),
        (MIB * GIB, "1.0 P"),
        (1024 * MIB * GIB, "1024.0 P"),
        (u64::MAX, "16384.0 P"),
    ] {
        assert_eq!(units(bytes), expected, "{bytes}");
    }
}

#[test]
fn a_half_rounds_to_even_as_pythons_format_does() {
    assert_eq!(units(1536), "2 K");
    assert_eq!(units(2560), "2 K");
    assert_eq!(units(3584), "4 K");
    assert_eq!(units(1_310_720), "1.2 M");
    assert_eq!(units(1_415_577), "1.3 M");
    assert_eq!(units(1_415_578), "1.4 M");
    assert_eq!(units(1_073_699_880), "1024.0 M");
}

#[test]
fn units_b_adds_the_b_with_a_space_even_below_a_k() {
    for (bytes, expected) in [
        (0, "0 B"),
        (512, "512 B"),
        (KIB, "1 KB"),
        (300 * KIB, "300 KB"),
        (MIB + MIB / 2, "1.5 MB"),
        (3 * GIB, "3.0 GB"),
    ] {
        assert_eq!(units_b(bytes), expected, "{bytes}");
    }
}

#[test]
fn gib2_is_two_decimals_of_gibibytes() {
    for (bytes, expected) in [
        (0, "0.00"),
        (600 * KIB, "0.00"),
        (47_770_000_000, "44.49"),
        (49_040_000_000, "45.67"),
        (3 * GIB, "3.00"),
        (GIB / 2, "0.50"),
    ] {
        assert_eq!(gib2(bytes), expected, "{bytes}");
    }
}

/// `calc_age`: whole days, else whole hours, else whole minutes, each cut and not rounded.
#[test]
fn age_is_days_then_hours_then_minutes_truncated() {
    for (seconds, expected) in [
        (0, "0m"),
        (59, "0m"),
        (60, "1m"),
        (249, "4m"),
        (3599, "59m"),
        (3600, "1h"),
        (5 * 3600 + 3599, "5h"),
        (86_399, "23h"),
        (86_400, "1d"),
        (86_400 * 2 - 1, "1d"),
        (86_400 * 1116 + 5, "1116d"),
    ] {
        assert_eq!(age(seconds), expected, "{seconds}");
    }
}
