//! When a change of the network is told, and that telling it helps.

#[path = "../../murk-client/tests/rig/mod.rs"]
mod rig;

use super::*;
use murk_core::ConnState;

const HOME: Option<IpAddr> = Some(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 7)));
const VPN: Option<IpAddr> = Some(IpAddr::V4(std::net::Ipv4Addr::new(10, 8, 0, 2)));

/// A machine whose clocks and address are up to the test.
struct Machine {
    watch: NetworkWatch,
    wall: SystemTime,
    now: Instant,
    looks: usize,
}

impl Machine {
    /// At home, and running for a while.
    fn new() -> Machine {
        let mut m = Machine {
            watch: NetworkWatch::new(),
            wall: SystemTime::now(),
            now: Instant::now(),
            looks: 0,
        };
        assert_eq!(m.run(60, HOME), 0, "nothing changed yet");
        m
    }

    fn tick(&mut self, address: Option<IpAddr>) -> bool {
        self.wall += Duration::from_secs(1);
        self.now += Duration::from_secs(1);
        self.watch.changed(self.wall, self.now, || {
            self.looks += 1;
            address
        })
    }

    /// How often a change was told in so many seconds.
    fn run(&mut self, secs: usize, address: Option<IpAddr>) -> usize {
        (0..secs).filter(|_| self.tick(address)).count()
    }
}

#[test]
fn waking_up_is_told_once() {
    let mut m = Machine::new();
    m.wall += Duration::from_secs(20);
    assert!(!m.tick(HOME), "a busy moment is no sleep");
    m.wall += Duration::from_secs(600);
    assert!(m.tick(HOME));
    assert_eq!(m.run(60, HOME), 0);
}

#[test]
fn a_clock_set_back_is_no_sleep() {
    let mut m = Machine::new();
    m.wall -= Duration::from_secs(7200);
    assert_eq!(m.run(60, HOME), 0);
    m.wall += Duration::from_secs(600);
    assert!(m.tick(HOME), "and later sleep is still noticed");
}

#[test]
fn another_address_is_told_and_a_lost_one_when_it_is_back() {
    let mut m = Machine::new();
    assert_eq!(m.run(5, VPN), 1);
    assert_eq!(m.run(60, VPN), 0);
    assert_eq!(m.run(60, None), 0);
    assert_eq!(m.run(5, VPN), 1);
    assert_eq!(m.run(60, VPN), 0);

    // Started without a network.
    m.watch = NetworkWatch::new();
    assert_eq!(m.run(60, None), 0);
    assert_eq!(m.run(5, HOME), 1);
}

#[test]
fn a_network_that_is_back_shortly_after_waking_is_told_at_once() {
    let mut m = Machine::new();
    assert_eq!(m.run(5, VPN), 1);
    m.wall += Duration::from_secs(600);
    assert!(m.tick(None));
    assert_eq!(m.run(10, None), 0);
    assert_eq!(m.run(5, HOME), 1);
}

#[test]
fn a_flapping_address_is_told_now_and_then_and_the_last_change_never_missed() {
    let mut m = Machine::new();
    let mut told = 0;
    for n in 0..24 {
        told += m.run(5, if n % 2 == 0 { VPN } else { HOME });
    }
    assert!((3..=5).contains(&told), "{told} times in two minutes");
    m.run(60, HOME);

    assert_eq!(m.run(5, VPN), 1);
    assert_eq!(m.run(5, HOME), 0);
    assert_eq!(m.run(60, HOME), 1);
}

#[test]
fn the_address_is_not_looked_up_on_every_tick() {
    let mut m = Machine::new();
    m.looks = 0;
    m.run(50, HOME);
    assert_eq!(m.looks, 10);
}

#[tokio::test]
async fn a_waiting_network_connects_soon_after_waking() {
    let mut r = rig::Rig::new();
    r.app.pacing.settle = Duration::from_millis(20);
    r.refuse(true);
    let id = r.app.connect("Test").unwrap();
    r.pump(|a| a.networks[&id].state == ConnState::Disconnected)
        .await;
    r.refuse(false);
    r.no_connection().await;

    let mut watch = NetworkWatch::new();
    watch.tick(&r.app);
    watch.ticked = Some(SystemTime::now() - Duration::from_secs(600));
    watch.tick(&r.app);
    r.accept().await;
}
