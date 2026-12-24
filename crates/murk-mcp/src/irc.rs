//! The connection: murk-core underneath, the gate on top.

use crate::config::{Config, ReplyPolicy};
use crate::gate::Gate;
use crate::secret;
use crate::social::{Clock, Wake};
use chrono::Timelike;
use murk_core::session::{SASL_REQUIRED, WHO_TOKEN};
use murk_core::{Command, ConnState, Engine, Event, NetworkConfig, NetworkId, NetworkState, Sasl};
use serde::Serialize;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, broadcast, mpsc};

const BACKOFF_MIN: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
/// A connection that lasted this long clears the backoff.
const STABLE: Duration = Duration::from_secs(300);
/// How often the social policy looks for something due.
const TICK: Duration = Duration::from_millis(250);

/// A random number from 0 to 1. The standard library seeds each `RandomState`
/// differently, which is plenty for picking a time.
fn roll() -> f64 {
    RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberInfo {
    pub nick: String,
    /// Null when the server has not told us.
    pub account: Option<String>,
    pub operator: bool,
    pub away: bool,
}

pub struct Irc {
    cfg: Config,
    engine: Engine,
    network: Mutex<Option<NetworkId>>,
    pub gate: Mutex<Gate>,
    status: Mutex<String>,
    connected: Mutex<bool>,
    /// Signalled when a message arrives or the connection changes.
    pub changed: Notify,
}

impl Irc {
    /// Nothing is connected until `start`.
    pub fn new(cfg: Config) -> Arc<Irc> {
        Arc::new(Irc {
            gate: Mutex::new(Gate::new(cfg.clone())),
            cfg,
            engine: Engine::new(),
            network: Mutex::new(None),
            status: Mutex::new("not connected".into()),
            connected: Mutex::new(false),
            changed: Notify::new(),
        })
    }

    pub fn start(self: &Arc<Self>, config_path: PathBuf, push: mpsc::UnboundedSender<Wake>) {
        if secret::recently_refused(&config_path) {
            self.set_status(
                false,
                "the last login was refused; not trying again for 15 minutes. Fix the password with murk-mcp set-password",
            );
            return;
        }
        let password = match secret::load(&self.cfg) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(false, &e);
                return;
            }
        };
        let mut n = NetworkConfig::new("murk-mcp", &self.cfg.host, &self.cfg.account);
        n.port = self.cfg.port;
        n.tls = self.cfg.tls;
        n.sasl = Some(Sasl::Plain {
            username: self.cfg.account.clone(),
            password,
        });
        n.sasl_required = true;
        n.ctcp_replies = false;
        n.autojoin = self.cfg.channels.clone();
        // Reconnecting is decided in `run`, which knows whether we ever logged in.
        n.reconnect = false;

        let events = self.engine.subscribe();
        let id = self.engine.add_network(n);
        *self.network.lock().unwrap() = Some(id);
        if self.cfg.reply_policy == ReplyPolicy::Social {
            let (me, push) = (self.clone(), push.clone());
            tokio::spawn(async move { me.pace(push).await });
        }
        let me = self.clone();
        tokio::spawn(async move { me.run(id, events, config_path, push).await });
    }

    /// Hand over what the social policy decides is due.
    async fn pace(&self, push: mpsc::UnboundedSender<Wake>) {
        loop {
            tokio::time::sleep(TICK).await;
            // An answer could not be sent, so it can wait for the connection.
            if !self.status().0 {
                continue;
            }
            let state = self.state();
            let local = chrono::Local::now();
            let clock = Clock {
                now: Instant::now(),
                minute: (local.hour() * 60 + local.minute()) as u16,
            };
            let due = self.gate.lock().unwrap().tick(&state, clock, &mut roll);
            if due.is_empty() {
                continue;
            }
            for w in due {
                let _ = push.send(w);
            }
            self.changed.notify_waiters();
        }
    }

    async fn run(
        self: Arc<Self>,
        id: NetworkId,
        mut events: broadcast::Receiver<Event>,
        config_path: PathBuf,
        push: mpsc::UnboundedSender<Wake>,
    ) {
        let mut backoff = BACKOFF_MIN;
        // Whether credentials went out on this connection without a verdict yet.
        let mut unproven = false;
        let mut up_since: Option<Instant> = None;
        loop {
            let event = match events.recv().await {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            match event {
                // Outgoing lines include the login. Never log or store them.
                Event::Raw {
                    msg,
                    outgoing: true,
                    ..
                } => {
                    if msg.command == "AUTHENTICATE" {
                        unproven = true;
                    }
                }
                Event::Raw { msg, .. } => {
                    if msg.command == "903" {
                        unproven = false;
                        secret::clear_refusal(&config_path);
                    }
                    let state = self.state();
                    // The name list says neither who is away nor who is logged
                    // in, and openers depend on both.
                    if msg.command == "366"
                        && self.cfg.reply_policy == ReplyPolicy::Social
                        && state.isupport.get("WHOX").is_some()
                        && let Some(channel) = msg
                            .param(1)
                            .and_then(|c| self.gate.lock().unwrap().allowed_channel(c, &state))
                    {
                        let who = format!("WHO {channel} %tnfa,{WHO_TOKEN}");
                        self.engine.send(id, Command::Raw(who));
                    }
                    let woke = self
                        .gate
                        .lock()
                        .unwrap()
                        .receive(&msg, &state, Instant::now());
                    if let Some(m) = woke {
                        let _ = push.send(Wake::Message(m));
                        self.changed.notify_waiters();
                    }
                }
                Event::OwnNick { nick, .. } => {
                    // The nick is the identity people address; never sit under another.
                    if nick.to_lowercase() != self.cfg.account.to_lowercase() {
                        self.set_status(false, "the server did not give us our own nick; stopped");
                        self.engine.send(id, Command::Disconnect { reason: None });
                        return;
                    }
                }
                Event::Joined { channel, .. } => {
                    let state = self.state();
                    let ok = self
                        .gate
                        .lock()
                        .unwrap()
                        .allowed_channel(&channel, &state)
                        .is_some();
                    if !ok {
                        self.engine.send(
                            id,
                            Command::Part {
                                channel,
                                reason: None,
                            },
                        );
                    }
                }
                Event::State {
                    state: ConnState::Connected,
                    ..
                } => {
                    up_since = Some(Instant::now());
                    self.set_status(true, "connected");
                }
                Event::State {
                    state: ConnState::Disconnected,
                    detail,
                    ..
                } => {
                    let detail = detail.unwrap_or_else(|| "disconnected".into());
                    // Losing the connection between login and verdict counts as a
                    // refusal: guessing wrong here is what gets an address banned.
                    if unproven || detail.starts_with(SASL_REQUIRED) {
                        secret::record_refusal(&config_path);
                        self.set_status(
                            false,
                            &format!("{detail}; stopped, no retry. Check the account and password"),
                        );
                        return;
                    }
                    if up_since.take().is_some_and(|t| t.elapsed() >= STABLE) {
                        backoff = BACKOFF_MIN;
                    }
                    self.set_status(false, &format!("{detail}; reconnecting"));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                    self.engine.send(id, Command::Connect);
                }
                _ => {}
            }
        }
    }

    fn set_status(&self, connected: bool, status: &str) {
        eprintln!("murk-mcp: {status}");
        *self.connected.lock().unwrap() = connected;
        *self.status.lock().unwrap() = status.to_string();
        self.changed.notify_waiters();
    }

    pub fn status(&self) -> (bool, String) {
        (
            *self.connected.lock().unwrap(),
            self.status.lock().unwrap().clone(),
        )
    }

    pub fn state(&self) -> NetworkState {
        let id = *self.network.lock().unwrap();
        id.and_then(|id| self.engine.state(id)).unwrap_or_default()
    }

    /// Run one gate check and send what it approves. This is the only way a tool
    /// call reaches the network. Returns the channel it went to.
    pub fn send(
        &self,
        check: impl FnOnce(&mut Gate, &NetworkState, Instant) -> Result<Command, String>,
    ) -> Result<String, String> {
        let (connected, status) = self.status();
        let id = self.network.lock().unwrap().filter(|_| connected);
        let Some(id) = id else {
            return Err(format!("not connected: {status}"));
        };
        let state = self.state();
        let cmd = check(&mut self.gate.lock().unwrap(), &state, Instant::now())?;
        let channel = match &cmd {
            Command::Say { target, .. }
            | Command::Reply { target, .. }
            | Command::React { target, .. } => target.clone(),
            _ => return Err("not a chat command".into()),
        };
        if self.engine.send(id, cmd) {
            Ok(channel)
        } else {
            Err("not connected".into())
        }
    }

    pub fn members(&self, channel: Option<&str>) -> Result<(String, Vec<MemberInfo>), String> {
        let state = self.state();
        let channel = self.gate.lock().unwrap().resolve(channel, &state)?;
        if state.channel(&channel).is_none() {
            return Err(format!("not in {channel}: {}", self.status().1));
        }
        let members = state
            .sorted_members(&channel)
            .into_iter()
            .map(|m| MemberInfo {
                nick: crate::gate::clean(&m.nick),
                account: m.account.as_deref().map(crate::gate::clean),
                operator: m.prefixes.contains(['~', '&', '@']),
                away: m.away,
            })
            .collect();
        Ok((channel, members))
    }

    pub async fn stop(&self) {
        let id = *self.network.lock().unwrap();
        if let Some(id) = id
            && self.status().0
        {
            let mut events = self.engine.subscribe();
            self.engine.send(id, Command::Disconnect { reason: None });
            let gone = async {
                while let Ok(e) = events.recv().await {
                    if matches!(
                        e,
                        Event::State {
                            state: ConnState::Disconnected,
                            ..
                        }
                    ) {
                        break;
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(3), gone).await;
        }
    }
}
