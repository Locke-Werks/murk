//! One GET at a time, to public addresses only, bounded in every direction.

use if_addrs::IfAddr;
use murk_media::net::{self, Allowed};
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Client, Response, Url};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(8);
const REDIRECTS: usize = 5;
const URL_BYTES: usize = 2000;
const AGENT: &str = concat!("Murk/", env!("CARGO_PKG_VERSION"), " (chat link reader)");
const WANTED: &str = "text/html,application/xhtml+xml,text/plain;q=0.9,image/*;q=0.8,*/*;q=0.5";

const UNREACHABLE: &str =
    "cannot connect: the site is down, does not exist, or is not on the public internet";

/// Where a request may go. Only tests build anything but `Rules::default()`.
#[derive(Clone, Copy)]
pub(super) struct Rules {
    pub allowed: Allowed,
    pub any_port: bool,
    /// From the first connection to the last byte, redirects included.
    pub time: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            allowed: |ip| net::is_public(ip) && !own_network(ip),
            any_port: false,
            time: Duration::from_secs(20),
        }
    }
}

/// The address this machine would use to talk to another. Connecting a UDP socket
/// only picks a route; nothing is sent.
fn route_to(ip: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = match ip {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = UdpSocket::bind((any, 0)).ok()?;
    s.connect((ip, 443)).ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// Offices, VPNs and IPv6 at home give machines on the inside public addresses, so
/// "public" is not enough to keep a request away from them. When the system does
/// not say what its networks are, everything counts as inside.
fn own_network(ip: IpAddr) -> bool {
    let Ok(all) = if_addrs::get_if_addrs() else {
        return true;
    };
    let networks: Vec<_> = all
        .iter()
        .map(|i| match &i.addr {
            IfAddr::V4(a) => (IpAddr::V4(a.ip), a.prefixlen),
            IfAddr::V6(a) => (IpAddr::V6(a.ip), a.prefixlen),
        })
        .collect();
    // An IPv4 neighbour, spelled for the translator of an IPv6 network.
    if let IpAddr::V6(six) = ip
        && let [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] = six.segments()
        && near(
            Ipv4Addr::from_bits(u32::from(hi) << 16 | u32::from(lo)).into(),
            &networks,
        )
    {
        return true;
    }
    // Large sites of three companies. None is a name server, since VPNs often take
    // the addresses of those.
    let [a, b, c] = match ip {
        IpAddr::V4(_) => [[151, 101, 1, 140], [140, 82, 112, 3], [104, 16, 0, 1]]
            .map(|o| IpAddr::from(Ipv4Addr::from(o))),
        IpAddr::V6(_) => [
            [0x2a04, 0x4e42, 0, 0, 0, 0, 0, 1],
            [0x2606, 0x50c0, 0x8000, 0, 0, 0, 0, 0x153],
            [0x2a00, 0x1450, 0x4001, 0, 0, 0, 0, 1],
        ]
        .map(|s| IpAddr::from(Ipv6Addr::from(s))),
    }
    .map(route_to);
    let internet = if same_way(a, b) || same_way(a, c) {
        a
    } else if same_way(b, c) {
        b
    } else {
        None
    };
    inside(ip, &networks, route_to(ip), internet)
}

/// Whether an address is this machine or on one of its networks.
fn near(ip: IpAddr, networks: &[(IpAddr, u8)]) -> bool {
    // A site usually has a /48 at most. A prefix too short to be a real network
    // would shut out the internet itself.
    networks.iter().any(|(own, prefix)| {
        ip == *own
            || match own {
                IpAddr::V4(_) => *prefix >= 8 && same_start(ip, *own, *prefix),
                IpAddr::V6(_) => *prefix >= 16 && same_start(ip, *own, (*prefix).min(48)),
            }
    })
}

/// Whether two source addresses mean the same way out.
fn same_way(a: Option<IpAddr>, b: Option<IpAddr>) -> bool {
    match (a, b) {
        // Of several addresses in one IPv6 network, any may be picked.
        (Some(a @ IpAddr::V6(_)), Some(b)) => same_start(a, b, 64),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Whether an address is on one of these networks, or reached by another way than
/// the internet is.
fn inside(
    ip: IpAddr,
    networks: &[(IpAddr, u8)],
    way: Option<IpAddr>,
    internet: Option<IpAddr>,
) -> bool {
    near(ip, networks) || !same_way(way, internet)
}

/// Whether two addresses share their first `bits`.
fn same_start(a: IpAddr, b: IpAddr, bits: u8) -> bool {
    let number = |ip| match ip {
        IpAddr::V4(ip) => u128::from(ip.to_bits()) << 96,
        IpAddr::V6(ip) => ip.to_bits(),
    };
    let differ = number(a) ^ number(b);
    a.is_ipv4() == b.is_ipv4() && differ.leading_zeros() >= u32::from(bits)
}

/// Names that only mean something on a local network, and that some systems ask
/// that network about.
fn local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match host.rsplit_once('.') {
        None => true,
        Some((_, last)) => {
            matches!(
                last,
                "local" | "localhost" | "localdomain" | "internal" | "intranet" | "lan" | "home"
            ) || host.ends_with(".home.arpa")
        }
    }
}

impl Rules {
    /// Everything about an address that can be judged without a name lookup.
    pub fn check(&self, url: &Url) -> Result<(), String> {
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
            return Err("only http and https addresses can be opened".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("addresses with a user name in them are not opened".into());
        }
        // The parser drops the default port of a scheme, so any left is an odd one.
        if url.port().is_some() && !self.any_port {
            return Err("only the usual web ports are used".into());
        }
        if url.as_str().len() > URL_BYTES {
            return Err("that address is too long".into());
        }
        let public = match net::literal_ip(url) {
            Some(ip) => (self.allowed)(ip),
            None => !url.host_str().is_some_and(local_name),
        };
        if !public {
            return Err("that is not a public address".into());
        }
        Ok(())
    }
}

pub(super) struct Reader {
    /// Follows redirects, each checked like the first address.
    pages: Client,
    /// Follows none, for requests that carry a key.
    fixed: Client,
    pub rules: Rules,
}

pub(super) struct Body {
    pub bytes: Vec<u8>,
    /// There was more than the limit.
    pub cut: bool,
}

impl Reader {
    pub fn new(rules: Rules) -> Result<Reader, String> {
        net::install_crypto();
        let redirects = Policy::custom(move |next| {
            if next.previous().len() > REDIRECTS {
                return next.error("too many redirects");
            }
            match rules.check(next.url()) {
                Ok(()) => next.follow(),
                Err(e) => next.error(e),
            }
        });
        let build = |redirects| {
            Client::builder()
                .redirect(redirects)
                // A proxy would look names up itself, past the address checks.
                .no_proxy()
                .referer(false)
                .dns_resolver(Arc::new(net::Resolver(rules.allowed)))
                .connect_timeout(CONNECT)
                .timeout(rules.time)
                .pool_max_idle_per_host(0)
                .build()
                .map_err(|e| e.to_string())
        };
        Ok(Reader {
            pages: build(redirects)?,
            fixed: build(Policy::none())?,
            rules,
        })
    }

    /// The response of whatever status, headers only.
    pub async fn get(
        &self,
        url: &Url,
        extra: &[(HeaderName, &'static str)],
    ) -> Result<Response, String> {
        self.send(&self.pages, url, extra).await
    }

    /// Whether a request to this address could be made, without making one: everything
    /// `check` says, and a name that leads to an allowed address.
    pub async fn reachable(&self, url: &Url) -> Result<(), String> {
        self.rules.check(url)?;
        let Some(name) = url.domain() else {
            return Ok(());
        };
        let found = tokio::time::timeout(CONNECT, tokio::net::lookup_host((name, 0))).await;
        let allowed = found
            .ok()
            .and_then(Result::ok)
            .is_some_and(|mut a| a.by_ref().take(16).any(|a| (self.rules.allowed)(a.ip())));
        if allowed {
            Ok(())
        } else {
            Err(UNREACHABLE.into())
        }
    }

    /// As `get`, but a redirect is an answer like any other.
    pub async fn get_fixed(&self, url: &Url) -> Result<Response, String> {
        self.send(&self.fixed, url, &[]).await
    }

    async fn send(
        &self,
        client: &Client,
        url: &Url,
        extra: &[(HeaderName, &'static str)],
    ) -> Result<Response, String> {
        self.rules.check(url)?;
        let mut req = client
            .get(url.clone())
            .header(USER_AGENT, AGENT)
            .header(ACCEPT, WANTED);
        if !extra.is_empty() {
            let mut headers = HeaderMap::new();
            for (k, v) in extra {
                headers.insert(k.clone(), v.parse().map_err(|_| "bad header")?);
            }
            // Replaces headers of the same name.
            req = req.headers(headers);
        }
        req.send().await.map_err(plain)
    }
}

/// What went wrong, without the address: it may hold a key.
fn plain(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "it took too long to answer"
    } else if e.is_redirect() {
        "it redirects too often, or to somewhere that may not be opened"
    } else if e.is_connect() {
        UNREACHABLE
    } else {
        "the answer could not be read"
    }
    .into()
}

pub(super) fn kind_of(resp: &Response) -> String {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub(super) fn length_of(resp: &Response) -> Option<u64> {
    resp.headers()
        .get(CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// At most `cap` bytes, counted after decompression.
pub(super) async fn read(mut resp: Response, cap: usize) -> Result<Body, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(plain)? {
        let room = cap - bytes.len();
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            return Ok(Body { bytes, cut: true });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Body { bytes, cut: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn networks_with_public_addresses_are_still_inside() {
        let networks = [
            (ip("192.168.1.5"), 24),
            (ip("8.8.4.5"), 24),
            (ip("0.0.0.1"), 0),
            (ip("2a01:1:2:3401::5"), 64),
            (ip("fe80::1"), 64),
        ];
        let home = Some(ip("192.168.1.5"));
        let six = Some(ip("2a01:1:2:3401::5"));
        // This machine itself, though its prefix says nothing.
        assert!(inside(ip("0.0.0.1"), &networks, home, home));
        // Neighbours, whatever way leads to them.
        assert!(inside(ip("8.8.4.200"), &networks, home, home));
        assert!(inside(ip("2a01:1:2:3401::9"), &networks, six, six));
        assert!(inside(ip("2a01:1:2:9999::9"), &networks, six, six));
        // The internet.
        assert!(!inside(ip("8.8.8.8"), &networks, home, home));
        assert!(!inside(ip("2a01:1:3::9"), &networks, six, six));
        let other = Some(ip("2a01:1:2:3401:aaaa::1"));
        assert!(!inside(ip("2a01:1:3::9"), &networks, other, six));
        // Through a VPN that takes only some addresses.
        let vpn = Some(ip("10.8.0.2"));
        assert!(inside(ip("9.9.9.9"), &networks, vpn, home));
        assert!(inside(ip("2a02::1"), &networks, Some(ip("2a03::1")), six));
        // No way to the internet, or none to the address.
        assert!(inside(ip("2a02::1"), &networks, Some(ip("2a03::1")), None));
        assert!(inside(ip("2a02::1"), &networks, None, None));
        assert!(inside(ip("9.9.9.9"), &networks, None, home));
    }

    #[test]
    fn this_machine_is_not_the_internet() {
        for i in if_addrs::get_if_addrs().unwrap() {
            assert!(!(Rules::default().allowed)(i.ip()));
        }
    }

    #[test]
    fn local_names_are_never_asked_about() {
        let check = |h: &str| {
            let url = Url::parse(&format!("http://{h}/")).unwrap();
            Rules::default().check(&url).is_ok()
        };
        for no in [
            "printer",
            "printer.",
            "localhost",
            "a.localhost",
            "nas.LOCAL",
            "nas.local.",
            "vm.internal",
            "router.lan",
            "x.home.arpa",
        ] {
            assert!(!check(no), "{no}");
        }
        assert!(check("example.org") && check("local.example.org"));
    }
}
