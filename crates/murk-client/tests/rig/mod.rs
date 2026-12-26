//! An `App` talking to a scripted server over in-memory pipes. No sockets, no
//! files, no keyring.
#![allow(dead_code)]

use murk_client::App;
use murk_config::{Config, Network};
use murk_core::{BoxStream, Connecting, Endpoint, Engine, Event, NetworkId, Pacing, Transport};
use murk_store::Store;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::sync::{broadcast, mpsc};

struct Pipes {
    room: Arc<AtomicUsize>,
    accept: mpsc::UnboundedSender<DuplexStream>,
    refuse: Arc<AtomicBool>,
}

impl Transport for Pipes {
    fn connect(&self, _: Endpoint) -> Connecting {
        let (ours, theirs) = tokio::io::duplex(self.room.load(Ordering::SeqCst));
        let refuse = self.refuse.load(Ordering::SeqCst);
        if !refuse {
            let _ = self.accept.send(theirs);
        }
        Box::pin(async move {
            if refuse {
                return Err(std::io::Error::other("no route"));
            }
            Ok(Box::new(ours) as BoxStream)
        })
    }
}

pub struct Server {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    write: WriteHalf<DuplexStream>,
}

impl Server {
    pub async fn say(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
    }

    /// The next line that starts with `prefix`; `None` when the client hung up.
    pub async fn until(&mut self, prefix: &str) -> Option<String> {
        soon(async {
            loop {
                let l = self.lines.next_line().await.ok()??;
                if l.starts_with(prefix) {
                    return Some(l);
                }
            }
        })
        .await
    }

    /// Every line sent so far, up to the answer to a PING of ours.
    pub async fn sent(&mut self) -> Vec<String> {
        self.say("PING :sync").await;
        soon(async {
            let mut v = Vec::new();
            while let Ok(Some(l)) = self.lines.next_line().await {
                if l == "PONG sync" {
                    break;
                }
                v.push(l);
            }
            v
        })
        .await
    }
}

pub struct Rig {
    pub app: App,
    events: broadcast::Receiver<Event>,
    incoming: mpsc::UnboundedReceiver<DuplexStream>,
    refuse: Arc<AtomicBool>,
    room: Arc<AtomicUsize>,
}

pub async fn soon<T>(f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .expect("timed out")
}

pub fn network(name: &str) -> Network {
    Network {
        name: name.into(),
        host: "irc.example".into(),
        nick: Some("murk".into()),
        ..Default::default()
    }
}

impl Rig {
    /// One configured network, "Test", not connected yet.
    pub fn new() -> Rig {
        let config = Config {
            networks: vec![network("Test")],
            ..Default::default()
        };
        Rig::with(config, Some(Store::in_memory().unwrap()))
    }

    pub fn with(config: Config, store: Option<Store>) -> Rig {
        let (accept, incoming) = mpsc::unbounded_channel();
        let refuse = Arc::new(AtomicBool::new(false));
        let room = Arc::new(AtomicUsize::new(1 << 16));
        let engine = Engine::with_transport(Arc::new(Pipes {
            room: Arc::clone(&room),
            accept,
            refuse: Arc::clone(&refuse),
        }));
        let events = engine.subscribe();
        let mut app = App::bare(engine, store, config);
        // Long enough that no test reconnects by waiting.
        app.pacing = Pacing {
            first: Duration::from_secs(600),
            max: Duration::from_secs(600),
            ..Default::default()
        };
        Rig {
            app,
            events,
            incoming,
            refuse,
            room,
        }
    }

    /// Lose every event that is already waiting.
    pub fn miss(&mut self) {
        self.events = self.app.engine.subscribe();
    }

    /// How many bytes the next connections take before the server reads them.
    pub fn room(&self, bytes: usize) {
        self.room.store(bytes, Ordering::SeqCst);
    }

    /// While set, every connection attempt fails.
    pub fn refuse(&self, yes: bool) {
        self.refuse.store(yes, Ordering::SeqCst);
    }

    pub async fn connect(&mut self) -> (NetworkId, Server) {
        let id = self.app.connect("Test").unwrap();
        (id, self.accept().await)
    }

    /// Connected and in #a, with the server buffer on screen.
    pub async fn in_channel(&mut self) -> (NetworkId, Server) {
        let (id, mut s) = self.connect().await;
        s.say(":murk!u@h JOIN #a").await;
        self.sync(&mut s).await;
        self.app.switch(0);
        (id, s)
    }

    /// Take the next connection and register the client.
    pub async fn accept(&mut self) -> Server {
        let s = soon(self.incoming.recv()).await.unwrap();
        let (r, write) = tokio::io::split(s);
        let mut s = Server {
            lines: BufReader::new(r).lines(),
            write,
        };
        s.until("USER").await.unwrap();
        s.say(":srv 001 murk :Welcome").await;
        self.pump(|a| {
            a.networks
                .values()
                .any(|n| n.state == murk_core::ConnState::Connected)
        })
        .await;
        s
    }

    /// Accept the next connection, up to the client's side of the registration.
    pub async fn open(&mut self) -> Server {
        let s = soon(self.incoming.recv()).await.unwrap();
        let (r, write) = tokio::io::split(s);
        let mut s = Server {
            lines: BufReader::new(r).lines(),
            write,
        };
        s.until("USER").await.unwrap();
        s
    }

    /// Take the next connection and register the client with these capabilities, as
    /// servers do it, up to the end of the message of the day.
    pub async fn accept_with(&mut self, caps: &str) -> Server {
        let mut s = self.open().await;
        s.say(&format!(":srv CAP * LS :{caps}")).await;
        s.until("CAP REQ").await.unwrap();
        s.say(&format!(":srv CAP * ACK :{caps}")).await;
        s.until("CAP END").await.unwrap();
        s.say(":srv 001 murk :Welcome").await;
        s.say(":srv 422 murk :No message of the day").await;
        s.say(":irc.example NOTICE murk :ready").await;
        let ready = |a: &App| {
            let lines = a.buffers.iter().flat_map(|b| &b.lines);
            lines.filter(|l| l.text == "ready").count()
        };
        let before = ready(&self.app);
        self.pump(|a| ready(a) > before).await;
        s
    }

    /// Feed events to the app until `done` holds.
    pub async fn pump(&mut self, done: impl Fn(&App) -> bool) {
        soon(async {
            while !done(&self.app) {
                let e = self.events.recv().await.unwrap();
                self.app.handle_event(e);
            }
        })
        .await
    }

    /// The next line from the client that starts with `prefix`, while the app goes on
    /// handling what comes in.
    pub async fn until(&mut self, s: &mut Server, prefix: &str) -> String {
        let line = s.until(prefix);
        tokio::pin!(line);
        loop {
            tokio::select! {
                biased;
                e = self.events.recv() => self.app.handle_event(e.unwrap()),
                l = &mut line => return l.unwrap(),
            }
        }
    }

    /// Feed the app every event that is already waiting.
    pub fn drain(&mut self) {
        while let Ok(e) = self.events.try_recv() {
            self.app.handle_event(e);
        }
    }

    /// Everything the server said has reached the app.
    pub async fn sync(&mut self, s: &mut Server) {
        s.sent().await;
        self.drain();
    }

    pub async fn no_connection(&mut self) {
        let got = tokio::time::timeout(Duration::from_millis(150), self.incoming.recv()).await;
        assert!(got.is_err(), "connected when it should not");
    }

    pub fn texts(&self, idx: usize) -> Vec<&str> {
        self.app.buffers[idx]
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect()
    }
}
