//! Friends who came online, without the crowd that is there on connecting.

use murk_client::App;
use murk_core::{ConnState, NetworkId};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// After connecting, the server tells about everybody who is already there. Nobody is
/// announced for this long.
pub const SETTLE: Duration = Duration::from_secs(15);
/// Somebody back sooner than this after leaving did not come online, but has a bad
/// connection.
pub const FLAP: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    pub network: NetworkId,
    pub network_name: String,
    /// As it is written in the list of friends.
    pub nick: String,
}

/// Compares who is online now with who was. A friend is one person on all networks:
/// who is on one already does not arrive on another.
#[derive(Debug)]
pub struct Watcher {
    pub settle: Duration,
    pub flap: Duration,
    since: HashMap<NetworkId, Instant>,
    online: HashSet<String>,
    left: HashMap<String, Instant>,
}

impl Default for Watcher {
    fn default() -> Self {
        Watcher {
            settle: SETTLE,
            flap: FLAP,
            since: HashMap::new(),
            online: HashSet::new(),
            left: HashMap::new(),
        }
    }
}

impl Watcher {
    pub fn connected(&mut self, network: NetworkId, now: Instant) {
        self.since.insert(network, now);
    }

    pub fn disconnected(&mut self, network: NetworkId) {
        self.since.remove(&network);
    }

    /// Who came online since the last call. Call it whenever the app has handled an
    /// `Event::Presence` or `Event::State`: somebody seen for the first time long after
    /// they arrived counts as arriving now.
    pub fn update(&mut self, app: &App, now: Instant) -> Vec<Arrival> {
        // A network nobody told us about is treated as if it had just connected.
        for (id, n) in &app.networks {
            if n.state == ConnState::Connected {
                self.since.entry(*id).or_insert(now);
            }
        }
        let mut settled: Vec<NetworkId> = self
            .since
            .iter()
            .filter(|(_, t)| now.saturating_duration_since(**t) >= self.settle)
            .map(|(id, _)| *id)
            .collect();
        settled.sort_unstable();
        self.left
            .retain(|_, t| now.saturating_duration_since(*t) < self.flap);

        let is_on = |id: &NetworkId, nick: &str| {
            app.online
                .get(id)
                .is_some_and(|l| l.iter().any(|n| n.eq_ignore_ascii_case(nick)))
        };
        let mut online = HashSet::new();
        let mut arrivals = Vec::new();
        for nick in &app.config.ui.friends {
            if !app.online.keys().any(|id| is_on(id, nick)) {
                continue;
            }
            let key = nick.to_ascii_lowercase();
            if !online.insert(key.clone())
                || self.online.contains(&key)
                || self.left.contains_key(&key)
            {
                continue;
            }
            if let Some(id) = settled.iter().find(|id| is_on(id, nick)) {
                arrivals.push(Arrival {
                    network: *id,
                    network_name: app
                        .networks
                        .get(id)
                        .map(|n| n.name.clone())
                        .unwrap_or_default(),
                    nick: nick.clone(),
                });
            }
        }
        for gone in self.online.difference(&online) {
            self.left.insert(gone.clone(), now);
        }
        self.online = online;
        arrivals
    }
}
