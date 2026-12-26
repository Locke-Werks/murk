//! Notices that the machine woke up or moved to another network, when waiting out the
//! pause before the next connection attempt makes no sense any more.

use murk_client::App;
use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime};

/// Between two ticks a second apart, so much time only passes in sleep.
const ASLEEP: Duration = Duration::from_secs(30);
/// How often the address is looked up.
const LOOK: Duration = Duration::from_secs(5);
/// A VPN that comes and goes is reported once in this time.
const CALM: Duration = Duration::from_secs(30);

/// Keep one for as long as the program runs, and call `tick` every second or so.
#[derive(Debug, Default)]
pub struct NetworkWatch {
    /// The clock on the wall at the last tick. It goes on in sleep, on every system.
    ticked: Option<SystemTime>,
    looked: Option<Instant>,
    /// The last address there was.
    address: Option<IpAddr>,
    /// There was none at the last look.
    lost: bool,
    told: Option<Instant>,
    /// Something changed that was not told yet.
    due: bool,
}

impl NetworkWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Have the networks of `app` try again, or check their connections, if the machine
    /// woke up or its address changed.
    pub fn tick(&mut self, app: &App) {
        if self.changed(SystemTime::now(), Instant::now(), local_address) {
            app.network_changed();
        }
    }

    fn changed(
        &mut self,
        wall: SystemTime,
        now: Instant,
        address: impl FnOnce() -> Option<IpAddr>,
    ) -> bool {
        let passed = |since: Option<Instant>, time: Duration| {
            since.is_none_or(|t| now.saturating_duration_since(t) >= time)
        };
        // A clock that was set back gives an error here, and no time has passed.
        let slept = self.ticked.is_some_and(|t| {
            let gap = wall.duration_since(t);
            gap.is_ok_and(|gap| gap > ASLEEP)
        });
        self.ticked = Some(wall);
        if slept {
            self.looked = None;
            // The network often comes back a little later than the machine, and that
            // must not have to wait.
            self.told = None;
        }
        if passed(self.looked, LOOK) {
            self.looked = Some(now);
            match address() {
                Some(a) => {
                    let before = self.address.replace(a);
                    self.due |= self.lost || before.is_some_and(|b| b != a);
                    self.lost = false;
                }
                // Nothing to try without a network. Its return is what counts.
                None => self.lost = true,
            }
        }
        if slept {
            self.due = false;
            return true;
        }
        if self.due && !self.lost && passed(self.told, CALM) {
            self.due = false;
            self.told = Some(now);
            return true;
        }
        false
    }
}

/// The address this machine has towards the internet. Nothing is sent for it.
fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
