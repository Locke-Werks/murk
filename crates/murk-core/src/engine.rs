//! The async engine: one task per network, a command channel in and an event bus out.

use crate::config::{NetworkConfig, Pacing};
#[cfg(feature = "sockets")]
use crate::conn::SocketTransport;
use crate::conn::{self, CertificateError, Endpoint, Item, Priority, Transport, Wrote};
use crate::event::{Command, ConnState, Event, NetworkId, SignInFailure};
use crate::session::{Output, Refused, Session};
use crate::state::NetworkState;
use murk_proto::Message;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

const EVENT_CAPACITY: usize = 4096;
/// Silence after which we PING the server, and then give up.
const PING_IDLE: Duration = Duration::from_secs(120);
/// How long a server may take over a sign-in that is required.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(30);
const PING_TIMEOUT: Duration = Duration::from_secs(60);
/// How long opening a connection may take, with the TLS handshake. Long enough for the
/// system to give up on one address and try the next.
const DIAL_TIMEOUT: Duration = Duration::from_secs(60);
/// How often to ask for the configured nick while another one is in use.
const REGAIN: Duration = Duration::from_secs(60);
/// Longest we wait for queued lines (and the QUIT behind them) to be written.
pub const QUIT_DRAIN: Duration = Duration::from_secs(8);
/// The same when suspending, where the system allows only a few seconds in all.
pub const SUSPEND_DRAIN: Duration = Duration::from_secs(2);
/// How long before the end of either the QUIT goes out at the latest.
const LAST_MARGIN: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Engine {
    fates: Fates,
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
    retry_at: Arc<Mutex<Option<Instant>>>,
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
    Resume {
        /// The caller named this network, which also starts one never connected.
        named: bool,
        /// With the channels and commands of the settings, see `Session::visit`.
        join: bool,
    },
    NetworkChanged,
    /// `asked` when a person named this network, which also starts a stopped one.
    ReconnectNow {
        asked: bool,
    },
    /// Somebody wrote a message. It hurries as `ReconnectNow` does, but leaves alone a
    /// server that has not welcomed us yet: that may take a while.
    Retry,
    Reconfigure(Box<NetworkConfig>),
}

#[cfg(feature = "sockets")]
impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// How many of the last answers about messages are kept, see `Engine::fate`.
const FATES: usize = 1000;

/// Tells about `Written` and `Unwritten`, and remembers it for a receiver that is too
/// slow for the channel.
#[derive(Clone)]
struct Fates {
    events: broadcast::Sender<Event>,
    kept: Arc<Mutex<VecDeque<Event>>>,
}

fn is_fate_of(ev: &Event, n: NetworkId, message: u64) -> bool {
    match ev {
        Event::Written { network, id, .. } => (*network, *id) == (n, message),
        Event::Unwritten { network, id, .. } => (*network, *id) == (n, Some(message)),
        _ => false,
    }
}

impl Fates {
    fn tell(&self, ev: Event) {
        if !matches!(ev, Event::Unwritten { id: None, .. }) {
            let mut kept = self.kept.lock().unwrap();
            if kept.len() >= FATES {
                kept.pop_front();
            }
            kept.push_back(ev.clone());
        }
        let _ = self.events.send(ev);
    }
}

impl Engine {
    /// An engine that opens its own sockets.
    #[cfg(feature = "sockets")]
    pub fn new() -> Self {
        Self::with_transport(Arc::new(SocketTransport))
    }

    /// An engine whose connections are opened by the caller.
    pub fn with_transport(transport: Arc<dyn Transport>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Engine {
            fates: Fates {
                events: events.clone(),
                kept: Arc::default(),
            },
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
        self.add(config, None)
    }

    /// Register a network without connecting it. `Command::Connect`, `reconnect_now`
    /// and `resume_only` start it when they name it; nothing else does.
    pub fn add_network_stopped(&self, config: NetworkConfig) -> NetworkId {
        self.add(config, Some(Until::Started))
    }

    fn add(&self, config: NetworkConfig, wait: Option<Until>) -> NetworkId {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let state = Arc::new(RwLock::new(NetworkState::default()));
        let retry_at = Arc::new(Mutex::new(None));
        let handle = Handle {
            retry_at: Arc::clone(&retry_at),
            tx,
            state: state.clone(),
            config: config.clone(),
        };
        self.networks.write().unwrap().insert(id, handle);
        let runner = Runner {
            retry_at,
            id,
            rx,
            early: Vec::new(),
            shared: state,
            events: self.events.clone(),
            fates: self.fates.clone(),
            transport: self.transport.clone(),
            backoff: config.pacing.first,
            pacing: config.pacing.clone(),
            sessions: VecDeque::new(),
        };
        tokio::spawn(runner.run(Session::new(id, config), wait));
        id
    }

    /// Use other settings for a network, which keeps its id. It reconnects at once
    /// when it was up or trying and they change where or as whom it connects, and
    /// also when its certificate or login had stopped it. A new nick is asked for
    /// on the open connection. Channels and commands wait for the next one.
    pub fn reconfigure(&self, id: NetworkId, config: NetworkConfig) {
        if let Some(h) = self.networks.write().unwrap().get_mut(&id) {
            h.config = config.clone();
            let _ =
                h.tx.send(Msg::Control(Control::Reconfigure(Box::new(config))));
        }
    }

    /// The `Event::Written` or `Event::Unwritten` for a message sent with
    /// `Command::Typed`, if it came already. For a receiver that missed events.
    pub fn fate(&self, network: NetworkId, id: u64) -> Option<Event> {
        let kept = self.fates.kept.lock().unwrap();
        let mut newest = kept.iter().rev();
        newest.find(|e| is_fate_of(e, network, id)).cloned()
    }

    pub fn send(&self, network: NetworkId, cmd: Command) -> bool {
        if let Command::Typed { id, .. } = &cmd {
            // Sent once more under the same id, so the old answer is not about it.
            let mut kept = self.fates.kept.lock().unwrap();
            kept.retain(|e| !is_fate_of(e, network, *id));
        }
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

    /// How long until a network without a connection tries again by itself. `None` when
    /// it is connected or trying, and when it waits for something else than time.
    /// `reconnect_now` with its id cuts any such wait short.
    pub fn retry_in(&self, network: NetworkId) -> Option<Duration> {
        let nets = self.networks.read().unwrap();
        let at = *nets.get(&network)?.retry_at.lock().unwrap();
        at.map(|t| t.saturating_duration_since(Instant::now()))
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

    /// Reconnect at once whatever `suspend` took down. A network that is up without
    /// its channels, see `resume_only`, stays up and joins them.
    pub fn resume(&self) {
        self.control_all(|| Control::Resume {
            named: false,
            join: true,
        });
    }

    /// Reconnect only these; the others stay suspended until a later `resume`.
    /// Without `join` the commands and channels of the settings wait for that too,
    /// so that a short look does not show in every channel. One that was never
    /// connected is started, one the user disconnected is not.
    pub fn resume_only(&self, networks: &[NetworkId], join: bool) {
        let nets = self.networks.read().unwrap();
        for h in networks.iter().filter_map(|id| nets.get(id)) {
            let _ =
                h.tx.send(Msg::Control(Control::Resume { named: true, join }));
        }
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

    /// Like `reconnect_now` for one network, but one that was stopped stays stopped,
    /// and one that is signing in is not disturbed.
    pub fn retry(&self, network: NetworkId) {
        if let Some(h) = self.networks.read().unwrap().get(&network) {
            let _ = h.tx.send(Msg::Control(Control::Retry));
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
    /// The sign-in the settings require did not succeed.
    SignIn(SignInFailure),
    /// The server did not let us in the way we introduced ourselves.
    Refused(Refused),
    /// The server's certificate is not good enough.
    Certificate(CertificateError),
    /// Connection dropped; reconnect if configured.
    Lost(String),
    /// The settings changed; connect again with the new ones.
    Reconfigured,
    /// The connection is no longer any good; replace it after this wait.
    Replace(Duration),
    Suspended(oneshot::Sender<()>),
}

/// What a network without a connection is waiting for.
#[derive(Clone, Copy)]
enum Until {
    /// An explicit Connect.
    Asked,
    /// The same, for a network that has not been connected yet.
    Started,
    /// Other settings, or an explicit Connect.
    Settings,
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
    fates: Fates,
    shared: Arc<RwLock<NetworkState>>,
    events: broadcast::Sender<Event>,
    transport: Arc<dyn Transport>,
    pacing: Pacing,
    backoff: Duration,
    /// When it goes on by itself, while it waits for that.
    retry_at: Arc<Mutex<Option<Instant>>>,
    /// When recent connections were opened, for the session limit.
    sessions: VecDeque<Instant>,
}

/// A number from 0 to 1. The standard library seeds each `RandomState`
/// differently, which is plenty for spreading a wait.
fn roll() -> f64 {
    RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64
}

/// Whether a connection made with one of these would do for the other. The nick is
/// left out, as it can change on an open connection.
fn same_connection(a: &NetworkConfig, b: &NetworkConfig) -> bool {
    let from_nick = |c: &NetworkConfig| !c.own_username && c.username == c.nick;
    let same_user = a.username == b.username || from_nick(a) && from_nick(b);
    (&a.host, a.port, a.tls, a.tls_insecure) == (&b.host, b.port, b.tls, b.tls_insecure)
        && (&a.pin, &a.client_cert) == (&b.pin, &b.client_cert)
        && (&a.password, &a.sasl) == (&b.password, &b.sasl)
        && same_user
        && a.realname == b.realname
}

/// How a connection ended by this error is over. The certificate's problem may be
/// wrapped by the transport.
fn ended_by(error: &io::Error) -> Exit {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = next {
        if let Some(problem) = e.downcast_ref::<CertificateError>() {
            return Exit::Certificate(problem.clone());
        }
        // `source` of an io::Error passes over the error it was made from.
        next = match e.downcast_ref::<io::Error>().and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => e.source(),
        };
    }
    Exit::Lost(error.to_string())
}

/// Whether what this sends can wait for what the person writes.
fn can_wait(cmd: &Command) -> bool {
    match cmd {
        Command::History { .. } | Command::Chathistory(_) | Command::MarkRead { .. } => true,
        Command::Labeled { command, .. } => can_wait(command),
        // The question how far another device has read.
        Command::Raw(line) => line.starts_with("MARKREAD "),
        _ => false,
    }
}

impl Runner {
    fn publish(&self, state: ConnState, detail: Option<String>) {
        let _ = self.events.send(Event::State {
            network: self.id,
            state,
            detail,
        });
    }

    /// Take over new settings. True when they need a new connection.
    fn adopt(&mut self, session: &mut Session, config: NetworkConfig) -> bool {
        let mut same = same_connection(&session.config, &config);
        same &= match (session.config.sasl_required, config.sasl_required) {
            (false, true) => session.signed_in(),
            (true, false) => session.state.registered,
            _ => true,
        };
        self.pacing = config.pacing.clone();
        if !same {
            session.without_account = false;
            self.backoff = self.pacing.first;
        }
        session.config = config;
        !same
    }

    async fn run(mut self, mut session: Session, wait: Option<Until>) {
        let mut next = match wait {
            Some(until) => self.idle(until, &mut session).await,
            None => Next::Go,
        };
        loop {
            while matches!(next, Next::Go)
                && let Some(until) = self.over_limit()
            {
                next = self.idle(Until::Penalty(until), &mut session).await;
            }
            if matches!(next, Next::Gone) {
                return;
            }
            self.publish(ConnState::Connecting, None);
            let exit = match (self.attempt(&mut session).await, session.refused.take()) {
                (Exit::Lost(_), Some(refused)) => Exit::Refused(refused),
                (exit, _) => exit,
            };
            let detail = match &exit {
                Exit::Stop => None,
                Exit::Lost(e) => Some(e.clone()),
                Exit::SignIn(cause) => Some(cause.to_string()),
                Exit::Refused(refused) => Some(refused.to_string()),
                Exit::Certificate(problem) => Some(problem.to_string()),
                Exit::Reconfigured => Some("the settings changed".into()),
                Exit::Replace(_) => Some("the network changed".into()),
                Exit::Suspended(_) => Some("suspended".into()),
            };
            // First, so that whoever hears about it does not find us registered.
            self.shared.write().unwrap().registered = false;
            if let Exit::Certificate(problem) = &exit {
                let _ = self.events.send(Event::Certificate {
                    network: self.id,
                    problem: problem.clone(),
                });
            }
            if let Exit::SignIn(cause) = &exit {
                let _ = self.events.send(Event::SignInFailed {
                    network: self.id,
                    cause: cause.clone(),
                });
            }
            self.publish(ConnState::Disconnected, detail);

            let mut waited = false;
            let until = match exit {
                Exit::Stop => {
                    session.without_account = false;
                    Until::Asked
                }
                Exit::SignIn(SignInFailure::Refused(_)) => Until::Settings,
                Exit::Refused(Refused { passes: false, .. }) => Until::Settings,
                Exit::Certificate(_)
                    if session.config.hold_untrusted || session.config.pin.is_some() =>
                {
                    Until::Settings
                }
                Exit::Reconfigured => {
                    next = Next::Asked;
                    continue;
                }
                Exit::Suspended(done) => {
                    session.visit = false;
                    drop(done);
                    Until::Resume
                }
                Exit::Lost(_) | Exit::Certificate(_) | Exit::SignIn(_) | Exit::Refused(_)
                    if !session.config.reconnect =>
                {
                    Until::Asked
                }
                Exit::Lost(_) | Exit::Certificate(_) | Exit::SignIn(_) | Exit::Refused(_) => {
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
            next = self.idle(until, &mut session).await;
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
    async fn idle(&mut self, until: Until, session: &mut Session) -> Next {
        let next = self.wait(until, session).await;
        *self.retry_at.lock().unwrap() = None;
        next
    }

    async fn wait(&mut self, mut until: Until, session: &mut Session) -> Next {
        // Sent by somebody who could not know yet that there is no connection.
        let mut unaware = self.rx.len();
        loop {
            *self.retry_at.lock().unwrap() = match until {
                Until::Time(t) | Until::Penalty(t) => Some(t),
                _ => None,
            };
            let msg = match until {
                Until::Asked | Until::Started | Until::Settings | Until::Resume => {
                    self.rx.recv().await
                }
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
            let could_not_know = unaware > 0;
            unaware = unaware.saturating_sub(1);
            match msg {
                Msg::Command(cmd @ (Command::Connect | Command::ConnectWithoutAccount)) => {
                    session.visit = false;
                    session.without_account = matches!(cmd, Command::ConnectWithoutAccount);
                    return Next::Asked;
                }
                // Stay down until an explicit Connect.
                Msg::Command(Command::Disconnect { .. }) => {
                    session.without_account = false;
                    until = Until::Asked;
                }
                Msg::Command(cmd) => {
                    if let Some(cmd) = self.give_back(cmd)
                        && could_not_know
                    {
                        self.not_sent(&cmd);
                    }
                    if matches!(until, Until::Time(_)) {
                        return Next::Go;
                    }
                }
                Msg::Control(Control::Suspend { .. }) => {
                    session.visit = false;
                    if matches!(until, Until::Resume | Until::Time(_) | Until::Penalty(_)) {
                        until = Until::Resume;
                    }
                }
                Msg::Control(Control::Resume { named, join }) => {
                    let go = matches!(until, Until::Resume | Until::Time(_))
                        || named && matches!(until, Until::Started);
                    if join {
                        session.visit = false;
                    } else if go {
                        session.visit = true;
                    }
                    if go {
                        self.backoff = self.pacing.first;
                        return Next::Go;
                    }
                }
                Msg::Control(Control::NetworkChanged) => {
                    if let Until::Time(_) = until {
                        self.backoff = self.pacing.first;
                        until = Until::Time(Instant::now() + self.pacing.settle);
                    }
                }
                Msg::Control(Control::Reconfigure(config)) => {
                    let moved = self.adopt(session, *config);
                    let go = match until {
                        Until::Settings => true,
                        Until::Time(_) | Until::Penalty(_) => moved,
                        Until::Asked | Until::Started | Until::Resume => false,
                    };
                    if go {
                        return Next::Asked;
                    }
                }
                Msg::Control(ctl @ (Control::ReconnectNow { .. } | Control::Retry)) => {
                    if matches!(ctl, Control::ReconnectNow { asked: true }) {
                        session.visit = false;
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
        // What was said before it began counts for this attempt.
        loop {
            match self.rx.try_recv() {
                // This is the new attempt they ask for.
                Ok(Msg::Control(Control::ReconnectNow { .. })) => {}
                Ok(Msg::Control(Control::Reconfigure(config))) => {
                    self.adopt(session, *config);
                }
                Ok(msg) => {
                    if let Some(exit) = self.while_dialing(session, Some(msg)) {
                        return exit;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => return Exit::Stop,
            }
        }
        let cfg = &session.config;
        let mut dial = self.transport.connect(Endpoint {
            network: cfg.name.clone(),
            host: cfg.host.clone(),
            port: cfg.port,
            tls: cfg.tls,
            tls_insecure: cfg.tls_insecure,
            pin: cfg.pin.clone(),
            client_cert: cfg.client_cert.clone(),
        });
        let give_up = Instant::now() + DIAL_TIMEOUT;
        let stream = loop {
            let failed = tokio::select! {
                res = &mut dial => match res {
                    Ok(s) => break s,
                    Err(e) => ended_by(&e),
                },
                _ = tokio::time::sleep_until(give_up) => {
                    Exit::Lost("the server did not answer in time".into())
                }
                msg = self.rx.recv() => match self.while_dialing(session, msg) {
                    Some(exit) => return exit,
                    None => continue,
                },
            };
            for cmd in std::mem::take(&mut self.early) {
                self.not_sent(&cmd);
            }
            return failed;
        };
        self.sessions.push_back(Instant::now());
        if self.sessions.len() > 16 {
            self.sessions.pop_front();
        }
        self.connection(session, stream).await
    }

    /// Act on a message that comes while there is no connection yet. Returns why the
    /// attempt ends, if it does.
    fn while_dialing(&mut self, session: &mut Session, msg: Option<Msg>) -> Option<Exit> {
        match msg {
            None | Some(Msg::Command(Command::Disconnect { .. })) => return Some(Exit::Stop),
            Some(Msg::Command(Command::ConnectWithoutAccount)) => session.without_account = true,
            Some(Msg::Command(cmd)) => self.early.extend(self.give_back(cmd)),
            Some(Msg::Control(Control::Suspend { done, .. })) => {
                return Some(Exit::Suspended(done));
            }
            // The attempt went out over a path that is gone.
            Some(Msg::Control(Control::NetworkChanged)) => {
                return Some(Exit::Replace(self.pacing.settle));
            }
            Some(Msg::Control(Control::ReconnectNow { asked: true })) => {
                return Some(Exit::Replace(Duration::ZERO));
            }
            Some(Msg::Control(Control::Reconfigure(config))) => {
                return self.adopt(session, *config).then_some(Exit::Reconfigured);
            }
            Some(Msg::Control(Control::Resume { join: true, .. })) => session.visit = false,
            Some(Msg::Control(_)) => {}
        }
        None
    }

    /// Tell about a command that is dropped.
    fn not_sent(&self, cmd: &Command) {
        if let Some(rest) = name_of(cmd) {
            let _ = self.events.send(Event::Unwritten {
                network: self.id,
                id: None,
                started: false,
                torn: None,
                rest,
            });
        }
    }

    /// A message that came while nobody could send it goes back. Other commands are
    /// returned.
    fn give_back(&self, cmd: Command) -> Option<Command> {
        let Command::Typed { id, command } = cmd else {
            return Some(cmd);
        };
        self.fates.tell(Event::Unwritten {
            network: self.id,
            id: Some(id),
            started: false,
            torn: None,
            rest: text_of(&command),
        });
        None
    }

    async fn connection(&mut self, session: &mut Session, stream: conn::BoxStream) -> Exit {
        let (reader, writer) = conn::split(stream);
        let (queue, mut wrote, writer_task) = conn::spawn_writer(writer);
        let mut writer_task = Writer(writer_task);
        let mut ledger = Ledger {
            network: self.id,
            fates: self.fates.clone(),
            next: 0,
            lines: VecDeque::new(),
        };
        let exit = self
            .converse(
                session,
                reader,
                queue,
                &mut wrote,
                &mut writer_task,
                &mut ledger,
            )
            .await;
        // Only when the writer has ended is it certain what it has not written.
        if !writer_task.0.is_finished() {
            writer_task.0.abort();
            let _ = (&mut writer_task.0).await;
        }
        while let Ok(w) = wrote.try_recv() {
            ledger.note(w);
        }
        ledger.close();
        exit
    }

    async fn converse(
        &mut self,
        session: &mut Session,
        mut reader: conn::LineReader,
        queue: conn::WriteQueue,
        wrote: &mut mpsc::UnboundedReceiver<Wrote>,
        writer_task: &mut Writer,
        ledger: &mut Ledger,
    ) -> Exit {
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
                let _ = queue.send(Item {
                    prio: prio(&m),
                    line: m.to_wire(),
                    key: None,
                });
            }
        };

        flush(session.start(), session, &Priority::own);

        let mut early: VecDeque<Command> = std::mem::take(&mut self.early).into();
        let mut pinged = false;
        let mut heard = Instant::now();
        // Set while finding out whether the connection survived a network change:
        // first when to ask, then when to give up.
        let mut ask_at: Option<Instant> = None;
        let mut answer_by: Option<Instant> = None;
        let mut regain = Instant::now() + REGAIN;
        let mut sign_in_by: Option<Instant> = None;
        loop {
            let silence = if pinged { PING_TIMEOUT } else { PING_IDLE };
            let regain_at = session.config.regain_nick.then_some(regain);
            sign_in_by = session
                .awaits_sign_in()
                .then(|| sign_in_by.unwrap_or_else(|| Instant::now() + SIGN_IN_TIMEOUT));
            let due = [
                Some(heard + silence),
                ask_at,
                answer_by,
                regain_at,
                sign_in_by,
            ]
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
                Some(w) = wrote.recv() => ledger.note(w),
                _ = tokio::time::sleep_until(due) => {
                    if sign_in_by.is_some_and(|t| t <= due) {
                        return Exit::SignIn(SignInFailure::NoAnswer);
                    }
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
                        flush(ping("murk"), session, &Priority::own);
                        continue;
                    }
                    if heard + silence > due {
                        regain = Instant::now() + REGAIN;
                        flush(session.regain(), session, &|_| Priority::Background);
                        continue;
                    }
                    if pinged {
                        return Exit::Lost("ping timeout".into());
                    }
                    pinged = true;
                    heard = Instant::now();
                    flush(ping("murk"), session, &Priority::own);
                }
                line = reader.next_line() => {
                    let line = match line {
                        Ok(None) if session.awaits_sign_in() => {
                            return Exit::SignIn(SignInFailure::NoAnswer);
                        }
                        Ok(Some(l)) => l,
                        Ok(None) => return Exit::Lost("connection closed".into()),
                        Err(e) => return ended_by(&e),
                    };
                    pinged = false;
                    heard = Instant::now();
                    answer_by = None;
                    let Ok(msg) = Message::parse(&line) else { continue };
                    let mut out = session.handle(&msg);
                    let fatal = out.fatal.take();
                    flush(out, session, &|m| Priority::of_answer(m, &msg));
                    if let Some(why) = fatal {
                        return Exit::SignIn(why);
                    }
                    // Not before: a server that is full takes the connection and
                    // then closes it, and must not be asked again at the first pace.
                    if session.state.registered {
                        self.backoff = self.pacing.first;
                        session.refused = None;
                    }
                    if session.refused.as_ref().is_some_and(|r| r.hopeless) {
                        return Exit::Lost(String::new());
                    }
                }
                msg = next_msg(&mut early, &mut self.rx) => {
                    let Some(msg) = msg else { return Exit::Stop };
                    let (cmd, leaving) = match msg {
                        Msg::Command(Command::ConnectWithoutAccount)
                            if !session.state.registered && !session.without_account =>
                        {
                            session.without_account = true;
                            return Exit::Reconfigured;
                        }
                        Msg::Command(Command::Connect | Command::ConnectWithoutAccount) => continue,
                        Msg::Command(cmd) if !session.state.registered => {
                            match self.give_back(cmd) {
                                Some(cmd) => (cmd, None),
                                None => continue,
                            }
                        }
                        Msg::Command(cmd) => (cmd, None),
                        Msg::Control(Control::Resume { join, .. }) => {
                            if join && std::mem::take(&mut session.visit) && session.state.registered {
                                flush(held_back(session), session, &Priority::own);
                            }
                            continue;
                        }
                        Msg::Control(Control::Reconfigure(config)) => {
                            let renamed = config.nick != session.config.nick;
                            if self.adopt(session, *config) {
                                (Command::Disconnect { reason: None }, Some(Exit::Reconfigured))
                            } else if renamed && session.config.nick != session.state.nick {
                                (Command::Nick(session.config.nick.clone()), None)
                            } else {
                                continue;
                            }
                        }
                        Msg::Control(Control::NetworkChanged) => {
                            ask_at = Some(Instant::now() + self.pacing.settle);
                            continue;
                        }
                        Msg::Control(Control::Retry) if !session.state.registered => continue,
                        Msg::Control(Control::ReconnectNow { .. } | Control::Retry) => {
                            ask_at = Some(Instant::now());
                            continue;
                        }
                        Msg::Control(Control::Suspend { reason, done }) => {
                            (Command::Disconnect { reason }, Some(Exit::Suspended(done)))
                        }
                    };
                    let quitting = matches!(cmd, Command::Disconnect { .. });
                    let drain = match leaving {
                        Some(Exit::Suspended(_)) => SUSPEND_DRAIN,
                        _ => QUIT_DRAIN,
                    };
                    let last = Priority::Last(Instant::now() + drain - LAST_MARGIN);
                    let id = match &cmd {
                        Command::Typed { id, .. } => Some(*id),
                        _ => None,
                    };
                    // Joining again is not something the person typed just now.
                    let own = matches!(cmd, Command::Join { .. });
                    let can_wait = can_wait(&cmd);
                    let mut out = session.command(cmd);
                    let prio = |m: &Message| match () {
                        _ if quitting => last,
                        _ if can_wait => Priority::Background,
                        _ if own => Priority::own(m),
                        _ => Priority::of(m),
                    };
                    let watched = id.is_some() || prio_is_typed(&out, &prio);
                    let sending = if watched {
                        std::mem::take(&mut out.send)
                    } else {
                        Vec::new()
                    };
                    let copies = match id {
                        Some(_) => take_copies(&mut out),
                        None => Vec::new(),
                    };
                    flush(out, session, &prio);
                    for (m, key) in ledger.open(id, sending, copies) {
                        let _ = events.send(Event::Raw {
                            network: ledger.network,
                            msg: m.clone(),
                            outgoing: true,
                        });
                        let _ = queue.send(Item {
                            prio: prio(&m),
                            line: m.to_wire(),
                            key: Some(key),
                        });
                    }
                    if quitting {
                        // Close the queue so the writer exits once QUIT is on the wire, then
                        // give the server a moment to close. Both waits are bounded.
                        // Incoming lines are still handled so replies and echoes are not lost.
                        drop(queue);
                        let mut deadline = Instant::now() + drain;
                        let mut written = false;
                        loop {
                            tokio::select! {
                                _ = &mut writer_task.0, if !written => {
                                    written = true;
                                    deadline = deadline.min(Instant::now() + Duration::from_secs(2));
                                }
                                Some(w) = wrote.recv() => ledger.note(w),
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
                        return leaving.unwrap_or(Exit::Stop);
                    }
                }
            }
        }
    }
}

fn prio_is_typed(out: &Output, prio: &dyn Fn(&Message) -> Priority) -> bool {
    out.send.iter().any(|m| prio(m) == Priority::Normal)
}

/// Our own copies of what is being sent, on servers that do not repeat it.
fn take_copies(out: &mut Output) -> Vec<Event> {
    let (copies, rest) = std::mem::take(&mut out.events)
        .into_iter()
        .partition(|e| matches!(e, Event::Line(l) if l.own));
    out.events = rest;
    copies
}

/// What to call a command that was not sent. None for what nobody typed.
fn name_of(cmd: &Command) -> Option<String> {
    if can_wait(cmd) {
        return None;
    }
    let name = match cmd {
        Command::Labeled { command, .. } | Command::Typed { command, .. } => {
            return name_of(command);
        }
        Command::Raw(line) => {
            let line = line.trim_start();
            return Message::parse(line).ok().map(|m| m.command);
        }
        Command::Join { .. } => "JOIN",
        Command::Part { .. } => "PART",
        Command::Nick(_) => "NICK",
        Command::Notice { .. } => "NOTICE",
        Command::Say { .. } | Command::Reply { .. } => "PRIVMSG",
        Command::React { .. } => "TAGMSG",
        _ => return None,
    };
    Some(name.to_string())
}

fn text_of(cmd: &Command) -> String {
    match cmd {
        Command::Labeled { command, .. } | Command::Typed { command, .. } => text_of(command),
        Command::Say { text, .. } | Command::Reply { text, .. } => text.clone(),
        _ => String::new(),
    }
}

/// A line on its way to the server.
struct Pending {
    key: u64,
    /// The message it is a part of. Without one it is a command.
    id: Option<u64>,
    first: bool,
    begun: bool,
    /// How many lines the message has.
    lines: u32,
    text: String,
    copy: Option<Event>,
}

/// What the person sent and the writer has not written yet, in its order.
struct Ledger {
    network: NetworkId,
    fates: Fates,
    next: u64,
    lines: VecDeque<Pending>,
}

impl Ledger {
    fn open(
        &mut self,
        id: Option<u64>,
        sending: Vec<Message>,
        copies: Vec<Event>,
    ) -> Vec<(Message, u64)> {
        let mut copies = copies.into_iter();
        let mut keyed = Vec::new();
        let lines = sending.len() as u32;
        for (i, m) in sending.into_iter().enumerate() {
            self.next += 1;
            let text = match id {
                Some(_) => {
                    let body = m.params.last().cloned().unwrap_or_default();
                    match body.strip_prefix("\u{1}ACTION ") {
                        Some(b) => b.trim_end_matches('\u{1}').to_string(),
                        None => body,
                    }
                }
                None => m.command.clone(),
            };
            self.lines.push_back(Pending {
                key: self.next,
                id,
                first: i == 0,
                begun: false,
                lines,
                text,
                copy: copies.next(),
            });
            keyed.push((m, self.next));
        }
        if keyed.is_empty()
            && let Some(id) = id
        {
            let network = self.network;
            self.fates.tell(Event::Written { network, id, lines });
        }
        keyed
    }

    fn note(&mut self, w: Wrote) {
        let (Wrote::Begun(key) | Wrote::Done(key)) = w;
        let Some(i) = self.lines.iter().position(|l| l.key == key) else {
            return;
        };
        if matches!(w, Wrote::Begun(_)) {
            self.lines[i].begun = true;
            return;
        }
        let Some(done) = self.lines.remove(i) else {
            return;
        };
        if let Some(Event::Line(mut l)) = done.copy {
            // It may have waited for its turn.
            l.time = SystemTime::now();
            let _ = self.fates.events.send(Event::Line(l));
        }
        if let Some(id) = done.id
            && !self.lines.iter().any(|l| l.id == done.id)
        {
            let (network, lines) = (self.network, done.lines);
            self.fates.tell(Event::Written { network, id, lines });
        }
    }

    /// The connection is over: say what was not written.
    fn close(&mut self) {
        while let Some(head) = self.lines.pop_front() {
            let mut parts = vec![head];
            while parts[0].id.is_some() && self.lines.front().is_some_and(|l| l.id == parts[0].id) {
                parts.extend(self.lines.pop_front());
            }
            let started = !parts[0].first || parts[0].begun;
            let mut torn = None;
            if parts[0].begun {
                torn = Some(parts.remove(0));
            }
            let id = torn.as_ref().or(parts.first()).and_then(|p| p.id);
            let rest: Vec<String> = parts.into_iter().map(|p| p.text).collect();
            self.fates.tell(Event::Unwritten {
                network: self.network,
                id,
                started,
                torn: torn.map(|p| p.text),
                rest: rest.join("\n"),
            });
        }
    }
}

/// What a visit did not send after registration.
fn held_back(session: &mut Session) -> Output {
    let mut cmds: Vec<Command> = session
        .config
        .perform
        .iter()
        .cloned()
        .map(Command::Raw)
        .collect();
    if !session.config.autojoin.is_empty() {
        cmds.push(Command::Join {
            channel: session.config.autojoin.join(","),
            key: None,
        });
    }
    let mut all = Output::default();
    for cmd in cmds {
        let out = session.command(cmd);
        all.send.extend(out.send);
        all.events.extend(out.events);
    }
    all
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
