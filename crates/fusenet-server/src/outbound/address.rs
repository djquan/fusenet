//! The address classes of HP12, by hand over `std::net`, because Rust's `is_global` is unstable.
//!
//! An address is [`Never`](Class::Never) reachable, [`Private`](Class::Private) (reachable with
//! an opt-in) or [`Public`](Class::Public). An IPv4 address embedded in an IPv6 one is
//! classified as the IPv4 address, whichever way the address was written:
//!
//! | Form | Range | The IPv4 address is |
//! | --- | --- | --- |
//! | IPv4-mapped | `::ffff:0:0/96` | the last 32 bits |
//! | IPv4-compatible | `::/96` | the last 32 bits |
//! | NAT64 | `64:ff9b::/96` | the last 32 bits |
//! | NAT64, local use | `64:ff9b:1::/48` | bits 48 to 63 and 72 to 87 (RFC 6052, section 2.2) |
//! | 6to4 | `2002::/16` | bits 16 to 47 |

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use reqwest::Url;

/// Where a connection to an address would go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Nobody may reach it: cloud metadata, link-local, multicast, reserved and documentation
    /// ranges, and the unspecified address.
    Never,
    /// This machine or a private network. Reachable only where HP12's opt-in table says so.
    Private,
    /// Everything else.
    Public,
}

/// The class of `address`, after unwrapping an embedded IPv4 address.
pub fn classify(address: IpAddr) -> Class {
    match address {
        IpAddr::V4(address) => classify_v4(address),
        IpAddr::V6(address) => classify_v6(address),
    }
}

/// The address a URL's host is, when the host is an address and not a name. The URL parser has
/// already made `2130706433`, `0x7f.1`, `0177.0.0.1` and `127.1` into `127.0.0.1`, so this is
/// the address the connection would go to.
pub fn host_address(url: &Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    let host = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    host.parse().ok()
}

use Class::{Never, Private};

/// `(network, prefix length, class)`. The rows do not overlap, and what no row holds is public.
/// `240.0.0.0/4` holds `255.255.255.255`.
const V4: [([u8; 4], u32, Class); 14] = [
    ([0, 0, 0, 0], 8, Never),
    ([169, 254, 0, 0], 16, Never),
    ([192, 0, 0, 0], 24, Never),
    ([192, 0, 2, 0], 24, Never),
    ([198, 18, 0, 0], 15, Never),
    ([198, 51, 100, 0], 24, Never),
    ([203, 0, 113, 0], 24, Never),
    ([224, 0, 0, 0], 4, Never),
    ([240, 0, 0, 0], 4, Never),
    ([127, 0, 0, 0], 8, Private),
    ([10, 0, 0, 0], 8, Private),
    ([172, 16, 0, 0], 12, Private),
    ([192, 168, 0, 0], 16, Private),
    ([100, 64, 0, 0], 10, Private),
];

fn classify_v4(address: Ipv4Addr) -> Class {
    let bits = u32::from(address);
    V4.iter()
        .find(|(network, prefix, _)| {
            let mask = u32::MAX << (32 - prefix);
            bits & mask == u32::from(Ipv4Addr::from(*network)) & mask
        })
        .map_or(Class::Public, |&(_, _, class)| class)
}

fn classify_v6(address: Ipv6Addr) -> Class {
    // The table names these two, and both sit in `::/96`: unwrapped they would be 0.0.0.0 and
    // 0.0.0.1, and `[::1]`, where an app may well be, could never be allowed.
    if address.is_unspecified() {
        return Never;
    }
    if address.is_loopback() {
        return Private;
    }
    if let Some(embedded) = embedded_v4(address) {
        return classify_v4(embedded);
    }
    let [first, second, ..] = address.segments();
    let link_local = first & 0xffc0 == 0xfe80;
    let multicast = first & 0xff00 == 0xff00;
    let teredo = first == 0x2001 && second == 0;
    let documentation = first == 0x2001 && second == 0x0db8;
    if link_local || multicast || teredo || documentation {
        return Never;
    }
    let unique_local = first & 0xfe00 == 0xfc00;
    let site_local = first & 0xffc0 == 0xfec0;
    if unique_local || site_local {
        return Private;
    }
    Class::Public
}

fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let [s0, s1, s2, s3, s4, s5, ..] = address.segments();
    let [
        _,
        _,
        o2,
        o3,
        o4,
        o5,
        o6,
        o7,
        _,
        o9,
        o10,
        _,
        o12,
        o13,
        o14,
        o15,
    ] = address.octets();
    let last_32_bits = Ipv4Addr::new(o12, o13, o14, o15);
    match (s0, s1, s2, s3, s4, s5) {
        (0, 0, 0, 0, 0, 0xffff) | (0, 0, 0, 0, 0, 0) | (0x64, 0xff9b, 0, 0, 0, 0) => {
            Some(last_32_bits)
        }
        (0x64, 0xff9b, 1, ..) => Some(Ipv4Addr::new(o6, o7, o9, o10)),
        (0x2002, ..) => Some(Ipv4Addr::new(o2, o3, o4, o5)),
        _ => None,
    }
}
