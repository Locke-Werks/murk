//! Connections over a transport the caller supplies, and what happens to them
//! when the app leaves or the network changes. No sockets are opened.

use crate::config::{NetworkConfig, Pacing, SessionLimit};
use crate::conn::{BoxStream, CertificateError, Connecting, Endpoint, Transport};
use crate::event::{Command, ConnState, Event, SignInFailure};
use crate::history::HistoryQuery;
use crate::{Engine, NetworkId};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, WriteHalf};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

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

pub(crate) struct Server {
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    write: WriteHalf<DuplexStream>,
}

impl Server {
    pub(crate) async fn say(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
    }

    /// Read until a line starts with `prefix`; `None` when the client hung up.
    pub(crate) async fn until(&mut self, prefix: &str) -> Option<String> {
        loop {
            let l = self.lines.next_line().await.ok()??;
            if l.starts_with(prefix) {
                return Some(l);
            }
        }
    }
}

pub(crate) struct Rig {
    pub(crate) engine: Engine,
    events: broadcast::Receiver<Event>,
    pub(crate) incoming: mpsc::UnboundedReceiver<DuplexStream>,
    asked: Arc<Mutex<Vec<Endpoint>>>,
    refuse: Arc<Mutex<bool>>,
    pub(crate) id: NetworkId,
}

pub(crate) fn quick() -> Pacing {
    Pacing {
        first: Duration::from_secs(60),
        settle: Duration::from_millis(20),
        probe: Duration::from_millis(150),
        ..Default::default()
    }
}

pub(crate) fn config(pacing: Pacing) -> NetworkConfig {
    let mut cfg = NetworkConfig::new("Test", "irc.example", "murk");
    cfg.pacing = pacing;
    cfg
}

impl Rig {
    pub(crate) fn new(pacing: Pacing) -> Rig {
        Rig::with(config(pacing), Engine::add_network)
    }

    fn with(cfg: NetworkConfig, add: impl Fn(&Engine, NetworkConfig) -> NetworkId) -> Rig {
        let (accept, incoming) = mpsc::unbounded_channel();
        let (asked, refuse) = (Arc::default(), Arc::default());
        let engine = Engine::with_transport(Arc::new(Pipes {
            accept,
            asked: Arc::clone(&asked),
            refuse: Arc::clone(&refuse),
        }));
        let events = engine.subscribe();
        let id = add(&engine, cfg);
        Rig {
            engine,
            events,
            incoming,
            asked,
            refuse,
            id,
        }
    }

    /// Accept the next connection, up to the client's side of the registration.
    pub(crate) async fn open(&mut self) -> Server {
        let s = soon(self.incoming.recv()).await.unwrap();
        let (r, write) = tokio::io::split(s);
        let mut s = Server {
            lines: BufReader::new(r).lines(),
            write,
        };
        soon(s.until("USER")).await.unwrap();
        s
    }

    /// Accept the next connection and register the client.
    pub(crate) async fn accept(&mut self) -> Server {
        let mut s = self.open().await;
        s.say(":srv 001 murk :Welcome").await;
        self.state(ConnState::Connected).await;
        s
    }

    pub(crate) async fn state(&mut self, want: ConnState) -> Option<String> {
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

    pub(crate) async fn no_connection_for(&mut self, ms: u64) {
        let got = tokio::time::timeout(Duration::from_millis(ms), self.incoming.recv()).await;
        assert!(got.is_err(), "connected when it should not");
    }
}

pub(crate) async fn soon<T>(f: impl Future<Output = T>) -> T {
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

#[tokio::test(start_paused = true)]
async fn a_refused_certificate_waits_for_a_decision() {
    /// Refuses until the right pin comes, and wraps its error once more.
    struct Picky(mpsc::UnboundedSender<Option<String>>);
    impl Transport for Picky {
        fn connect(&self, to: Endpoint) -> Connecting {
            let _ = self.0.send(to.pin.clone());
            Box::pin(async move {
                if to.pin.as_deref() == Some("ab") {
                    return std::future::pending().await;
                }
                let problem = CertificateError {
                    fingerprint: Some("ab".into()),
                    pinned: to.pin,
                    reason: "self-signed".into(),
                };
                let inner = io::Error::other(problem);
                Err(io::Error::new(io::ErrorKind::InvalidData, inner))
            })
        }
    }
    let (tell, mut tries) = mpsc::unbounded_channel();
    let engine = Engine::with_transport(Arc::new(Picky(tell)));
    let mut events = engine.subscribe();
    let mut cfg = config(quick());
    cfg.hold_untrusted = true;
    let id = engine.add_network(cfg);
    assert_eq!(soon(tries.recv()).await, Some(None));
    let problem = soon(async {
        loop {
            if let Event::Certificate { network, problem } = events.recv().await.unwrap() {
                assert_eq!(network, id);
                break problem;
            }
        }
    })
    .await;
    assert_eq!(problem.fingerprint.as_deref(), Some("ab"));
    let Event::State { state, detail, .. } = soon(events.recv()).await.unwrap() else {
        panic!("expected the state");
    };
    assert_eq!(state, ConnState::Disconnected);
    assert_eq!(detail, Some(problem.to_string()));

    engine.network_changed();
    engine.reconnect_now(None);
    engine.retry(id);
    engine.suspend(None).await;
    engine.resume();
    let hour = Duration::from_secs(3600);
    assert!(tokio::time::timeout(hour, tries.recv()).await.is_err());
    engine.reconnect_now(Some(id));
    assert_eq!(soon(tries.recv()).await, Some(None));
    let mut cfg = config(quick());
    cfg.pin = problem.fingerprint;
    engine.reconfigure(id, cfg);
    assert_eq!(soon(tries.recv()).await, Some(Some("ab".into())));

    // Unless asked for, it is one more reason to try again later.
    engine.add_network(config(quick()));
    assert_eq!(soon(tries.recv()).await, Some(None));
    let again = tokio::time::timeout(hour, tries.recv()).await;
    assert_eq!(again.unwrap(), Some(None));
}

#[tokio::test]
async fn new_settings_reconnect_only_when_they_must() {
    let mut r = Rig::new(quick());
    let mut s = r.accept().await;
    let mut cfg = config(quick());
    cfg.autojoin = vec!["#later".into()];
    cfg.nick = "other".into();
    // The name shown to others belongs to the login and stays.
    r.engine.reconfigure(r.id, cfg.clone());
    assert_eq!(soon(s.until("NICK")).await.unwrap(), "NICK other");
    r.no_connection_for(150).await;

    cfg.host = "new.example".into();
    r.engine.reconfigure(r.id, cfg.clone());
    assert_eq!(soon(s.until("")).await.unwrap(), "QUIT Murk");
    drop(s);
    let mut s = r.accept().await;
    assert_eq!(r.asked.lock().unwrap()[1].host, "new.example");
    assert_eq!(soon(s.until("JOIN")).await.unwrap(), "JOIN #later");
    assert!(r.engine.with_state(r.id, |s| s.registered).unwrap());

    // Waiting for its next attempt, a network uses the new settings at once.
    *r.refuse.lock().unwrap() = true;
    drop(s);
    let lost = r.state(ConnState::Disconnected).await;
    assert_eq!(lost.as_deref(), Some("connection closed"));
    *r.refuse.lock().unwrap() = false;
    cfg.port = 7000;
    r.engine.reconfigure(r.id, cfg.clone());
    let s = r.accept().await;
    assert_eq!(r.asked.lock().unwrap().last().unwrap().port, 7000);

    // One the user disconnected stays that way.
    r.engine.send(r.id, Command::Disconnect { reason: None });
    drop(s);
    r.state(ConnState::Disconnected).await;
    cfg.port = 7001;
    r.engine.reconfigure(r.id, cfg);
    r.no_connection_for(150).await;
}

#[tokio::test]
async fn new_settings_retry_a_refused_login() {
    let mut cfg = config(quick());
    cfg.sasl_required = true;
    let mut r = Rig::with(cfg, Engine::add_network);
    let mut s = r.open().await;
    s.say(":srv CAP * LS :batch").await;
    s.say(":srv CAP * ACK :batch").await;
    r.state(ConnState::Disconnected).await;
    r.no_connection_for(150).await;
    r.engine.reconfigure(r.id, config(quick()));
    r.accept().await;
}

#[tokio::test]
async fn a_network_added_stopped_connects_when_named() {
    for by_command in [true, false] {
        let mut r = Rig::with(config(quick()), Engine::add_network_stopped);
        r.engine.network_changed();
        r.engine.reconnect_now(None);
        r.engine.retry(r.id);
        soon(r.engine.suspend(None)).await;
        r.engine.resume();
        r.no_connection_for(150).await;
        if by_command {
            r.engine.send(r.id, Command::Connect);
        } else {
            r.engine.resume_only(&[r.id], true);
        }
        r.accept().await;
    }
}

#[tokio::test]
async fn a_visit_joins_nothing_until_everything_resumes() {
    let mut cfg = config(quick());
    cfg.autojoin = vec!["#a".into(), "#b".into()];
    cfg.perform = vec!["MODE murk +x".into()];
    let mut r = Rig::with(cfg.clone(), Engine::add_network);
    let first = r.accept().await;
    cfg.host = "second.example".into();
    r.engine.add_network(cfg);
    let second = r.accept().await;
    let down = tokio::spawn(r.engine.suspend(None));
    drop((first, second));
    soon(down).await.unwrap();

    r.engine.resume_only(&[r.id], false);
    let mut s = r.accept().await;
    // Only the one that was named is up.
    r.no_connection_for(150).await;
    s.say("PING :x").await;
    let answer = soon(s.until("")).await.unwrap();
    assert_eq!(answer, "PONG x", "nothing went out after registration");

    r.engine.resume();
    assert_eq!(soon(s.until("")).await.unwrap(), "MODE murk +x");
    assert_eq!(soon(s.until("")).await.unwrap(), "JOIN #a,#b");
    let mut other = r.accept().await;
    assert_eq!(
        r.asked.lock().unwrap().last().unwrap().host,
        "second.example"
    );
    assert!(soon(other.until("JOIN")).await.is_some());
    // The visit became an ordinary session, without a second connection.
    r.no_connection_for(150).await;
    r.engine.resume();
    s.say("PING :y").await;
    assert_eq!(soon(s.until("")).await.unwrap(), "PONG y");
}

#[tokio::test(start_paused = true)]
async fn a_taken_nick_is_asked_for_every_minute() {
    for wanted in [true, false] {
        let mut cfg = config(quick());
        cfg.regain_nick = wanted;
        let mut r = Rig::with(cfg, Engine::add_network);
        let mut s = r.open().await;
        s.say(":srv 433 * murk :In use").await;
        assert_eq!(soon(s.until("NICK")).await.unwrap(), "NICK murk_");
        s.say(":srv 001 murk_ :Welcome").await;
        r.state(ConnState::Connected).await;
        for _ in 0..2 {
            let asked = tokio::time::timeout(Duration::from_secs(61), s.until("NICK")).await;
            assert_eq!(
                asked.ok().flatten().as_deref(),
                wanted.then_some("NICK murk")
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_is_full_is_asked_less_and_less_often() {
    let mut r = Rig::new(Pacing {
        first: Duration::from_secs(1),
        max: Duration::from_secs(4),
        spread: true,
        ..Default::default()
    });
    for wait in [1.0, 2.0, 4.0, 4.0] {
        let mut s = r.open().await;
        s.say(":srv 465 murk :Too many connections").await;
        s.say("ERROR :Closing link").await;
        drop(s);
        r.state(ConnState::Disconnected).await;
        let closed = Instant::now();
        // The next connection, after which the round starts again.
        let again = tokio::time::timeout(Duration::from_secs(60), async {
            while r.incoming.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        again.await.unwrap();
        let waited = closed.elapsed().as_secs_f64();
        assert!(
            (wait - 0.01..wait * 1.5 + 0.05).contains(&waited),
            "waited {waited} s instead of {wait}"
        );
    }
    // Once it lets us in, the count starts over.
    drop(r.accept().await);
    r.state(ConnState::Disconnected).await;
    let next = tokio::time::timeout(Duration::from_millis(1600), r.incoming.recv());
    assert!(next.await.unwrap().is_some());
}

#[tokio::test(start_paused = true)]
async fn an_attempt_waits_for_the_network_to_hold_still() {
    let mut r = Rig::new(Pacing {
        settle: Duration::from_secs(2),
        ..quick()
    });
    *r.refuse.lock().unwrap() = true;
    r.state(ConnState::Disconnected).await;
    *r.refuse.lock().unwrap() = false;
    for _ in 0..3 {
        r.engine.network_changed();
        r.no_connection_for(1500).await;
    }
    r.accept().await;
}

#[tokio::test(start_paused = true)]
async fn what_can_wait_lets_a_message_pass() {
    let mut r = Rig::new(quick());
    let mut s = r.open().await;
    let caps = "batch draft/chathistory draft/read-marker labeled-response message-tags";
    s.say(&format!(":srv CAP * LS :{caps}")).await;
    s.say(&format!(":srv CAP * ACK :{caps}")).await;
    s.say(":srv 001 murk :Welcome").await;
    r.state(ConnState::Connected).await;
    for i in 0..8 {
        let command = if i % 2 == 0 {
            Command::MarkRead {
                target: "#a".into(),
                time: std::time::SystemTime::now(),
            }
        } else {
            Command::Chathistory(HistoryQuery::Latest {
                target: "#a".into(),
                after: None,
                limit: 10,
            })
        };
        let command = if i % 4 < 2 {
            command
        } else {
            Command::Labeled {
                label: format!("l{i}"),
                command: Box::new(command),
            }
        };
        r.engine.send(r.id, command);
    }
    r.engine.send(
        r.id,
        Command::Say {
            target: "#a".into(),
            text: "hello".into(),
            action: false,
        },
    );
    let mut ahead = 0;
    let hour = Duration::from_secs(3600);
    while let Some(l) = tokio::time::timeout(hour, s.until("")).await.unwrap() {
        if l.contains("PRIVMSG") {
            break;
        }
        ahead += usize::from(l.contains("MARKREAD") || l.contains("CHATHISTORY"));
    }
    assert!(ahead <= 3, "{ahead} lines went first");
}

#[tokio::test(start_paused = true)]
async fn the_wait_can_be_read_and_skipped() {
    let limit = SessionLimit {
        sessions: 2,
        within: Duration::from_secs(120),
        wait: Duration::from_secs(60),
    };
    let mut r = Rig::new(Pacing {
        limit: Some(limit),
        ..quick()
    });
    let s = r.accept().await;
    assert_eq!(r.engine.retry_in(r.id), None);
    drop(s);
    r.state(ConnState::Disconnected).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let wait = r.engine.retry_in(r.id).unwrap().as_secs();
    assert!((58..=89).contains(&wait), "{wait}");
    r.engine.reconnect_now(Some(r.id));
    let _s = r.accept().await;
    assert_eq!(r.engine.retry_in(r.id), None);

    // One session too many, by leaving and coming back.
    r.engine.suspend(None).await;
    assert_eq!(r.engine.retry_in(r.id), None);
    r.engine.resume();
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(r.engine.retry_in(r.id), Some(Duration::from_secs(40)));
    r.no_connection_for(1000).await;
    r.engine.reconnect_now(Some(r.id));
    r.accept().await;
    assert_eq!(r.engine.retry_in(r.id), None);
}

fn with_account() -> NetworkConfig {
    let mut cfg = config(quick());
    cfg.sasl_required = true;
    cfg.sasl = Some(crate::Sasl::Plain {
        username: "murk".into(),
        password: "wrong".into(),
    });
    cfg
}

impl Rig {
    /// Up to where the server has the password.
    async fn signing_in(&mut self) -> Server {
        let mut s = self.open().await;
        s.say(":srv CAP * LS :sasl=PLAIN").await;
        soon(s.until("CAP REQ")).await.unwrap();
        s.say(":srv CAP * ACK :sasl").await;
        soon(s.until("AUTHENTICATE PLAIN")).await.unwrap();
        s.say("AUTHENTICATE +").await;
        soon(s.until("AUTHENTICATE ")).await.unwrap();
        s
    }

    async fn failure(&mut self) -> SignInFailure {
        let hour = Duration::from_secs(3600);
        tokio::time::timeout(hour, async {
            loop {
                if let Event::SignInFailed { cause, .. } = self.events.recv().await.unwrap() {
                    return cause;
                }
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_account_is_not_tried_again_by_itself() {
    let mut r = Rig::with(with_account(), Engine::add_network);
    let mut s = r.signing_in().await;
    s.say(":srv 904 murk :Invalid password").await;
    let refused = SignInFailure::Refused("Invalid password".into());
    assert_eq!(r.failure().await, refused);
    r.state(ConnState::Disconnected).await;
    r.engine.network_changed();
    r.engine.reconnect_now(None);
    r.no_connection_for(3_600_000).await;
    assert_eq!(r.engine.retry_in(r.id), None);

    // Asking again means asking with the account.
    r.engine.send(r.id, Command::Connect);
    r.signing_in().await;
}

#[tokio::test(start_paused = true)]
async fn a_sign_in_that_is_away_is_tried_again() {
    let mut r = Rig::with(with_account(), Engine::add_network);
    let mut s = r.open().await;
    s.say(":srv CAP * LS :batch").await;
    s.say(":srv CAP * ACK :batch").await;
    assert_eq!(r.failure().await, SignInFailure::NotOffered);
    r.state(ConnState::Disconnected).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(r.engine.retry_in(r.id).is_some());
    r.engine.reconnect_now(None);

    // Silence, and a connection closed over it.
    let start = Instant::now();
    let s = r.signing_in().await;
    assert_eq!(r.failure().await, SignInFailure::NoAnswer);
    assert_eq!(start.elapsed().as_secs(), 30);
    drop(s);
    r.state(ConnState::Disconnected).await;
    r.engine.reconnect_now(Some(r.id));
    drop(r.signing_in().await);
    assert_eq!(r.failure().await, SignInFailure::NoAnswer);
}

#[tokio::test(start_paused = true)]
async fn once_without_the_account_holds_until_asked_otherwise() {
    let mut r = Rig::with(with_account(), Engine::add_network);
    let mut s = r.signing_in().await;
    s.say(":srv 904 murk :no").await;
    r.failure().await;
    r.state(ConnState::Disconnected).await;
    r.engine.send(r.id, Command::ConnectWithoutAccount);
    let mut s = r.open().await;
    s.say(":srv CAP * LS :sasl=PLAIN").await;
    assert_eq!(soon(s.until("CAP")).await.unwrap(), "CAP END");
    s.say(":srv 001 murk :Welcome").await;
    r.state(ConnState::Connected).await;

    // A lost connection and a suspend are still the same session.
    drop(s);
    r.state(ConnState::Disconnected).await;
    r.engine.reconnect_now(None);
    let s = r.accept().await;
    r.engine.suspend(None).await;
    drop(s);
    r.engine.resume();
    r.accept().await;
    r.state(ConnState::Disconnected).await;

    r.engine.send(r.id, Command::Disconnect { reason: None });
    r.engine.send(r.id, Command::Connect);
    r.signing_in().await;
}
