//! One GET at a time, to public addresses only, bounded in every direction.

use murk_media::net::{self, Allowed};
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Client, Response, Url};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(8);
const REDIRECTS: usize = 5;
const URL_BYTES: usize = 2000;
const AGENT: &str = concat!("Murk/", env!("CARGO_PKG_VERSION"), " (chat link reader)");
const WANTED: &str = "text/html,application/xhtml+xml,text/plain;q=0.9,image/*;q=0.8,*/*;q=0.5";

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

/// The address this machine would use to reach the internet. Connecting a UDP
/// socket only picks a route; nothing is sent.
fn own_address(probe: &str) -> Option<IpAddr> {
    let any = if probe.starts_with('[') {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let s = UdpSocket::bind(any).ok()?;
    s.connect(probe.parse::<SocketAddr>().ok()?).ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// IPv6 gives every device at home a public address, so "public" is not enough
/// to keep a request away from the neighbours on this network.
fn own_network(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(_) => own_address("1.1.1.1:443") == Some(ip),
        IpAddr::V6(ip) => match own_address("[2606:4700:4700::1111]:443") {
            Some(IpAddr::V6(own)) => same_site(ip, own),
            _ => false,
        },
    }
}

/// The first 56 bits: the usual share of one household or small office.
fn same_site(a: Ipv6Addr, b: Ipv6Addr) -> bool {
    a.octets()[..7] == b.octets()[..7]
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
        if net::literal_ip(url).is_some_and(|ip| !(self.allowed)(ip)) {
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
        "cannot connect: the site is down, does not exist, or is not on the public internet"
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

    #[test]
    fn neighbours_share_a_site() {
        let ip = |s: &str| s.parse::<Ipv6Addr>().unwrap();
        assert!(same_site(ip("2a01:1:2:3401::5"), ip("2a01:1:2:34ff::9")));
        assert!(!same_site(ip("2a01:1:2:3401::5"), ip("2a01:1:2:3501::5")));
    }

    #[test]
    fn this_machine_is_not_the_internet() {
        for probe in ["1.1.1.1:443", "[2606:4700:4700::1111]:443"] {
            if let Some(ip) = own_address(probe) {
                assert!(!(Rules::default().allowed)(ip));
            }
        }
    }
}
