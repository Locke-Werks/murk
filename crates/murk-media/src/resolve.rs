//! The rules of `net`, applied to reqwest.

use crate::net::{Allowed, host_ip};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

/// Must run before the first `reqwest` client is built.
pub fn install_crypto() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// The address a URL names directly. A host name gives `None`; `Resolver` checks those.
pub fn literal_ip(url: &reqwest::Url) -> Option<IpAddr> {
    host_ip(url.host_str()?)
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
