//! Connections over a transport the caller supplies, and what happens to them
//! when the app leaves or the network changes. No sockets are opened.

use crate::config::{NetworkConfig, Pacing, SessionLimit};
use crate::conn::{BoxStream, Connecting, Endpoint, Transport};
use crate::event::{Command, ConnState, Event};
use crate::{Engine, NetworkId};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, WriteHalf};
use tokio::sync::{broadcast, mpsc};

/// Hands every connection to the test as the server's end of a pipe.
struct Pipes {
    accept: mpsc::UnboundedSender<DuplexStream>,
    asked: Arc<Mutex<Vec<Endpoint>>>,
    refuse: Arc<Mutex<bool>>,
}

impl Transport for Pipes {
    fn connect(&self, to: Endpoint) -> Connecting {
        self.asked.lock().unwrap().push(to);
        let refuse = *self.refuse.lock().unwrap();
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        if !refuse {
            let _ = self.accept.send(theirs);
        }
        Box::pin(async move {
            if refuse {
                return Err(io::Error::other("no route"));
            }
            Ok(Box::new(ours) as BoxStream)
        })
    }
}

struct Server {
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    write: WriteHalf<DuplexStream>,
}

impl Server {
    async fn say(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
    }

    /// Read until a line starts with `prefix`; `None` when the client hung up.
    async fn until(&mut self, prefix: &str) -> Option<String> {
        loop {
            let l = self.lines.next_line().await.ok()??;
            if l.starts_with(prefix) {
                return Some(l);
            }
        }
    }
}

struct Rig {
    engine: Engine,
    events: broadcast::Receiver<Event>,
    incoming: mpsc::UnboundedReceiver<DuplexStream>,
    asked: Arc<Mutex<Vec<Endpoint>>>,
    refuse: Arc<Mutex<bool>>,
    id: NetworkId,
}

fn quick() -> Pacing {
    Pacing {
        first: Duration::from_secs(60),
        settle: Duration::from_millis(20),
        probe: Duration::from_millis(150),
        ..Default::default()
    }
}

impl Rig {
    fn new(pacing: Pacing) -> Rig {
        let (accept, incoming) = mpsc::unbounded_channel();
        let (asked, refuse) = (Arc::default(), Arc::default());
        let engine = Engine::with_transport(Arc::new(Pipes {
            accept,
            asked: Arc::clone(&asked),
            refuse: Arc::clone(&refuse),
        }));
        let events = engine.subscribe();
        let mut cfg = NetworkConfig::new("Test", "irc.example", "murk");
        cfg.pacing = pacing;
        let id = engine.add_network(cfg);
        Rig {
            engine,
            events,
            incoming,
            asked,
            refuse,
            id,
        }
    }

    /// Accept the next connection and register the client.
    async fn accept(&mut self) -> Server {
        let s = soon(self.incoming.recv()).await.unwrap();
        let (r, write) = tokio::io::split(s);
        let mut s = Server {
            lines: BufReader::new(r).lines(),
            write,
        };
        soon(s.until("USER")).await.unwrap();
        s.say(":srv 001 murk :Welcome").await;
        self.state(ConnState::Connected).await;
        s
    }

    async fn state(&mut self, want: ConnState) -> Option<String> {
        soon(async {
            loop {
                if let Event::State { state, detail, .. } = self.events.recv().await.unwrap()
                    && state == want
                {
                    return detail;
                }
            }
        })
        .await
    }

    async fn no_connection_for(&mut self, ms: u64) {
        let got = tokio::time::timeout(Duration::from_millis(ms), self.incoming.recv()).await;
        assert!(got.is_err(), "connected when it should not");
    }
}

async fn soon<T>(f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .expect("timed out")
}

#[tokio::test]
async fn the_caller_supplies_the_stream() {
    let mut r = Rig::new(quick());
    r.accept().await;
    let to = r.asked.lock().unwrap()[0].clone();
    assert_eq!(
        (to.network.as_str(), to.host.as_str(), to.port, to.tls),
        ("Test", "irc.example", 6697, true)
    );
}

#[tokio::test]
async fn suspend_quits_and_resume_connects_at_once() {
    let mut r = Rig::new(quick());
    let mut s = r.accept().await;
    let down = tokio::spawn(r.engine.suspend(Some("back soon".into())));
    assert_eq!(soon(s.until("QUIT")).await.unwrap(), "QUIT :back soon");
    drop(s);
    soon(down).await.unwrap();
    assert!(!r.engine.with_state(r.id, |s| s.registered).unwrap());
    // Neither a changed network nor a general "try now" wakes a suspended engine.
    r.engine.network_changed();
    r.engine.reconnect_now(None);
    r.no_connection_for(150).await;
    r.engine.resume();
    r.accept().await;
}

#[tokio::test]
async fn suspend_does_not_wait_for_a_dead_server() {
    let mut r = Rig::new(quick());
    let s = r.accept().await;
    // The server's end stays open and silent.
    soon(r.engine.suspend(None)).await;
    drop(s);
}

#[tokio::test]
async fn resume_leaves_a_stopped_network_alone() {
    let mut r = Rig::new(quick());
    let s = r.accept().await;
    r.engine.send(r.id, Command::Disconnect { reason: None });
    drop(s);
    r.state(ConnState::Disconnected).await;
    soon(r.engine.suspend(None)).await;
    r.engine.resume();
    r.no_connection_for(150).await;
    r.engine.reconnect_now(Some(r.id));
    r.accept().await;
}

#[tokio::test]
async fn an_answering_connection_survives_a_network_change() {
    let mut r = Rig::new(quick());
    let mut s = r.accept().await;
    r.engine.network_changed();
    soon(s.until("PING")).await.unwrap();
    s.say(":srv PONG srv murk").await;
    r.no_connection_for(400).await;
    assert!(r.engine.with_state(r.id, |s| s.registered).unwrap());
}

#[tokio::test]
async fn a_silent_connection_is_replaced_after_a_network_change() {
    let mut r = Rig::new(quick());
    let mut old = r.accept().await;
    r.engine.network_changed();
    soon(old.until("PING")).await.unwrap();
    let mut new = r.accept().await;
    // The old stream is closed, not left to linger as a ghost.
    assert_eq!(soon(old.until("never")).await, None);
    new.say("PING :x").await;
    assert_eq!(soon(new.until("PONG")).await.unwrap(), "PONG x");
}

#[tokio::test]
async fn reconnect_now_cuts_the_wait_short() {
    let mut r = Rig::new(quick());
    *r.refuse.lock().unwrap() = true;
    assert_eq!(
        r.state(ConnState::Disconnected).await.as_deref(),
        Some("no route")
    );
    *r.refuse.lock().unwrap() = false;
    r.no_connection_for(100).await;
    r.engine.reconnect_now(None);
    r.accept().await;
}

#[tokio::test]
async fn disconnect_ends_an_attempt_that_hangs() {
    struct Hangs;
    impl Transport for Hangs {
        fn connect(&self, _: Endpoint) -> Connecting {
            Box::pin(std::future::pending())
        }
    }
    let engine = Engine::with_transport(Arc::new(Hangs));
    let mut events = engine.subscribe();
    let id = engine.add_network(NetworkConfig::new("Test", "irc.example", "murk"));
    engine.send(id, Command::Disconnect { reason: None });
    soon(async {
        while !matches!(
            events.recv().await.unwrap(),
            Event::State {
                state: ConnState::Disconnected,
                ..
            }
        ) {}
    })
    .await;
}

#[tokio::test]
async fn too_many_sessions_wait_unless_asked() {
    let mut r = Rig::new(Pacing {
        first: Duration::from_millis(1),
        limit: Some(SessionLimit {
            sessions: 2,
            within: Duration::from_secs(60),
            wait: Duration::from_secs(60),
        }),
        ..quick()
    });
    drop(r.accept().await);
    drop(r.accept().await);
    r.no_connection_for(200).await;
    r.engine.network_changed();
    r.no_connection_for(200).await;
    r.engine.reconnect_now(Some(r.id));
    r.accept().await;
}

#[tokio::test]
async fn a_command_does_not_cost_half_a_line() {
    let mut r = Rig::new(quick());
    let mut s = r.accept().await;
    s.write
        .write_all(b":bob!b@h PRIVMSG murk :first ")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.engine.send(r.id, Command::Nick("other".into()));
    soon(s.until("NICK")).await.unwrap();
    s.say("second").await;
    let text = soon(async {
        loop {
            if let Event::Line(l) = r.events.recv().await.unwrap()
                && l.sender.as_deref() == Some("bob")
            {
                return l.text;
            }
        }
    })
    .await;
    assert_eq!(text, "first second");
}
