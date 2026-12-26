//! The async engine: one task per network, a command channel in and an event bus out.

use crate::config::{NetworkConfig, Pacing};
use crate::conn::{self, Endpoint, Priority, SocketTransport, Transport};
use crate::event::{Command, ConnState, Event, NetworkId};
use crate::session::{Output, Session};
use crate::state::NetworkState;
use murk_proto::Message;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

const EVENT_CAPACITY: usize = 4096;
/// Silence after which we PING the server, and then give up.
const PING_IDLE: Duration = Duration::from_secs(120);
const PING_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest we wait for queued lines (and the QUIT behind them) to be written.
pub const QUIT_DRAIN: Duration = Duration::from_secs(8);
/// The same when suspending, where the system allows only a few seconds in all.
pub const SUSPEND_DRAIN: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Engine {
    events: broadcast::Sender<Event>,
    networks: Arc<RwLock<HashMap<NetworkId, Handle>>>,
    next_id: Arc<AtomicU32>,
    transport: Arc<dyn Transport>,
}

#[derive(Clone)]
struct Handle {
    tx: mpsc::UnboundedSender<Msg>,
    state: Arc<RwLock<NetworkState>>,
    config: NetworkConfig,
}

enum Msg {
    Command(Command),
    Control(Control),
}

enum Control {
    Suspend {
        reason: Option<String>,
        /// Dropped once the network is down.
        done: oneshot::Sender<()>,
    },
    Resume,
    NetworkChanged,
    /// `asked` when a person named this network, which also starts a stopped one.
    ReconnectNow {
        asked: bool,
    },
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    /// An engine that opens its own sockets.
    pub fn new() -> Self {
        Self::with_transport(Arc::new(SocketTransport))
    }

    /// An engine whose connections are opened by the caller.
    pub fn with_transport(transport: Arc<dyn Transport>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Engine {
            events,
            networks: Arc::default(),
            next_id: Arc::new(AtomicU32::new(1)),
            transport,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Register a network and start its task. Must be called within a tokio runtime.
    pub fn add_network(&self, config: NetworkConfig) -> NetworkId {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let state = Arc::new(RwLock::new(NetworkState::default()));
        let handle = Handle {
            tx,
            state: state.clone(),
            config: config.clone(),
        };
        self.networks.write().unwrap().insert(id, handle);
        let runner = Runner {
            id,
            rx,
            early: Vec::new(),
            shared: state,
            events: self.events.clone(),
            transport: self.transport.clone(),
            backoff: config.pacing.first,
            pacing: config.pacing.clone(),
            sessions: VecDeque::new(),
        };
        tokio::spawn(runner.run(Session::new(id, config)));
        id
    }

    pub fn send(&self, network: NetworkId, cmd: Command) -> bool {
        self.networks
            .read()
            .unwrap()
            .get(&network)
            .is_some_and(|h| h.tx.send(Msg::Command(cmd)).is_ok())
    }

    fn control_all(&self, make: impl Fn() -> Control) {
        for h in self.networks.read().unwrap().values() {
            let _ = h.tx.send(Msg::Control(make()));
        }
    }

    /// Leave every network with a QUIT and stay down until `resume`. The returned
    /// future ends when every connection is closed, which takes at most
    /// `SUSPEND_DRAIN`. Networks the user had disconnected stay that way.
    pub fn suspend(&self, reason: Option<String>) -> impl Future<Output = ()> + Send + use<> {
        let waits: Vec<_> = self
            .networks
            .read()
            .unwrap()
            .values()
            .map(|h| {
                let (done, wait) = oneshot::channel();
                let reason = reason.clone();
                let _ = h.tx.send(Msg::Control(Control::Suspend { reason, done }));
                wait
            })
            .collect();
        async move {
            for w in waits {
                let _ = w.await;
            }
        }
    }

    /// Reconnect at once whatever `suspend` took down.
    pub fn resume(&self) {
        self.control_all(|| Control::Resume);
    }

    /// The device moved to another network, or got one back. After a moment to
    /// settle, a connection that still answers stays; the others reconnect.
    pub fn network_changed(&self) {
        self.control_all(|| Control::NetworkChanged);
    }

    /// Stop waiting and try now. A connected network is asked for a sign of life
    /// and reconnects without one. `None` means every network that is waiting;
    /// naming one also starts it when it was stopped.
    pub fn reconnect_now(&self, network: Option<NetworkId>) {
        match network {
            None => self.control_all(|| Control::ReconnectNow { asked: false }),
            Some(id) => {
                if let Some(h) = self.networks.read().unwrap().get(&id) {
                    let _ =
                        h.tx.send(Msg::Control(Control::ReconnectNow { asked: true }));
                }
            }
        }
    }

    /// Like `reconnect_now` for one network, but one that was stopped stays stopped.
    pub fn retry(&self, network: NetworkId) {
        if let Some(h) = self.networks.read().unwrap().get(&network) {
            let _ =
                h.tx.send(Msg::Control(Control::ReconnectNow { asked: false }));
        }
    }

    /// A snapshot of a network's tracked state.
    pub fn state(&self, network: NetworkId) -> Option<NetworkState> {
        let nets = self.networks.read().unwrap();
        nets.get(&network).map(|h| h.state.read().unwrap().clone())
    }

    pub fn with_state<R>(
        &self,
        network: NetworkId,
        f: impl FnOnce(&NetworkState) -> R,
    ) -> Option<R> {
        let nets = self.networks.read().unwrap();
        nets.get(&network).map(|h| f(&h.state.read().unwrap()))
    }

    pub fn networks(&self) -> Vec<(NetworkId, String)> {
        let mut v: Vec<_> = self
            .networks
            .read()
            .unwrap()
            .iter()
            .map(|(id, h)| (*id, h.config.name.clone()))
            .collect();
        v.sort();
        v
    }

    pub fn remove_network(&self, network: NetworkId) {
        if let Some(h) = self.networks.write().unwrap().remove(&network) {
            let _ =
                h.tx.send(Msg::Command(Command::Disconnect { reason: None }));
        }
    }
}

enum Exit {
    /// The user asked to disconnect, or the engine went away.
    Stop,
    /// The session refused to go on; reconnecting would only repeat it.
    Refused(String),
    /// Connection dropped; reconnect if configured.
    Lost(String),
    /// The connection is no longer any good; replace it after this wait.
    Replace(Duration),
    Suspended(oneshot::Sender<()>),
}

/// What a network without a connection is waiting for.
#[derive(Clone, Copy)]
enum Until {
    /// An explicit Connect.
    Asked,
    Resume,
    Time(Instant),
    /// A wait that only the user can cut short, see `SessionLimit`.
    Penalty(Instant),
}

enum Next {
    Go,
    /// Someone asked for it, so no limit applies.
    Asked,
    Gone,
}

struct Runner {
    id: NetworkId,
    rx: mpsc::UnboundedReceiver<Msg>,
    /// Commands that arrived while connecting, handled once the stream is open.
    early: Vec<Command>,
    shared: Arc<RwLock<NetworkState>>,
    events: broadcast::Sender<Event>,
    transport: Arc<dyn Transport>,
    pacing: Pacing,
    backoff: Duration,
    /// When recent connections were opened, for the session limit.
    sessions: VecDeque<Instant>,
}

/// A number from 0 to 1. The standard library seeds each `RandomState`
/// differently, which is plenty for spreading a wait.
fn roll() -> f64 {
    RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64
}

impl Runner {
    fn publish(&self, state: ConnState, detail: Option<String>) {
        let _ = self.events.send(Event::State {
            network: self.id,
            state,
            detail,
        });
    }

    async fn run(mut self, mut session: Session) {
        let mut next = Next::Go;
        loop {
            while matches!(next, Next::Go)
                && let Some(until) = self.over_limit()
            {
                next = self.idle(Until::Penalty(until)).await;
            }
            if matches!(next, Next::Gone) {
                return;
            }
            self.publish(ConnState::Connecting, None);
            let exit = self.attempt(&mut session).await;
            let detail = match &exit {
                Exit::Stop => None,
                Exit::Lost(e) | Exit::Refused(e) => Some(e.clone()),
                Exit::Replace(_) => Some("the network changed".into()),
                Exit::Suspended(_) => Some("suspended".into()),
            };
            // First, so that whoever hears about it does not find us registered.
            self.shared.write().unwrap().registered = false;
            self.publish(ConnState::Disconnected, detail);

            let mut waited = false;
            let until = match exit {
                Exit::Stop | Exit::Refused(_) => Until::Asked,
                Exit::Suspended(done) => {
                    drop(done);
                    Until::Resume
                }
                Exit::Lost(_) if !session.config.reconnect => Until::Asked,
                Exit::Lost(_) => {
                    waited = true;
                    let extra = if self.pacing.spread {
                        roll() / 2.0
                    } else {
                        0.0
                    };
                    Until::Time(Instant::now() + self.backoff.mul_f64(1.0 + extra))
                }
                Exit::Replace(wait) => Until::Time(Instant::now() + wait),
            };
            if waited {
                self.backoff = (self.backoff * 2).min(self.pacing.max);
            }
            next = self.idle(until).await;
        }
    }

    /// When the session limit next allows a connection, if it does not now.
    fn over_limit(&mut self) -> Option<Instant> {
        let limit = self.pacing.limit.as_ref()?;
        let now = Instant::now();
        while self
            .sessions
            .front()
            .is_some_and(|t| now.duration_since(*t) > limit.within)
        {
            self.sessions.pop_front();
        }
        (self.sessions.len() >= limit.sessions).then(|| now + limit.wait)
    }

    /// Wait without a connection until it is time to make one.
    async fn idle(&mut self, mut until: Until) -> Next {
        loop {
            let msg = match until {
                Until::Asked | Until::Resume => self.rx.recv().await,
                Until::Time(t) | Until::Penalty(t) => tokio::select! {
                    _ = tokio::time::sleep_until(t) => {
                        if matches!(until, Until::Penalty(_)) {
                            self.sessions.clear();
                        }
                        return Next::Go;
                    }
                    m = self.rx.recv() => m,
                },
            };
            let Some(msg) = msg else { return Next::Gone };
            match msg {
                Msg::Command(Command::Connect) => return Next::Asked,
                // Stay down until an explicit Connect.
                Msg::Command(Command::Disconnect { .. }) => until = Until::Asked,
                Msg::Command(_) => {
                    if matches!(until, Until::Time(_)) {
                        return Next::Go;
                    }
                }
                Msg::Control(Control::Suspend { .. }) => {
                    if !matches!(until, Until::Asked) {
                        until = Until::Resume;
                    }
                }
                Msg::Control(Control::Resume) => {
                    if matches!(until, Until::Resume | Until::Time(_)) {
                        self.backoff = self.pacing.first;
                        return Next::Go;
                    }
                }
                Msg::Control(Control::NetworkChanged) => {
                    if let Until::Time(t) = until {
                        self.backoff = self.pacing.first;
                        until = Until::Time(t.min(Instant::now() + self.pacing.settle));
                    }
                }
                Msg::Control(Control::ReconnectNow { asked }) => {
                    if asked {
                        self.backoff = self.pacing.first;
                        return Next::Asked;
                    }
                    if matches!(until, Until::Time(_)) {
                        self.backoff = self.pacing.first;
                        return Next::Go;
                    }
                }
            }
        }
    }

    /// Open a connection and run it to its end.
    async fn attempt(&mut self, session: &mut Session) -> Exit {
        let cfg = &session.config;
        let mut dial = self.transport.connect(Endpoint {
            network: cfg.name.clone(),
            host: cfg.host.clone(),
            port: cfg.port,
            tls: cfg.tls,
            tls_insecure: cfg.tls_insecure,
        });
        let stream = loop {
            tokio::select! {
                res = &mut dial => match res {
                    Ok(s) => break s,
                    Err(e) => {
                        self.early.clear();
                        return Exit::Lost(e.to_string());
                    }
                },
                msg = self.rx.recv() => match msg {
                    None | Some(Msg::Command(Command::Disconnect { .. })) => return Exit::Stop,
                    Some(Msg::Command(cmd)) => self.early.push(cmd),
                    Some(Msg::Control(Control::Suspend { done, .. })) => return Exit::Suspended(done),
                    // The attempt went out over a path that is gone.
                    Some(Msg::Control(Control::NetworkChanged)) => {
                        return Exit::Replace(self.pacing.settle);
                    }
                    Some(Msg::Control(Control::ReconnectNow { asked: true })) => {
                        return Exit::Replace(Duration::ZERO);
                    }
                    Some(Msg::Control(_)) => {}
                },
            }
        };
        self.backoff = self.pacing.first;
        self.sessions.push_back(Instant::now());
        if self.sessions.len() > 16 {
            self.sessions.pop_front();
        }
        self.connection(session, stream).await
    }

    async fn connection(&mut self, session: &mut Session, stream: conn::BoxStream) -> Exit {
        let (mut reader, writer) = conn::split(stream);
        let (queue, writer_task) = conn::spawn_writer(writer);
        let mut writer_task = Writer(writer_task);
        let id = session.id;
        let (shared, events) = (self.shared.clone(), self.events.clone());

        // Publish state and events, then queue outgoing lines.
        let flush = |out: Output, session: &Session, prio: &dyn Fn(&Message) -> Priority| {
            *shared.write().unwrap() = session.state.clone();
            for e in out.events {
                let _ = events.send(e);
            }
            for m in out.send {
                let _ = events.send(Event::Raw {
                    network: id,
                    msg: m.clone(),
                    outgoing: true,
                });
                let _ = queue.send((prio(&m), m.to_wire()));
            }
        };

        flush(session.start(), session, &Priority::of);

        let mut early: VecDeque<Command> = std::mem::take(&mut self.early).into();
        let mut pinged = false;
        let mut heard = Instant::now();
        // Set while finding out whether the connection survived a network change:
        // first when to ask, then when to give up.
        let mut ask_at: Option<Instant> = None;
        let mut answer_by: Option<Instant> = None;
        loop {
            let silence = if pinged { PING_TIMEOUT } else { PING_IDLE };
            let due = [Some(heard + silence), ask_at, answer_by]
                .into_iter()
                .flatten()
                .min()
                .expect("the silence deadline is always set");
            tokio::select! {
                res = &mut writer_task.0 => {
                    let detail = match res {
                        Ok(Err(e)) => e.to_string(),
                        _ => "writer stopped".to_string(),
                    };
                    return Exit::Lost(detail);
                }
                _ = tokio::time::sleep_until(due) => {
                    if answer_by.is_some_and(|t| t <= due) {
                        return Exit::Replace(Duration::ZERO);
                    }
                    let ping = |token: &str| Output {
                        send: vec![Message::new("PING", vec![token.into()])],
                        ..Default::default()
                    };
                    if ask_at.is_some_and(|t| t <= due) {
                        ask_at = None;
                        answer_by = Some(Instant::now() + self.pacing.probe);
                        flush(ping("murk"), session, &Priority::of);
                        continue;
                    }
                    if pinged {
                        return Exit::Lost("ping timeout".into());
                    }
                    pinged = true;
                    heard = Instant::now();
                    flush(ping("murk"), session, &Priority::of);
                }
                line = reader.next_line() => {
                    let line = match line {
                        Ok(Some(l)) => l,
                        Ok(None) => return Exit::Lost("connection closed".into()),
                        Err(e) => return Exit::Lost(e.to_string()),
                    };
                    pinged = false;
                    heard = Instant::now();
                    answer_by = None;
                    let Ok(msg) = Message::parse(&line) else { continue };
                    let mut out = session.handle(&msg);
                    let fatal = out.fatal.take();
                    flush(out, session, &|m| Priority::of_answer(m, &msg));
                    if let Some(why) = fatal {
                        return Exit::Refused(why);
                    }
                }
                msg = next_msg(&mut early, &mut self.rx) => {
                    let Some(msg) = msg else { return Exit::Stop };
                    let (cmd, mut leaving) = match msg {
                        Msg::Command(Command::Connect) | Msg::Control(Control::Resume) => continue,
                        Msg::Command(cmd) => (cmd, None),
                        Msg::Control(Control::NetworkChanged) => {
                            ask_at = Some(Instant::now() + self.pacing.settle);
                            continue;
                        }
                        Msg::Control(Control::ReconnectNow { .. }) => {
                            ask_at = Some(Instant::now());
                            continue;
                        }
                        Msg::Control(Control::Suspend { reason, done }) => {
                            (Command::Disconnect { reason }, Some(done))
                        }
                    };
                    let quitting = matches!(cmd, Command::Disconnect { .. });
                    let history = matches!(cmd, Command::History { .. });
                    let out = session.command(cmd);
                    flush(out, session, &|m| {
                        if history { Priority::Background } else { Priority::of(m) }
                    });
                    if quitting {
                        // Close the queue so the writer exits once QUIT is on the wire, then
                        // give the server a moment to close. Both waits are bounded.
                        // Incoming lines are still handled so replies and echoes are not lost.
                        drop(queue);
                        let drain = if leaving.is_some() { SUSPEND_DRAIN } else { QUIT_DRAIN };
                        let mut deadline = Instant::now() + drain;
                        let mut written = false;
                        loop {
                            tokio::select! {
                                _ = &mut writer_task.0, if !written => {
                                    written = true;
                                    deadline = deadline.min(Instant::now() + Duration::from_secs(2));
                                }
                                line = reader.next_line() => {
                                    let Ok(Some(line)) = line else { break };
                                    let Ok(msg) = Message::parse(&line) else { continue };
                                    for e in session.handle(&msg).events {
                                        let _ = events.send(e);
                                    }
                                }
                                _ = tokio::time::sleep_until(deadline) => break,
                            }
                        }
                        *shared.write().unwrap() = session.state.clone();
                        return match leaving.take() {
                            Some(done) => Exit::Suspended(done),
                            None => Exit::Stop,
                        };
                    }
                }
            }
        }
    }
}

/// Ends with its connection. Left alone, the task would hold the socket open and
/// go on writing to a server we no longer listen to.
struct Writer(tokio::task::JoinHandle<std::io::Result<()>>);

impl Drop for Writer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Commands that arrived while connecting come before newer ones.
async fn next_msg(
    early: &mut VecDeque<Command>,
    rx: &mut mpsc::UnboundedReceiver<Msg>,
) -> Option<Msg> {
    match early.pop_front() {
        Some(c) => Some(Msg::Command(c)),
        None => rx.recv().await,
    }
}
