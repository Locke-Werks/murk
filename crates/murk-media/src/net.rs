//! Which addresses a link may lead to. A link posted by a stranger must not make
//! this machine talk to itself or to its own network.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::OnceLock;

/// Which addresses may be contacted.
pub type Allowed = fn(IpAddr) -> bool;

/// Must run before the first `reqwest` client is built.
pub fn install_crypto() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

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

/// The address a URL names directly. A host name gives `None`; `Resolver` checks those.
pub fn literal_ip(url: &reqwest::Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    host.trim_matches(['[', ']']).parse().ok()
}

/// The system's name lookup without the addresses that may not be contacted. The
/// connection uses exactly what is returned here, so a name cannot change in between.
pub struct Resolver(pub Allowed);

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let allowed = self.0;
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                // A name can have thousands, and each check asks the system.
                .take(16)
                .filter(|a| allowed(a.ip()))
                .collect();
            if found.is_empty() {
                return Err("no public address".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}
