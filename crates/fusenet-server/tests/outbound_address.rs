//! HP12's address classes: one test per row of the table, one per embedded-IPv4 form, and the
//! odd spellings of a host that the URL parser turns into an address.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::IpAddr;

use fusenet_server::outbound::{Class, classify, host_address};
use reqwest::Url;

fn class(text: &str) -> Class {
    classify(text.parse::<IpAddr>().unwrap_or_else(|_| panic!("{text}")))
}

/// A row of the table: every address in `inside` has `class`, and each address of `outside` has
/// the class beside it, so a range that is a bit too wide or a bit too narrow fails.
macro_rules! row {
    ($name:ident, $class:expr, [$($inside:expr),+ $(,)?], [$(($outside:expr, $beside:expr)),* $(,)?]) => {
        #[test]
        fn $name() {
            for text in [$($inside),+] {
                assert_eq!(class(text), $class, "{text} is inside the row");
            }
            $(assert_eq!(class($outside), $beside, "{} is beside the row", $outside);)*
        }
    };
}

use Class::{Never, Private, Public};

// Never, IPv4.
row!(
    v4_0_0_0_0_8_is_never,
    Never,
    ["0.0.0.0", "0.0.0.1", "0.255.255.255"],
    [("1.0.0.0", Public)]
);
row!(
    v4_169_254_0_0_16_is_never,
    Never,
    ["169.254.0.0", "169.254.169.254", "169.254.255.255"],
    [("169.253.255.255", Public), ("169.255.0.0", Public)]
);
row!(
    v4_192_0_0_0_24_is_never,
    Never,
    ["192.0.0.0", "192.0.0.255"],
    [("191.255.255.255", Public), ("192.0.1.0", Public)]
);
row!(
    v4_192_0_2_0_24_is_never,
    Never,
    ["192.0.2.0", "192.0.2.255"],
    [("192.0.1.255", Public), ("192.0.3.0", Public)]
);
row!(
    v4_198_18_0_0_15_is_never,
    Never,
    ["198.18.0.0", "198.19.255.255"],
    [("198.17.255.255", Public), ("198.20.0.0", Public)]
);
row!(
    v4_198_51_100_0_24_is_never,
    Never,
    ["198.51.100.0", "198.51.100.255"],
    [("198.51.99.255", Public), ("198.51.101.0", Public)]
);
row!(
    v4_203_0_113_0_24_is_never,
    Never,
    ["203.0.113.0", "203.0.113.255"],
    [("203.0.112.255", Public), ("203.0.114.0", Public)]
);
row!(
    v4_224_0_0_0_4_is_never,
    Never,
    ["224.0.0.0", "224.0.0.251", "239.255.255.255"],
    [("223.255.255.255", Public)]
);
row!(
    v4_240_0_0_0_4_is_never,
    Never,
    ["240.0.0.0", "250.1.2.3", "255.255.255.254"],
    [("239.255.255.255", Never)]
);
row!(
    v4_255_255_255_255_is_never,
    Never,
    ["255.255.255.255"],
    [("255.255.255.254", Never)]
);

// Private, IPv4.
row!(
    v4_127_0_0_0_8_is_private,
    Private,
    ["127.0.0.0", "127.0.0.1", "127.255.255.255"],
    [("126.255.255.255", Public), ("128.0.0.0", Public)]
);
row!(
    v4_10_0_0_0_8_is_private,
    Private,
    ["10.0.0.0", "10.1.2.3", "10.255.255.255"],
    [("9.255.255.255", Public), ("11.0.0.0", Public)]
);
row!(
    v4_172_16_0_0_12_is_private,
    Private,
    ["172.16.0.0", "172.20.1.1", "172.31.255.255"],
    [("172.15.255.255", Public), ("172.32.0.0", Public)]
);
row!(
    v4_192_168_0_0_16_is_private,
    Private,
    ["192.168.0.0", "192.168.1.9", "192.168.255.255"],
    [("192.167.255.255", Public), ("192.169.0.0", Public)]
);
row!(
    v4_100_64_0_0_10_is_private,
    Private,
    ["100.64.0.0", "100.100.100.100", "100.127.255.255"],
    [("100.63.255.255", Public), ("100.128.0.0", Public)]
);

row!(
    v4_everything_else_is_public,
    Public,
    [
        "8.8.8.8",
        "1.1.1.1",
        "93.184.216.34",
        "172.217.0.1",
        "192.0.3.1",
        "198.50.0.1",
        "223.1.2.3"
    ],
    []
);

// Never, IPv6.
row!(v6_unspecified_is_never, Never, ["::"], []);
row!(
    v6_fe80_10_is_never,
    Never,
    [
        "fe80::",
        "fe80::1",
        "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [
        ("fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Public),
        ("fec0::", Private)
    ]
);
row!(
    v6_ff00_8_is_never,
    Never,
    [
        "ff00::",
        "ff02::1",
        "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [("feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Private)]
);
row!(
    v6_teredo_2001_32_is_never,
    Never,
    [
        "2001::",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2001:0:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [
        ("2001:1::", Public),
        ("2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Public)
    ]
);
row!(
    v6_documentation_2001_db8_32_is_never,
    Never,
    [
        "2001:db8::",
        "2001:db8::1",
        "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [
        ("2001:db7:ffff:ffff:ffff:ffff:ffff:ffff", Public),
        ("2001:db9::", Public)
    ]
);

// Private, IPv6.
row!(v6_loopback_is_private, Private, ["::1"], []);
row!(
    v6_fc00_7_is_private,
    Private,
    [
        "fc00::",
        "fd12:3456:789a::1",
        "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [
        ("fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Public),
        ("fe00::", Public)
    ]
);
row!(
    v6_fec0_10_is_private,
    Private,
    [
        "fec0::",
        "fec0::1",
        "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"
    ],
    [
        ("febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff", Never),
        ("ff00::", Never)
    ]
);

row!(
    v6_everything_else_is_public,
    Public,
    [
        "2606:4700:4700::1111",
        "2a00:1450:4001:81b::200e",
        "2001:4860:4860::8888",
        "2400::1"
    ],
    []
);

// An embedded IPv4 address is classified as IPv4: 127.0.0.1 is private, 169.254.169.254 is
// never, 8.8.8.8 is public.

row!(
    v6_ipv4_mapped_is_the_ipv4_address,
    Private,
    [
        "::ffff:127.0.0.1",
        "::ffff:7f00:1",
        "::ffff:10.1.2.3",
        "::ffff:192.168.1.9",
        "::ffff:100.64.0.1"
    ],
    [
        ("::ffff:8.8.8.8", Public),
        ("::ffff:169.254.169.254", Never),
        ("::ffff:0.0.0.0", Never),
        ("::ffff:224.0.0.1", Never)
    ]
);

row!(
    v6_ipv4_compatible_is_the_ipv4_address,
    Private,
    ["::127.0.0.1", "::7f00:1", "::10.1.2.3"],
    [
        ("::8.8.8.8", Public),
        ("::169.254.169.254", Never),
        ("::0.0.0.2", Never)
    ]
);

#[test]
fn the_unspecified_and_loopback_addresses_are_not_unwrapped_as_ipv4_compatible() {
    // `::` and `::1` sit inside `::/96`, but the table names them: unwrapped they would be
    // 0.0.0.0 (never) and 0.0.0.1 (never), and an app on `[::1]` could not be reached.
    assert_eq!(class("::"), Never);
    assert_eq!(class("::1"), Private);
}

row!(
    v6_nat64_64_ff9b_96_is_the_ipv4_address,
    Private,
    ["64:ff9b::127.0.0.1", "64:ff9b::7f00:1", "64:ff9b::10.0.0.1"],
    [
        ("64:ff9b::8.8.8.8", Public),
        ("64:ff9b::a9fe:a9fe", Never),
        ("64:ff9b::0.0.0.0", Never)
    ]
);

#[test]
fn nat64_outside_the_96_prefix_is_not_unwrapped() {
    // Bits 64 to 95 are not all zero, so this is not `64:ff9b::/96`.
    assert_eq!(class("64:ff9b::1:0:0"), Public);
    assert_eq!(class("64:ff9a::7f00:1"), Public);
}

// RFC 6052 section 2.2 puts the address of a /48 prefix in bits 48 to 63 and 72 to 87, skipping
// the u octet (64 to 71). 192.0.2.33 is `2001:db8:122:c000:2:2100::` for the prefix
// `2001:db8:122::/48` in the RFC's own table, so the same bits follow `64:ff9b:1::/48`.
row!(
    v6_nat64_64_ff9b_1_48_is_the_ipv4_address_by_rfc_6052,
    Private,
    ["64:ff9b:1:7f00:0:100::", "64:ff9b:1:a00:0:100::"],
    [
        ("64:ff9b:1:808:8:800::", Public),
        ("64:ff9b:1:a9fe:a9:fe00::", Never),
        ("64:ff9b:1:c000:2:2100::", Never),
        ("64:ff9b:2::1", Public)
    ]
);

row!(
    v6_6to4_2002_16_is_the_ipv4_address,
    Private,
    [
        "2002:7f00:1::",
        "2002:7f00:1::1",
        "2002:a00:1::",
        "2002:c0a8:109::"
    ],
    [
        ("2002:808:808::", Public),
        ("2002:a9fe:a9fe::1", Never),
        ("2003::", Public)
    ]
);

// What the URL parser and the resolver make of a host.

fn literal(url: &str) -> Option<IpAddr> {
    host_address(&Url::parse(url).unwrap_or_else(|error| panic!("{url}: {error}")))
}

fn ip(text: &str) -> Option<IpAddr> {
    Some(text.parse().unwrap())
}

#[test]
fn every_spelling_of_127_0_0_1_is_the_address_the_url_parser_makes_of_it() {
    for url in [
        "http://127.0.0.1/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://0x7f.1/",
        "http://0177.0.0.1/",
        "http://017700000001/",
        "http://127.1/",
        "http://127.0.1/",
        "http://127.0.0.1./",
        "http://0x7f.0x0.0x0.0x1/",
        "http://127.0.0.1:8080/",
    ] {
        assert_eq!(literal(url), ip("127.0.0.1"), "{url}");
    }
}

#[test]
fn the_other_odd_ipv4_spellings() {
    assert_eq!(literal("http://0/"), ip("0.0.0.0"));
    assert_eq!(literal("http://0.0.0.0/"), ip("0.0.0.0"));
    assert_eq!(literal("http://2852039166/"), ip("169.254.169.254"));
    assert_eq!(literal("http://0xa9fea9fe/"), ip("169.254.169.254"));
    assert_eq!(
        literal("http://0251.0376.0251.0376/"),
        ip("169.254.169.254")
    );
    assert_eq!(
        literal("http://169.254.169.254/latest/meta-data/"),
        ip("169.254.169.254")
    );
    assert_eq!(literal("http://3232235777/"), ip("192.168.1.1"));
}

#[test]
fn ipv6_literals_and_the_forms_that_carry_an_ipv4_address() {
    assert_eq!(literal("http://[::1]/"), ip("::1"));
    assert_eq!(literal("http://[0:0:0:0:0:0:0:1]/"), ip("::1"));
    assert_eq!(
        literal("http://[::ffff:127.0.0.1]/"),
        ip("::ffff:127.0.0.1")
    );
    assert_eq!(
        literal("http://[::ffff:7f00:1]:8080/"),
        ip("::ffff:127.0.0.1")
    );
    assert_eq!(
        literal("http://[0:0:0:0:0:ffff:7f00:1]/"),
        ip("::ffff:127.0.0.1")
    );
    assert_eq!(
        literal("http://[64:ff9b::127.0.0.1]/"),
        ip("64:ff9b::7f00:1")
    );
    assert_eq!(literal("http://[2002:7f00:1::]/"), ip("2002:7f00:1::"));
    assert_eq!(literal("http://[fe80::1]/"), ip("fe80::1"));
}

#[test]
fn a_name_is_not_a_literal() {
    for url in [
        "http://localhost/",
        "http://example.com/",
        "http://127.0.0.1.example.com/",
        "http://nas.lan:7878/",
        "http://1.2.3.4.5.example/",
    ] {
        assert_eq!(literal(url), None, "{url}");
    }
}

#[test]
fn the_classes_follow_the_address_the_parser_made() {
    for (url, expected) in [
        ("http://2130706433/", Private),
        ("http://0x7f.1/", Private),
        ("http://0177.0.0.1/", Private),
        ("http://[::ffff:127.0.0.1]/", Private),
        ("http://[::1]/", Private),
        ("http://0/", Never),
        ("http://0xa9fea9fe/", Never),
        ("http://8.8.8.8/", Public),
        ("http://[2606:4700:4700::1111]/", Public),
    ] {
        let address = literal(url).unwrap();
        assert_eq!(classify(address), expected, "{url}");
    }
}
