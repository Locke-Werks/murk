//! Who is announced as having come online.

use murk_client::{App, Network};
use murk_core::{ConnState, Engine, Event, NetworkId};
use murk_shared::friends::Watcher;
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

struct World {
    app: App,
    watcher: Watcher,
    start: Instant,
}

impl World {
    /// Friends bob and Amy, connected to networks 1 and 2 at second 0.
    fn new() -> World {
        let mut app = App::bare(Engine::new(), None, Default::default());
        app.config.ui.friends = vec!["bob".into(), "Amy".into()];
        let start = Instant::now();
        let mut watcher = Watcher::default();
        for (id, name) in [(1, "One"), (2, "Two")] {
            app.networks.insert(
                id,
                Network {
                    name: name.into(),
                    state: ConnState::Connected,
                    nick: "murk".into(),
                    detail: None,
                },
            );
            watcher.connected(id, start);
        }
        World {
            app,
            watcher,
            start,
        }
    }

    fn at(&mut self, sec: u32) -> Vec<String> {
        let now = self.start + sec * SEC;
        let arrivals = self.watcher.update(&self.app, now);
        arrivals
            .iter()
            .map(|a| format!("{} {} {}", a.nick, a.network, a.network_name))
            .collect()
    }

    fn presence(&mut self, sec: u32, network: NetworkId, nick: &str, online: bool) -> Vec<String> {
        self.app.handle_event(Event::Presence {
            network,
            nicks: vec![nick.into()],
            online,
        });
        self.at(sec)
    }

    fn state(&mut self, network: NetworkId, state: ConnState) {
        self.app.handle_event(Event::State {
            network,
            state,
            detail: None,
        });
    }
}

#[test]
fn only_who_comes_after_the_first_seconds_is_announced() {
    let mut w = World::new();
    assert!(w.presence(1, 1, "bob", true).is_empty());
    assert!(w.at(20).is_empty(), "was there already");
    assert_eq!(w.presence(21, 1, "amy", true), ["Amy 1 One"]);
    assert!(w.at(22).is_empty(), "told once");
    assert!(w.presence(23, 1, "stranger", true).is_empty());
}

#[test]
fn a_friend_is_one_person_on_all_networks() {
    let mut w = World::new();
    assert_eq!(w.presence(20, 2, "bob", true), ["bob 2 Two"]);
    assert!(w.presence(200, 1, "bob", true).is_empty());
    assert!(w.presence(300, 2, "bob", false).is_empty());
    assert!(w.presence(400, 2, "bob", true).is_empty(), "never left");
}

#[test]
fn a_bad_connection_is_announced_once() {
    let mut w = World::new();
    assert_eq!(w.presence(20, 1, "bob", true).len(), 1);
    for sec in [30, 80, 130] {
        assert!(w.presence(sec, 1, "bob", false).is_empty());
        assert!(w.presence(sec + 10, 1, "bob", true).is_empty());
    }
    w.presence(200, 1, "bob", false);
    assert_eq!(w.presence(260, 1, "bob", true), ["bob 1 One"]);
}

#[test]
fn a_reconnect_starts_over() {
    let mut w = World::new();
    w.presence(20, 1, "bob", true);
    w.state(1, ConnState::Disconnected);
    w.watcher.disconnected(1);
    assert!(w.at(30).is_empty());
    w.state(1, ConnState::Connected);
    w.watcher.connected(1, w.start + 500 * SEC);
    assert!(w.presence(501, 1, "bob", true).is_empty());
    // The other network has been quiet all along.
    assert_eq!(w.presence(502, 2, "amy", true), ["Amy 2 Two"]);
}

#[test]
fn a_network_that_was_not_named_settles_from_when_it_is_seen() {
    let mut w = World::new();
    w.watcher = Watcher::default();
    assert!(w.presence(100, 1, "bob", true).is_empty());
    assert_eq!(w.presence(115, 1, "amy", true).len(), 1);
}
