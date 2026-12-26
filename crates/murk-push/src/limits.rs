//! How much one source may register and one address may receive. In memory only.

use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

const HOUR: Duration = Duration::from_secs(3600);
/// Sources remembered at once. Past it, the ones whose hour is over are dropped, and
/// if that is not enough, new ones are refused.
const SOURCES: usize = 10_000;
/// Pushes remembered for each address, to tell a repeated one.
const SEEN: usize = 64;

/// Registration requests of each source in the running hour.
pub struct Sources {
    most: u32,
    hours: Mutex<HashMap<String, (Instant, u32)>>,
}

/// The part of an address one customer has: a whole IPv4 address, half an IPv6 one.
fn network(source: &str) -> String {
    match source.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V6(ip)) => format!("{:x?}", &ip.segments()[..4]),
        Ok(ip) => ip.to_string(),
        Err(_) => "unknown".into(),
    }
}

impl Sources {
    pub fn new(most: u32) -> Self {
        Self {
            most,
            hours: Mutex::default(),
        }
    }

    pub fn allow(&self, source: &str) -> bool {
        let mut hours = self.hours.lock().expect("limit lock");
        if hours.len() >= SOURCES {
            hours.retain(|_, (since, _)| since.elapsed() < HOUR);
        }
        let source = network(source);
        if hours.len() >= SOURCES && !hours.contains_key(&source) {
            return false;
        }
        let (since, count) = hours.entry(source).or_insert((Instant::now(), 0));
        if since.elapsed() >= HOUR {
            (*since, *count) = (Instant::now(), 0);
        }
        *count = count.saturating_add(1);
        *count <= self.most
    }
}

struct Flow {
    /// Pushes it may still receive at `at`.
    left: f64,
    at: Instant,
    seen: VecDeque<[u8; 32]>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Pass {
    Yes,
    /// The very same push was taken before.
    Repeated,
    TooMany,
}

/// Pushes to each address: a burst, then a steady trickle.
pub struct Flows {
    burst: f64,
    per_second: f64,
    flows: Mutex<HashMap<String, Flow>>,
}

impl Flows {
    pub fn new(burst: u32, per_minute: u32) -> Self {
        Self {
            burst: burst.into(),
            per_second: f64::from(per_minute) / 60.0,
            flows: Mutex::default(),
        }
    }

    pub fn pass(&self, address: &str, body: &[u8]) -> Pass {
        let mut flows = self.flows.lock().expect("limit lock");
        let flow = flows.entry(address.into()).or_insert_with(|| Flow {
            left: self.burst,
            at: Instant::now(),
            seen: VecDeque::new(),
        });
        // Every push is encrypted with a salt of its own, so equal bytes mean the same
        // push and not the same words.
        let print: [u8; 32] = Sha256::digest(body).into();
        if flow.seen.contains(&print) {
            return Pass::Repeated;
        }
        let gained = flow.at.elapsed().as_secs_f64() * self.per_second;
        flow.left = (flow.left + gained).min(self.burst);
        flow.at = Instant::now();
        if flow.left < 1.0 {
            return Pass::TooMany;
        }
        flow.left -= 1.0;
        flow.seen.push_back(print);
        if flow.seen.len() > SEEN {
            flow.seen.pop_front();
        }
        Pass::Yes
    }

    /// It was not delivered after all: the same push may come again.
    pub fn forget(&self, address: &str, body: &[u8]) {
        let print: [u8; 32] = Sha256::digest(body).into();
        if let Some(flow) = self.flows.lock().expect("limit lock").get_mut(address) {
            flow.seen.retain(|p| *p != print);
        }
    }

    /// Drop what belongs to addresses that are gone.
    pub fn keep(&self, exists: impl Fn(&str) -> bool) {
        self.flows
            .lock()
            .expect("limit lock")
            .retain(|address, _| exists(address));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_a_network() {
        assert_eq!(network("2001:db8:1:2::1"), network("2001:db8:1:2:ffff::9"));
        assert_ne!(network("2001:db8:1:2::1"), network("2001:db8:1:3::1"));
        assert_eq!(network("::ffff:192.0.2.1"), network("192.0.2.1"));
        assert_ne!(network("192.0.2.1"), network("192.0.2.2"));
    }

    #[test]
    fn a_flow_refills() {
        let flows = Flows::new(1, 60 * 100);
        assert_eq!(flows.pass("a", b"1"), Pass::Yes);
        assert_eq!(flows.pass("a", b"1"), Pass::Repeated);
        assert_eq!(flows.pass("a", b"2"), Pass::TooMany);
        assert_eq!(flows.pass("b", b"2"), Pass::Yes);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(flows.pass("a", b"2"), Pass::Yes);
    }
}
