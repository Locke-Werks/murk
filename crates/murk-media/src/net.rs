//! Which addresses a link may lead to. A link posted by a stranger must not make
//! this machine talk to itself or to its own network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[cfg(feature = "fetch")]
pub use crate::resolve::{Resolver, install_crypto, literal_ip};

/// Which addresses may be contacted.
pub type Allowed = fn(IpAddr) -> bool;

/// Whether an address is out on the internet, not this machine or its own network.
/// 100.64.0.0/10 counts as private: carriers and VPNs use it inside.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || (a == 100 && b & 0xc0 == 64)
        // Protocol assignments, and the retired 6to4 relays.
        || (a, b, c) == (192, 0, 0)
        || (a, b, c) == (192, 88, 99)
        // Documentation.
        || (a, b, c) == (192, 0, 2)
        || (a, b, c) == (198, 51, 100)
        || (a, b, c) == (203, 0, 113)
        // Benchmarking, which some VPN and proxy tools use for their own addresses.
        || (a == 198 && b & 0xfe == 18)
        // The host's own services, on an Azure machine.
        || ip.octets() == [168, 63, 129, 16]
        // Reserved, and broadcast at the end of it.
        || a >= 240)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| {
        let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
        public_v4(Ipv4Addr::new(a, b, c, d))
    };
    match s {
        // An IPv4 address in IPv6 clothes: mapped, compatible (which covers ::
        // and ::1), translated, behind NAT64, or 6to4. The one inside decides.
        [0, 0, 0, 0, 0, 0xffff | 0, hi, lo] => v4(hi, lo),
        [0, 0, 0, 0, 0xffff, 0, hi, lo] => v4(hi, lo),
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => v4(hi, lo),
        [0x2002, hi, lo, ..] => v4(hi, lo),
        // ISATAP, under any prefix.
        [a, _, _, _, 0 | 0x200, 0x5efe, hi, lo] if a & 0xe000 == 0x2000 => v4(hi, lo),
        // Special assignments: Teredo, which hides an IPv4 address, among them.
        [0x2001, b, ..] if b < 0x200 => false,
        // Documentation.
        [0x2001, 0xdb8, ..] => false,
        [0x3fff, b, ..] if b < 0x1000 => false,
        // Only 2000::/3 has been given out for use on the internet.
        [a, ..] => a & 0xe000 == 0x2000,
    }
}

/// Whether a link may be requested, as far as its text says: it is http or https, its
/// host is clear, and an address standing there as the host is `allowed`. The same goes
/// for each redirect.
///
/// A name passes. Where it leads is known only after the lookup, and what that finds
/// has to be checked with `is_public` too.
///
/// HTTP clients differ in how they read unusual links, so one that could be read in two
/// ways is refused, such as an address written as one number or with leading zeros.
/// `Previewer` asks about the link as its URL parser writes it, where none is left.
pub fn may_fetch(url: &str, allowed: Allowed) -> bool {
    // Some clients drop control characters, which moves the end of the host.
    if url.contains(char::is_control) {
        return false;
    }
    let Some(host) = host_of(url) else {
        return false;
    };
    match host_ip(host) {
        Some(ip) => allowed(ip),
        None => !host.starts_with('[') && !unclear(host),
    }
}

/// The address a host in a link is, `[::1]` or `127.0.0.1`, or `None` for a name.
pub fn host_ip(host: &str) -> Option<IpAddr> {
    match host.strip_prefix('[') {
        Some(v6) => v6.strip_suffix(']')?.parse().ok().map(IpAddr::V6),
        None => host.parse().ok().map(IpAddr::V4),
    }
}

/// The host of a link in lower case, without login and port.
pub(crate) fn host_name(url: &str) -> Option<String> {
    host_of(url).map(str::to_ascii_lowercase)
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    // A backslash is a slash to some clients and not to others.
    if authority.contains('\\') {
        return None;
    }
    let host = match authority.split_once('@') {
        Some((_, host)) if host.contains('@') => return None,
        Some((_, host)) => host,
        None => authority,
    };
    let end = if host.starts_with('[') {
        host.find(']')? + 1
    } else {
        host.find(':').unwrap_or(host.len())
    };
    let (host, port) = host.split_at(end);
    let port_ok = match port.strip_prefix(':') {
        Some(p) => p.is_empty() || (p.bytes().all(|b| b.is_ascii_digit()) && p.len() <= 5),
        None => port.is_empty(),
    };
    (port_ok && !host.is_empty()).then_some(host)
}

/// Whether a host that is no plain address may still be read as one, or as another host.
fn unclear(host: &str) -> bool {
    let odd = |c: char| {
        c == '%'
            || c.is_whitespace()
            // Signs that clients turn into ASCII ones, among them a slash and a colon.
            || matches!(c, '\u{2100}'..='\u{214f}' | '\u{fe00}'..='\u{fe6f}' | '\u{ff00}'..='\u{ff60}')
    };
    if host.contains(odd) {
        return true;
    }
    // Only an address ends in a number. Labels of ignored characters do not count, and
    // the ideographic full stops separate labels too.
    let last = host
        .rsplit(['.', '\u{3002}', '\u{ff61}'])
        .find(|label| label.contains(char::is_alphanumeric))
        .unwrap_or_default();
    if last.is_ascii() {
        let hex = last.strip_prefix("0x").or(last.strip_prefix("0X"));
        last.bytes().all(|b| b.is_ascii_digit())
            || hex.is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
    } else {
        last.contains(char::is_numeric)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn public_and_private_addresses() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.8.8.8",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:192.168.1.1",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            // Benchmarking, protocol, documentation and reserved ranges.
            "198.18.0.1",
            "198.19.255.255",
            "192.0.0.1",
            "192.0.0.170",
            "192.0.2.1",
            "192.88.99.1",
            "198.51.100.1",
            "203.0.113.1",
            "168.63.129.16",
            "240.0.0.1",
            "254.1.1.1",
            "2001:db8::1",
            "3fff::1",
            "100::1",
            "4000::1",
            // Private IPv4 addresses inside IPv6 ones.
            "::ffff:0:10.0.0.1",
            "::ffff:198.18.0.1",
            "64:ff9b::192.168.1.1",
            "64:ff9b:1::1.1.1.1",
            "2002:c0a8:101::1",
            "2001:0:102:304::1",
            "2606:4700::5efe:192.168.1.1",
            "2606:4700::200:5efe:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.32.0.1",
            "192.169.0.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "192.0.1.1",
            "198.17.0.1",
            "198.20.0.1",
            "223.255.255.1",
            "2002:101:101::1",
            "2001:4860:4860::8888",
            "2a00:1450:4001::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    pub(crate) const REFUSED: &[&str] = &[
        "http://127.0.0.1/",
        "https://192.168.1.1:8080/x",
        "http://[::1]/",
        "http://[::ffff:127.0.0.1]:80/",
        "http://me:pw@10.0.0.1/",
        "http://example.com@127.0.0.1/",
        // Other spellings of 127.0.0.1.
        "http://127.0.0.1./",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://0X7F.1/",
        "http://127.1/",
        "http://0177.0.0.1/",
        "http://127.0.0.0x1/",
        "http://%31%32%37.0.0.1/",
        "http://127.0.0.1%2f.example.com/",
        "http://\u{ff11}27.0.0.1/",
        "http://127.0.0.\u{2460}/",
        "http://127.0.0.1\u{ad}/",
        "http://127.0.0.1.\u{ad}/",
        "http://127\u{3002}0\u{3002}0\u{3002}1/",
        "http://127.0.0.1\u{3002}/",
        "http://127.0.0.1\u{ff0f}.example.com/",
        "http://127.0.0\u{2024}1/",
        "http://12\t7.0.0.1/",
        "http://example.com\\@127.0.0.1/",
        "http://127.0.0.1\\@example.com/",
        "http://a@127.0.0.1@example.com/",
        // Leading zeros are octal to some and nothing to others.
        "http://010.8.8.8/",
        // No clear host at all.
        "http://",
        "http:///127.0.0.1/",
        "http://:80/",
        "http://[::1/",
        "http://[fe80::1%25eth0]/",
        "http://[127.0.0.1]/",
        "http://[::1]x/",
        "http://exa mple.com/",
        "http://example.com:x/",
        "ftp://example.com/",
        "file:///etc/passwd",
        "example.com",
        "",
    ];

    #[test]
    fn links_to_addresses() {
        for url in REFUSED {
            assert!(!may_fetch(url, is_public), "{url}");
        }
        for url in [
            "http://1.1.1.1/",
            "https://[2606:4700::1111]:443/x",
            "https://example.com",
            "https://example.com:/",
            "https://example.com?x=http://127.0.0.1/",
            "https://example.com/@127.0.0.1\\",
            "https://me@Example.com:8443/#a",
            "https://127.0.0.1.example.com/",
            "https://4chan.org/",
            "https://1.1.1.1.0xyz/",
            "https://b\u{fc}cher.example/\u{fc}",
            "https://\u{4f8b}1.\u{4f8b}\u{5b50}/",
            // Where a name leads is for the lookup to say.
            "http://localhost/",
        ] {
            assert!(may_fetch(url, is_public), "{url}");
        }
        assert!(may_fetch("http://127.0.0.1/", |ip| ip.is_loopback()));
        assert!(!may_fetch("http://1.1.1.1/", |ip| ip.is_loopback()));
    }

    #[test]
    fn hosts() {
        assert_eq!(host_ip("[::1]"), "::1".parse().ok());
        assert_eq!(host_ip("1.2.3.4"), "1.2.3.4".parse().ok());
        for name in ["example.com", "::1", "[1.2.3.4]", "[::1", "", "["] {
            assert_eq!(host_ip(name), None);
        }
        assert_eq!(
            host_name("https://me:pw@WWW.Example.com:80/x").as_deref(),
            Some("www.example.com")
        );
    }
}
