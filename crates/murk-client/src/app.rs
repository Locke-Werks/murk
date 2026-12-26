//! Client state and the glue between input, engine events and the log store.

use crate::editor::Editor;
use murk_config::{Config, NoSecrets, Secrets};
mod backlog;
mod catchup;
mod deleting;
mod echo;
mod lifecycle;
mod options;
mod outbox;
mod reading;
use backlog::hides;
pub use backlog::is_wrong_clock;
pub use catchup::{CatchUp, Progress};
pub use lifecycle::Invite;
pub use options::Options;
pub use outbox::{Delivery, Queued};

use murk_core::input::{self, Action, CommandEq};
use murk_core::session::contains_word;
use murk_core::{Command, ConnState, Engine, Event, Line, LineKind, NetworkId, Pacing, Refusal};
use murk_store::{Position, Store};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const SEARCH_LIMIT: u32 = 30;
const TYPING_SEND_INTERVAL: Duration = Duration::from_secs(3);
const TYPING_EXPIRE: Duration = Duration::from_secs(6);

/// Written to the scripts folder on first run. Rename to `.lua` to enable it.
const EXAMPLE_SCRIPT: &str = r#"-- Murk scripts are Lua 5.4. Every *.lua file in this folder loads at startup;
-- run /script reload after editing. Rename this file to example.lua to try it.
--
-- murk.on(event, fn)        events: message, input, join, part, connect, disconnect
-- murk.command(name, fn, help)   adds /name; fn receives the argument string
-- murk.say([target,] text)  murk.me([target,] text)  murk.raw(line)
-- murk.print(text)          shows text locally, sends nothing
-- murk.react(msgid, emoji)  murk.run("/join #x")
-- murk.timer(seconds, fn[, repeat]) returns an id; murk.cancel(id)
--
-- A message hook gets m.network, m.buffer, m.nick, m.text, m.kind, m.own,
-- m.highlight and m.msgid. Return false to hide the line.
-- An input hook gets the text you typed: return new text, or false to cancel.

murk.command("slap", function(who)
  murk.me("slaps " .. who .. " around a bit with a large trout")
end, "/slap <nick>")

murk.command("shrug", function(rest)
  murk.say((rest ~= "" and rest .. " " or "") .. "\u{AF}\\_(\u{30C4})_/\u{AF}")
end, "/shrug [text]")

murk.on("message", function(m)
  if not m.own and m.text:lower():match("^!roll") then
    murk.say(m.nick .. " rolled a " .. math.random(1, 20))
  end
end)
"#;

/// What the log has in place of a message to a service that may hold a password.
pub const NOT_LOGGED: &str = "(not logged, it may hold a password)";

/// A message the user asked to be told about, see `NotifyLevel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub network: NetworkId,
    pub buffer: Option<String>,
    /// "bob" for a private message, "bob in #rust" otherwise.
    pub title: String,
    /// The message without formatting codes.
    pub text: String,
    pub time: SystemTime,
    pub msgid: Option<String>,
    /// It was said while we were away, see `Options::count_missed`.
    pub missed: bool,
}

/// The message a draft answers, with enough of it to show above the draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub msgid: String,
    pub sender: String,
    pub text: String,
}

pub struct Buffer {
    pub network: NetworkId,
    /// Channel or query name; `None` for the network's server buffer.
    pub name: Option<String>,
    pub lines: VecDeque<Line>,
    pub unread: u32,
    /// How many of the unread messages name us or were written to us alone.
    pub mentions: u32,
    pub highlighted: bool,
    /// Rows scrolled up from the bottom. Only the view knows how many rows a line
    /// takes, so it adjusts this itself when lines come or go below, from `place`.
    pub scroll: usize,
    /// What was at the bottom of the view when it was last drawn: the number of the
    /// line (see `serials`), the row within it, and `scroll` at the time.
    pub place: Option<(u64, usize, usize)>,
    /// Store id of the oldest loaded line, for paging further back.
    pub oldest_id: Option<i64>,
    pub history_exhausted: bool,
    pub typing: HashMap<String, Instant>,
    pub joined: bool,
    /// We were in this channel when the connection ended.
    was_joined: bool,
    /// Why the server did not let us in when we last tried.
    pub refusal: Option<Refusal>,
    /// The read marker as the server last had it.
    server_marker: Option<SystemTime>,
    /// `read_marker` is when we came, and nobody has read anything yet.
    marker_guessed: bool,
    /// Reactions by target msgid: emoji and who reacted, in arrival order.
    pub reactions: HashMap<String, Vec<(String, Vec<String>)>>,
    /// Time of the newest line seen before the user last left this buffer.
    pub read_marker: Option<SystemTime>,
    /// Text typed here and not sent. For the active buffer it is in `App::editor`,
    /// unless the frontend uses `set_views` and edits this directly.
    pub draft: String,
    /// The message being answered.
    pub reply: Option<Reply>,
    /// Bumped on every visible change, so views can skip identical redraws.
    pub rev: u64,
    backlog: backlog::Backlog,
}

impl Buffer {
    fn new(network: NetworkId, name: Option<String>) -> Self {
        Buffer {
            network,
            name,
            lines: VecDeque::new(),
            unread: 0,
            mentions: 0,
            highlighted: false,
            scroll: 0,
            place: None,
            oldest_id: None,
            history_exhausted: false,
            typing: HashMap::new(),
            joined: false,
            was_joined: false,
            refusal: None,
            server_marker: None,
            marker_guessed: false,
            reactions: HashMap::new(),
            read_marker: None,
            draft: String::new(),
            reply: None,
            rev: 0,
            backlog: Default::default(),
        }
    }

    /// Toggle-free add: a nick reacting twice with the same emoji counts once.
    pub fn add_reaction(&mut self, msgid: String, emoji: String, nick: String) {
        let list = self.reactions.entry(msgid).or_default();
        match list.iter_mut().find(|(e, _)| *e == emoji) {
            Some((_, nicks)) if nicks.contains(&nick) => return,
            Some((_, nicks)) => nicks.push(nick),
            None => list.push((emoji, vec![nick])),
        }
        self.rev += 1;
    }

    pub fn remove_reaction(&mut self, msgid: &str, emoji: &str, nick: &str) {
        let Some(list) = self.reactions.get_mut(msgid) else {
            return;
        };
        let Some(pos) = list.iter().position(|(e, _)| e == emoji) else {
            return;
        };
        let nicks = &mut list[pos].1;
        let before = nicks.len();
        nicks.retain(|n| !n.eq_ignore_ascii_case(nick));
        if nicks.len() == before {
            return;
        }
        if nicks.is_empty() {
            list.remove(pos);
        }
        self.rev += 1;
    }

    /// Whether `nick` has reacted to `msgid` with `emoji`.
    pub fn has_reaction(&self, msgid: &str, emoji: &str, nick: &str) -> bool {
        self.reactions.get(msgid).is_some_and(|l| {
            l.iter()
                .any(|(e, who)| e == emoji && who.iter().any(|w| w.eq_ignore_ascii_case(nick)))
        })
    }

    /// The line with this msgid, if still loaded.
    pub fn find_msgid(&self, msgid: &str) -> Option<&Line> {
        self.lines
            .iter()
            .rev()
            .find(|l| l.msgid.as_deref() == Some(msgid))
    }

    pub fn is_channel_like(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|n| n.starts_with(['#', '&', '!', '+']))
    }
}

pub struct Network {
    pub name: String,
    pub state: ConnState,
    pub nick: String,
    pub detail: Option<String>,
}

/// How loudly a buffer announces new messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyLevel {
    /// Every message alerts.
    All,
    /// Mentions and private messages alert; everything counts as unread.
    Default,
    /// Only mentions alert or count.
    Mentions,
    /// Nothing alerts or counts.
    None,
}

impl NotifyLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "default" | "normal" => Some(Self::Default),
            "mentions" | "mute" => Some(Self::Mentions),
            "none" | "off" | "silence" => Some(Self::None),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Default => "default",
            Self::Mentions => "mentions",
            Self::None => "none",
        }
    }
}

/// Quote each word so FTS5 treats punctuation as text rather than query syntax.
pub fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// `/update` asks the frontend, which owns the network and the process, to act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRequest {
    Check,
    Install,
}

/// A view that a command opens in front ends that have one for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewRequest {
    /// `/list`, with what was typed after it. Nothing has been asked of the server.
    Channels { network: NetworkId, query: String },
    /// `/search`, in one conversation or in the whole log.
    Search {
        words: String,
        within: Option<(NetworkId, Option<String>)>,
    },
    /// `/dcc list`.
    Transfers,
}

/// What the client needs from the machine it runs on. The frontend decides
/// where passwords and files live.
#[derive(Clone)]
pub struct Host {
    pub secrets: Arc<dyn Secrets>,
    /// Folder of Lua scripts; without one there is no scripting.
    pub scripts: Option<PathBuf>,
    /// Where accepted files are saved; without one they are refused.
    pub downloads: Option<PathBuf>,
}

impl Default for Host {
    fn default() -> Self {
        Host {
            secrets: Arc::new(NoSecrets),
            scripts: None,
            downloads: None,
        }
    }
}

pub struct App {
    pub engine: Engine,
    pub host: Host,
    pub options: Options,
    /// Reconnect timing for networks connected from now on.
    pub pacing: Pacing,
    /// After a reconnect, join every channel that was open, not only those on the
    /// autojoin list. For frontends that are disconnected as a matter of course.
    pub rejoin: bool,
    pub store: Option<Store>,
    pub config: Config,
    pub buffers: Vec<Buffer>,
    pub active: usize,
    pub editor: Editor,
    pub networks: HashMap<NetworkId, Network>,
    pub status: Option<(String, Instant)>,
    pub quit: bool,
    pub bell: bool,
    /// Messages to notify about. The frontend empties this after handling events.
    pub alerts: Vec<Alert>,
    /// Messages waiting for a connection, oldest first.
    pub outbox: Vec<Queued>,
    /// Messages on their way or lately arrived.
    sent: Vec<outbox::Sent>,
    /// Rows of kept messages that the line being added completes.
    settling: Vec<i64>,
    catching: catchup::Catching,
    /// Channels we are invited to. The front end empties this.
    pub invites: Vec<Invite>,
    /// Networks that are not connected because of the server's certificate. To accept
    /// it, set `pin` in the settings and call `apply_network`.
    pub certificates: HashMap<NetworkId, murk_core::CertificateError>,
    /// Why a network that requires its account is not connected, until it is.
    pub sign_in_failed: HashMap<NetworkId, murk_core::SignInFailure>,
    /// Networks of that kind whose next attempt has not been announced.
    retry_untold: HashSet<NetworkId>,
    /// Channels that did not let us in, also those without a conversation here. The
    /// front end empties this.
    pub refused_joins: Vec<(NetworkId, String, Refusal)>,
    next_queued: u64,
    /// A script is running a line as if typed.
    running_script: bool,
    /// Store id of the line being added. A conversation opened meanwhile loads only
    /// what was logged before it, or the line would show twice.
    adding: Option<i64>,
    /// When the last incoming message arrived, for the TUI's activity flash.
    pub flash: Option<Instant>,
    /// The user hid the buffer list by hand.
    pub sidebar_hidden: bool,
    /// The fuzzy buffer switcher, while open.
    pub switcher: Option<crate::switcher::Switcher>,
    /// Conversations on screen; `None` means the active buffer.
    views: Option<Vec<(NetworkId, Option<String>)>>,
    /// The conversation the text in `editor` belongs to.
    editing: Option<(NetworkId, Option<String>)>,
    last_typing_sent: Option<Instant>,
    /// Protocol traffic log, enabled with MURK_RAW_LOG=<path>.
    raw_log: Option<std::fs::File>,
    /// The hidden words that what is loaded was chosen by.
    hidden: Vec<String>,
    more_refusals: Vec<outbox::MoreRefusals>,
    /// Conversations that were told their messages wait for their turn.
    told_waiting: Vec<(NetworkId, String)>,
    /// Whose log was deleted when, also of conversations that are not open. Without a
    /// name it was everything of the network.
    deletions: Vec<(NetworkId, Option<String>, SystemTime)>,
    /// Channels the user asked to join, focused when the join lands.
    pending_focus: Vec<(NetworkId, String)>,
    /// Lua scripts from the config directory's `scripts` folder.
    pub scripts: Option<murk_script::ScriptHost>,
    pub transfers: crate::dcc::Transfers,
    /// Where settings changed from commands (such as /theme) are saved.
    pub config_path: Option<std::path::PathBuf>,
    /// Networks we already explained do not relay reactions.
    told_no_reactions: Vec<NetworkId>,
    /// Channels the user parted, closed when the server confirms.
    closing: Vec<(NetworkId, String)>,
    /// Friends online per network, from MONITOR.
    pub online: HashMap<NetworkId, Vec<String>>,
    /// Set by `/update`; the frontend takes it.
    pub update_request: Option<UpdateRequest>,
    /// A command asked for a view, see `Options::has_views`; the front end takes it.
    pub view_request: Option<ViewRequest>,
}

impl App {
    pub fn new(engine: Engine, store: Option<Store>, config: Config, host: Host) -> Self {
        let mut app = App::bare(engine, store, config);
        app.host = host;
        app.load_scripts();
        app
    }

    /// An App without scripts, passwords or a downloads folder, for tests and
    /// embedders that set `host` themselves.
    pub fn bare(engine: Engine, store: Option<Store>, config: Config) -> Self {
        let hidden = config.ui.hidden_words.clone();
        if let Some(s) = &store {
            let _ = s.hide(&hidden);
        }
        App {
            hidden,
            more_refusals: Vec::new(),
            told_waiting: Vec::new(),
            deletions: Vec::new(),
            host: Host::default(),
            options: Options::default(),
            sent: Vec::new(),
            settling: Vec::new(),
            catching: Default::default(),
            invites: Vec::new(),
            certificates: HashMap::new(),
            sign_in_failed: HashMap::new(),
            retry_untold: HashSet::new(),
            refused_joins: Vec::new(),
            pacing: Pacing::default(),
            rejoin: false,
            scripts: None,
            transfers: Default::default(),
            config_path: None,
            told_no_reactions: Vec::new(),
            closing: Vec::new(),
            online: HashMap::new(),
            update_request: None,
            view_request: None,
            engine,
            store,
            config,
            buffers: Vec::new(),
            active: 0,
            editor: Editor::default(),
            networks: HashMap::new(),
            status: None,
            quit: false,
            bell: false,
            flash: None,
            sidebar_hidden: false,
            switcher: None,
            views: None,
            alerts: Vec::new(),
            outbox: Vec::new(),
            next_queued: 0,
            running_script: false,
            adding: None,
            editing: None,
            last_typing_sent: None,
            pending_focus: Vec::new(),
            raw_log: std::env::var_os("MURK_RAW_LOG").and_then(|p| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .ok()
            }),
        }
    }

    pub fn current(&self) -> Option<&Buffer> {
        self.buffers.get(self.active)
    }

    /// Index of a buffer that exists. Unlike `buffer_index` it creates nothing.
    pub fn find(&self, network: NetworkId, name: Option<&str>) -> Option<usize> {
        let name = name.map(str::to_lowercase);
        self.buffers
            .iter()
            .position(|b| b.network == network && b.name.as_deref().map(str::to_lowercase) == name)
    }

    /// Say which conversations are on screen. New messages there do not count as
    /// unread, and a conversation that leaves the screen keeps its read place.
    /// Frontends that show the active buffer and nothing else never call this;
    /// `None` goes back to that.
    pub fn set_views(&mut self, views: Option<Vec<(NetworkId, Option<String>)>>) {
        let before: Vec<usize> = self.viewed();
        self.views = views;
        let now = self.viewed();
        for i in before {
            if !now.contains(&i) {
                self.mark_place(i);
            }
        }
        for i in now {
            self.buffers[i].seen();
        }
    }

    /// Indexes of the conversations on screen.
    fn viewed(&self) -> Vec<usize> {
        match &self.views {
            None => (self.active < self.buffers.len())
                .then_some(self.active)
                .into_iter()
                .collect(),
            Some(v) => v
                .iter()
                .filter_map(|(net, name)| self.find(*net, name.as_deref()))
                .collect(),
        }
    }

    /// Leave every network and keep the read places, for when the system is about
    /// to stop the process. Await the result, handle the events still queued, and
    /// only then close the store, or their lines are missing from the log.
    pub fn suspend(&mut self) -> impl Future<Output = ()> + Send + use<> {
        self.mark_read();
        if self.views.is_none() {
            self.keep_draft(self.active, self.editor.text());
        }
        self.end_visits();
        self.engine
            .suspend(Some(self.config.identity.quit_message.clone()))
    }

    /// Reconnect what `suspend` took down. Put the store back first. A network that
    /// `refresh` has connected stays up and enters its channels.
    pub fn resume(&mut self) {
        let visited = self.end_visits();
        self.engine.resume();
        for id in visited {
            if self.registered(id) {
                self.settle_in(id);
            }
        }
    }

    /// What follows registration when the connection is to stay.
    fn settle_in(&mut self, network: NetworkId) {
        self.rejoin_channels(network);
        self.flush_outbox(network, None);
        self.watch_friends(network, true, &self.config.ui.friends.clone());
    }

    /// See `Engine::network_changed`.
    pub fn network_changed(&self) {
        self.engine.network_changed();
    }

    /// See `Engine::reconnect_now`.
    pub fn reconnect_now(&self, network: Option<NetworkId>) {
        self.engine.reconnect_now(network);
    }

    pub fn set_status(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
    }

    fn net_name(&self, id: NetworkId) -> String {
        self.networks
            .get(&id)
            .map(|n| n.name.clone())
            .unwrap_or_default()
    }

    /// Start a configured or ad-hoc network and create its server buffer.
    pub fn connect(&mut self, name: &str) -> Result<NetworkId, String> {
        if let Some((&id, _)) = self
            .networks
            .iter()
            .find(|(_, n)| n.name.eq_ignore_ascii_case(name))
        {
            self.engine.send(id, Command::Connect);
            return Ok(id);
        }
        let net = match self.config.network(name) {
            Some(n) => n.clone(),
            None if name.contains('.') => {
                // Ad-hoc "host[:port]"; a leading '+' on the port means TLS, as in other clients.
                let (host, port) = name.rsplit_once(':').unwrap_or((name, "+6697"));
                let tls = port.starts_with('+') || port == "6697";
                murk_config::Network {
                    name: host.to_string(),
                    host: host.to_string(),
                    port: port
                        .trim_start_matches('+')
                        .parse()
                        .map_err(|_| format!("bad port {port}"))?,
                    tls,
                    ..Default::default()
                }
            }
            None => {
                return Err(format!(
                    "No network named {name}; add it to the config or use /connect host:port"
                ));
            }
        };
        let id = self.add_network(&net, true)?;
        let idx = self.buffer_index(id, None);
        self.active = idx;
        self.sync_draft();
        Ok(id)
    }

    /// Say when a network that could not sign in is tried again.
    fn tell_retry(&mut self) {
        let settled: Vec<NetworkId> = self.retry_untold.iter().copied().collect();
        for id in settled {
            let Some(n) = self.networks.get(&id) else {
                continue;
            };
            let name = n.name.clone();
            let refused = matches!(
                self.sign_in_failed.get(&id),
                Some(murk_core::SignInFailure::Refused(_))
            );
            let text = if n.state != ConnState::Disconnected {
                None
            } else if refused {
                Some(format!(
                    "Not trying again by itself. Correct the account in the settings, or use /connect {name} to try now."
                ))
            } else if let Some(d) = self.engine.retry_in(id) {
                let secs = d.as_secs_f64().ceil() as u64;
                Some(format!(
                    "Trying again in {secs} s. /connect {name} tries now."
                ))
            } else {
                // It has not begun to wait, or waits for something else than time.
                continue;
            };
            self.retry_untold.remove(&id);
            if let Some(text) = text {
                self.local_line(id, None, LineKind::Server, &text);
            }
        }
    }

    /// Connect without the account although the settings require it, until the network
    /// is disconnected or connected by hand again. Only for a person who asks for
    /// exactly that, never as a fallback.
    pub fn connect_without_account(&mut self, network: NetworkId) {
        self.engine.send(network, Command::ConnectWithoutAccount);
    }

    /// Take a network out of the configuration, disconnect it, close its buffers
    /// and delete its passwords. The caller saves the configuration. Its log stays.
    /// An error means a password is still in the keyring; the rest is done.
    pub fn remove_network(&mut self, name: &str) -> Result<(), String> {
        let (gone, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.config.networks)
            .into_iter()
            .partition(|n| n.name.eq_ignore_ascii_case(name));
        self.config.networks = left;
        let running: Vec<NetworkId> = self
            .networks
            .iter()
            .filter(|(_, n)| n.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
            .collect();
        for id in running {
            self.drop_network(id, Some(self.config.identity.quit_message.clone()));
        }
        let kept: Vec<&str> = self.config.networks.iter().flat_map(secret_keys).collect();
        let mut result = Ok(());
        for key in gone.iter().flat_map(secret_keys) {
            if !kept.contains(&key)
                && let Err(murk_config::SecretError::Failed(e)) = self.host.secrets.remove(key)
            {
                result = Err(format!(
                    "Could not delete the password {key} from the keyring: {e}"
                ));
            }
        }
        result
    }

    fn drop_network(&mut self, id: NetworkId, reason: Option<String>) {
        self.engine.send(id, Command::Disconnect { reason });
        self.engine.remove_network(id);
        for b in self.buffers.iter().filter(|b| b.network == id) {
            self.keep_open(id, b.name.as_deref(), false);
        }
        self.networks.remove(&id);
        self.online.remove(&id);
        self.sign_in_failed.remove(&id);
        self.retry_untold.remove(&id);
        self.drop_queued_where(|q| q.network == id);
        self.forget_sent(id);
        self.forget_catch_up(id);
        let active = self.current().map(|b| (b.network, b.name.clone()));
        self.buffers.retain(|b| b.network != id);
        self.active = active
            .and_then(|(n, name)| self.find(n, name.as_deref()))
            .unwrap_or(self.active)
            .min(self.buffers.len().saturating_sub(1));
        self.sync_draft();
    }

    /// Index of a buffer, creating it after the network's last buffer if missing.
    pub fn buffer_index(&mut self, network: NetworkId, name: Option<&str>) -> usize {
        if let Some(i) = self.find(network, name) {
            return i;
        }
        let mut buf = Buffer::new(network, name.map(str::to_string));
        self.load_history(&mut buf);
        buf.read_marker = self.store.as_ref().and_then(|s| {
            let name = name.unwrap_or(murk_store::SERVER_BUFFER);
            s.read_marker(&self.net_name(network), name).ok().flatten()
        });
        buf.draft = self.kept_draft(network, name);
        self.keep_open(network, name, true);
        let pos = match name {
            None => {
                // Server buffers go after every existing network's group.
                self.buffers.len()
            }
            Some(_) => self
                .buffers
                .iter()
                .rposition(|b| b.network == network)
                .map(|i| i + 1)
                .unwrap_or(self.buffers.len()),
        };
        self.buffers.insert(pos, buf);
        if pos <= self.active && self.buffers.len() > 1 {
            self.active += 1;
        }
        if self.options.count_missed {
            self.recount(pos);
        }
        pos
    }

    pub fn switch(&mut self, idx: usize) {
        if idx < self.buffers.len() {
            self.mark_read();
            self.active = idx;
            if self.views.is_none() {
                self.buffers[idx].seen();
            }
            self.sync_draft();
        }
    }

    pub fn switch_relative(&mut self, delta: isize) {
        let n = self.buffers.len() as isize;
        if n > 0 {
            self.switch(((self.active as isize + delta).rem_euclid(n)) as usize);
        }
    }

    /// Jump to the next buffer with a highlight, else the next with unread lines.
    pub fn switch_activity(&mut self) {
        let n = self.buffers.len();
        let order = (1..n).map(|k| (self.active + k) % n);
        let target = order
            .clone()
            .find(|&i| self.buffers[i].highlighted)
            .or_else(|| order.clone().find(|&i| self.buffers[i].unread > 0));
        if let Some(i) = target {
            self.switch(i);
        }
    }

    /// Bring the editor in line with the active buffer: put its text away with the
    /// conversation it was typed in, and take out what waits in this one.
    fn sync_draft(&mut self) {
        if self.views.is_some() {
            return;
        }
        let now = self.current().map(|b| (b.network, b.name.clone()));
        if now == self.editing {
            return;
        }
        let Some(before) = std::mem::replace(&mut self.editing, now) else {
            // Typed before there was any conversation: it goes to the first one.
            return;
        };
        let next = match self.buffers.get_mut(self.active) {
            Some(b) => std::mem::take(&mut b.draft),
            None => String::new(),
        };
        let old = self.editor.swap(next);
        if let Some(i) = self.find(before.0, before.1.as_deref()) {
            self.keep_draft(i, &old);
            self.buffers[i].draft = old;
        }
    }

    /// Everything on screen has been read.
    fn mark_read(&mut self) {
        for i in self.viewed() {
            self.mark_place(i);
        }
    }

    pub fn handle_event(&mut self, ev: Event) {
        // What a removed network still had to say would open its buffers again.
        if !self.networks.contains_key(&ev.network()) {
            return;
        }
        match ev {
            Event::State {
                network,
                state,
                detail,
            } => {
                let mut was_up = false;
                if let Some(n) = self.networks.get_mut(&network) {
                    was_up = n.state == ConnState::Connected;
                    n.state = state;
                    n.detail = detail.clone();
                }
                let text = match (state, &detail) {
                    (ConnState::Connecting, _) => "Connecting...".to_string(),
                    (ConnState::Registering, _) => "Connected, registering".to_string(),
                    (ConnState::Connected, _) => "Registered".to_string(),
                    (ConnState::Disconnected, Some(d)) => format!("Disconnected: {d}"),
                    (ConnState::Disconnected, None) => "Disconnected".to_string(),
                };
                if state == ConnState::Disconnected {
                    for b in self.buffers.iter_mut().filter(|b| b.network == network) {
                        b.was_joined |= b.joined;
                        b.joined = false;
                        b.server_marker = None;
                        b.forget_asked();
                    }
                    self.catch_up_stopped(network, was_up);
                    self.unconfirmed(network);
                }
                self.local_line(network, None, LineKind::Server, &text);
                if state == ConnState::Disconnected && was_up {
                    self.joins_cut_off(network);
                }
                let name = self.net_name(network);
                match state {
                    ConnState::Connected => {
                        self.certificates.remove(&network);
                        self.sign_in_failed.remove(&network);
                        if !self.visiting(network) {
                            self.settle_in(network);
                        }
                        self.script_event(network, "connect", &[("network", &name)])
                    }
                    ConnState::Disconnected => {
                        self.online.remove(&network);
                        self.script_event(network, "disconnect", &[("network", &name)])
                    }
                    _ => {}
                }
            }
            Event::OwnNick { network, nick } => {
                if let Some(n) = self.networks.get_mut(&network) {
                    n.nick = nick;
                }
            }
            Event::Joined { network, channel } => {
                let on_server_buffer = self
                    .current()
                    .is_some_and(|b| b.network == network && b.name.is_none());
                let before = self.pending_focus.len();
                self.pending_focus
                    .retain(|(n, c)| !(*n == network && c.eq_ignore_ascii_case(&channel)));
                let requested = self.pending_focus.len() != before;
                let i = self.buffer_index(network, Some(&channel));
                if self.options.count_missed {
                    self.start_reading(i);
                }
                self.catch_up_on(network, &channel);
                self.buffers[i].joined = true;
                self.buffers[i].was_joined = false;
                self.buffers[i].refusal = None;
                self.flush_outbox(network, Some(&channel));
                self.remember_channel(network, &channel, true);
                if requested || on_server_buffer {
                    self.switch(i);
                }
                let name = self.net_name(network);
                self.script_event(
                    network,
                    "join",
                    &[("network", &name), ("channel", &channel)],
                );
            }
            Event::Parted { network, channel } => {
                let i = self.buffer_index(network, Some(&channel));
                self.buffers[i].joined = false;
                self.remember_channel(network, &channel, false);
                let name = self.net_name(network);
                self.script_event(
                    network,
                    "part",
                    &[("network", &name), ("channel", &channel)],
                );
                let key = (network, channel.to_ascii_lowercase());
                if let Some(pos) = self.closing.iter().position(|k| *k == key) {
                    self.closing.remove(pos);
                    self.remove_buffer(i);
                }
            }
            Event::History { network, page } => self.history_page(network, page),
            Event::HistoryFailed {
                network,
                query,
                refusal,
            } => self.history_failed(network, query, refusal),
            Event::ReadMarker {
                network,
                target,
                time,
            } => self.marker_from_server(network, &target, time),
            Event::JoinRefused {
                network,
                channel,
                refusal,
            } => self.join_refused(network, channel, refusal),
            Event::SendRefused {
                network,
                target,
                label,
                refusal,
            } => self.send_refused(network, &target, label.as_deref(), refusal),
            Event::Written { network, id, lines } => self.written(network, id, lines),
            Event::Unwritten {
                network,
                id,
                started,
                torn,
                rest,
            } => self.unwritten(network, id, started, torn, rest),
            Event::Delivered {
                network,
                label,
                msgid,
            } => self.delivered(network, &label, msgid),
            Event::Invited {
                network,
                channel,
                by,
                nick,
            } => {
                let me = self.networks.get(&network).map(|n| n.nick.as_str());
                if me.is_some_and(|m| m.eq_ignore_ascii_case(&nick)) && !self.ignored(&by, None) {
                    let invite = Invite {
                        network,
                        channel,
                        by,
                        time: SystemTime::now(),
                    };
                    lifecycle::keep(&mut self.invites, invite);
                }
            }
            Event::SignInFailed { network, cause } => {
                self.sign_in_failed.insert(network, cause);
                self.retry_untold.insert(network);
            }
            Event::Certificate { network, problem } => {
                self.certificates.insert(network, problem);
            }
            Event::Typing {
                network,
                buffer,
                nick,
                active,
            } => {
                // Servers echo our own typing notices back; we know when we are typing.
                if self
                    .networks
                    .get(&network)
                    .is_some_and(|n| n.nick.eq_ignore_ascii_case(&nick))
                {
                    return;
                }
                let i = self.buffer_index(network, Some(&buffer));
                if active {
                    self.buffers[i].typing.insert(nick, Instant::now());
                } else {
                    self.buffers[i].typing.remove(&nick);
                }
            }
            Event::Line(line) => {
                self.settling = self.echoed(&line);
                self.add_line(line);
                // Left over when the line does not go into the log.
                let rows = std::mem::take(&mut self.settling);
                self.remove_rows(rows);
            }
            Event::Raw {
                network,
                msg,
                outgoing,
            } => {
                if let Some(f) = &mut self.raw_log {
                    use std::io::Write;
                    let dir = if outgoing { ">>" } else { "<<" };
                    let _ = writeln!(f, "{network} {dir} {}", msg.to_wire());
                }
                // The end of the message of the day, or its absence. Only by then has
                // the server said what it can do.
                if !outgoing && matches!(msg.command.as_str(), "376" | "422") {
                    self.catch_up_ready(network);
                }
            }
            Event::React {
                network,
                buffer,
                msgid,
                nick,
                emoji,
                remove,
            } => {
                if let Some(store) = &self.store {
                    let net = self.net_name(network);
                    let _ = if remove {
                        store.remove_reaction(&net, &buffer, &msgid, &nick, &emoji)
                    } else {
                        store.add_reaction(&net, &buffer, &msgid, &nick, &emoji)
                    };
                }
                let i = self.buffer_index(network, Some(&buffer));
                if remove {
                    self.buffers[i].remove_reaction(&msgid, &emoji, &nick);
                } else {
                    self.buffers[i].add_reaction(msgid, emoji, nick);
                }
            }
            Event::DccOffer {
                network,
                from,
                from_host,
                offer,
            } => {
                if self.ignored(&from, from_host.as_deref()) {
                    return;
                }
                let size = offer.size.map(crate::dcc::human_size);
                match self.transfers.offered(network, &from, offer) {
                    Ok(id) => {
                        let t = self.transfers.list.iter().find(|t| t.id == id).unwrap();
                        let text = format!(
                            "{from} offers {} ({}). /dcc get {id} to download, /dcc decline {id} to refuse.",
                            t.filename,
                            size.unwrap_or_else(|| "size unknown".into())
                        );
                        let i = self.buffer_index(network, Some(&from));
                        self.local_line(network, Some(from), LineKind::Server, &text);
                        if !self.viewed().contains(&i) {
                            self.buffers[i].highlighted = true;
                            self.buffers[i].unread += 1;
                        }
                        self.bell = true;
                    }
                    Err(e) => self.local_line(network, Some(from), LineKind::Server, &e),
                }
            }
            Event::DccControl {
                network,
                from,
                control,
            } => {
                if let Some(text) = self
                    .transfers
                    .control(network, &from, control, &self.engine)
                {
                    self.local_line(network, Some(from), LineKind::Server, &text);
                }
            }
            Event::Presence {
                network,
                nicks,
                online,
            } => {
                let list = self.online.entry(network).or_default();
                for n in &nicks {
                    list.retain(|x| !x.eq_ignore_ascii_case(n));
                    if online {
                        list.push(n.clone());
                    }
                }
                list.sort_by_key(|n| n.to_lowercase());
                let net = self.net_name(network);
                let verb = if online { "is online" } else { "went offline" };
                for n in nicks {
                    let text = format!("{n} {verb} on {net}");
                    self.local_line(network, None, LineKind::Server, &text);
                    if online {
                        self.set_status(text);
                    }
                }
            }
            // Asked for by the front end's own list, which gets the event as well.
            Event::ChannelList { .. } if self.options.has_views => {}
            Event::ChannelList { network, channels } => {
                // The desktop client has a browser; here the busiest matches are listed.
                let total = channels.len();
                let lines: Vec<String> = channels
                    .iter()
                    .take(40)
                    .map(|c| {
                        format!(
                            "{:>6}  {}  {}",
                            c.users,
                            c.name,
                            murk_proto::format::strip(&c.topic)
                        )
                    })
                    .collect();
                for l in lines {
                    self.local_line(network, None, LineKind::Server, &l);
                }
                let more = total.saturating_sub(40);
                if more > 0 {
                    self.local_line(
                        network,
                        None,
                        LineKind::Server,
                        &format!("...and {more} more. Narrow it with /list *word*"),
                    );
                }
            }
            // WHOIS already shows as server text; frontends with profile cards use the event.
            Event::Topic { .. } | Event::Members { .. } | Event::Whois { .. } => {}
        }
    }

    /// The engine only knows the channels that were on the list when the network
    /// was added; these are the ones opened since.
    fn rejoin_channels(&mut self, network: NetworkId) {
        if !self.rejoin {
            return;
        }
        for b in &self.buffers {
            if let Some(channel) = &b.name
                && b.network == network
                && b.was_joined
            {
                let join = Command::Join {
                    channel: channel.clone(),
                    key: None,
                };
                self.engine.send(network, join);
            }
        }
    }

    fn ignored(&self, nick: &str, host: Option<&str>) -> bool {
        let sender = format!("{nick}!{}", host.unwrap_or_default());
        self.config.ignore.iter().any(|m| mask_matches(m, &sender))
    }

    /// Only for lines that are shown: not from ignored people, not hidden by a
    /// script, and with highlight words already applied.
    fn alert_for(&mut self, l: &Line, missed: bool) {
        if l.own || !l.is_chat() {
            return;
        }
        let sender = l.sender.clone().unwrap_or_default();
        let query = l.buffer.as_deref().is_some_and(|b| {
            !b.starts_with(['#', '&', '!', '+']) && sender.eq_ignore_ascii_case(b)
        });
        let idx = self.buffer_index(l.network, l.buffer.as_deref());
        if self.should_alert(idx, l.highlight, query) {
            self.alerts.push(Alert {
                network: l.network,
                buffer: l.buffer.clone(),
                title: match &l.buffer {
                    Some(b) if !query => format!("{sender} in {b}"),
                    _ => sender,
                },
                text: murk_proto::format::strip(&l.text),
                time: l.time,
                msgid: l.msgid.clone(),
                missed,
            });
        }
    }

    /// Whether this was said to a service and may hold a password. Also when it was not
    /// typed here: the server repeats it, and replays it later.
    fn holds_password(&self, line: &Line) -> bool {
        let Some(target) = line.buffer.as_deref().filter(|_| line.is_chat()) else {
            return false;
        };
        let from_service = line.sender.as_deref().is_some_and(|s| {
            let name = target.split('@').next().unwrap_or(target);
            s.eq_ignore_ascii_case(name)
        });
        !from_service && self.is_private(line.network, target, &line.text)
    }

    fn add_line(&mut self, mut line: Line) {
        self.apply_hidden_words();
        let net = self.net_name(line.network);
        if let Some(sender) = &line.sender
            && self.ignored(sender, line.sender_host.as_deref())
        {
            return;
        }
        // Highlight words count like the nick, and are logged as highlights for the mentions view.
        if !line.highlight
            && !line.own
            && matches!(
                line.kind,
                LineKind::Privmsg | LineKind::Notice | LineKind::Action
            )
        {
            let lower = murk_proto::format::strip(&line.text).to_lowercase();
            line.highlight = self
                .config
                .ui
                .highlights
                .iter()
                .any(|w| !w.is_empty() && contains_word(&lower, &w.to_lowercase()));
        }
        let secret = self.holds_password(&line);
        let masked = secret.then(|| Line {
            text: NOT_LOGGED.to_string(),
            ..line.clone()
        });
        // From an answer that was on its way when the conversation was deleted.
        if line.history && self.was_deleted(&line) {
            return;
        }
        let to_log = masked.as_ref().unwrap_or(&line);
        // Already logged means a replay of something we have seen.
        let done = match &self.store {
            // If this fails, the message stays kept.
            Some(_) => std::mem::take(&mut self.settling),
            None => Vec::new(),
        };
        let store = self.store.as_ref();
        self.adding = match store.map(|s| s.insert_sent(&net, to_log, &done)) {
            Some(Ok(None)) => return,
            Some(Ok(id)) => id,
            _ => {
                let shown = self
                    .find(line.network, line.buffer.as_deref())
                    .is_some_and(|i| self.buffers[i].shows(&line));
                if line.history && shown {
                    return;
                }
                None
            }
        };
        if hides(&self.hidden, &line) {
            self.adding = None;
            return;
        }
        let logged = self.adding.map(|id| Position::new(line.time, id));
        // Script hooks see live chat only: replayed history must not wake up bots.
        if !line.history
            && self.scripts.is_some()
            && matches!(
                line.kind,
                LineKind::Privmsg | LineKind::Notice | LineKind::Action
            )
        {
            let ctx = murk_script::Ctx {
                network: line.network,
                buffer: line.buffer.clone(),
            };
            let m = murk_script::Message {
                network: net.clone(),
                buffer: line.buffer.clone().unwrap_or_default(),
                nick: line.sender.clone().unwrap_or_default(),
                text: line.text.clone(),
                kind: match line.kind {
                    LineKind::Notice => "notice",
                    LineKind::Action => "action",
                    _ => "msg",
                },
                own: line.own,
                highlight: line.highlight,
                msgid: line.msgid.clone(),
            };
            let keep = match self.scripts.as_ref().map(|s| s.on_message(&ctx, &m)) {
                Some(Ok(k)) => k,
                Some(Err(e)) => {
                    self.set_status(format!("Script error in message hook: {e}"));
                    true
                }
                None => true,
            };
            self.run_script_actions();
            if !keep {
                self.adding = None;
                return;
            }
        }
        if line.history {
            let known = self.find(line.network, line.buffer.as_deref());
            let idx = self.buffer_index(line.network, line.buffer.as_deref());
            self.adding = None;
            // Missed, and new to the log: for whoever wants to hear of it.
            let missed = self.options.count_missed
                && !line.own
                && !secret
                && line.is_chat()
                && !is_wrong_clock(line.time)
                && self.buffers[idx].read_marker.is_none_or(|t| line.time > t);
            if missed {
                self.alert_for(&line, true);
                // A conversation opened just now has counted it already.
                if known.is_some() {
                    self.count_line(idx, line.highlight);
                }
            }
            // Not news: it goes where it was said, and nothing announces it.
            self.buffers[idx].insert(line, logged);
            if self.options.catch_up.is_some() {
                self.buffers[idx].trim(self.options.line_cap);
            }
            return;
        }
        // Before the alert, which opens the conversation.
        let known = self.find(line.network, line.buffer.as_deref()).is_some();
        self.alert_for(&line, false);
        let idx = self.buffer_index(line.network, line.buffer.as_deref());
        self.adding = None;
        let on_screen = self.viewed().contains(&idx);
        let counts = matches!(
            line.kind,
            LineKind::Privmsg | LineKind::Notice | LineKind::Action
        ) && !line.own;
        if let Some(s) = &line.sender {
            self.buffers[idx].typing.remove(s);
        }
        if counts && !self.is_quiet(idx, line.highlight) {
            self.flash = Some(Instant::now());
            // A conversation opened by this very line has counted it already.
            if !on_screen && self.options.count_missed && !known {
                self.bell |= self.buffers[idx].highlighted;
            } else if !on_screen && self.count_line(idx, line.highlight) {
                self.bell = true;
            }
        }
        let buf = &mut self.buffers[idx];
        buf.push(line, logged);
        buf.trim(self.options.line_cap);
    }

    /// Muted buffers stay quiet unless someone addresses us directly; silenced ones always do.
    fn is_quiet(&self, idx: usize, highlight: bool) -> bool {
        match self.notify_level(idx) {
            NotifyLevel::None => true,
            NotifyLevel::Mentions => !highlight,
            _ => false,
        }
    }

    /// Count an unread message. Returns whether it deserves attention.
    fn count_line(&mut self, idx: usize, highlight: bool) -> bool {
        if self.is_quiet(idx, highlight) || self.viewed().contains(&idx) {
            return false;
        }
        let all = self.notify_level(idx) == NotifyLevel::All;
        let b = &mut self.buffers[idx];
        let for_us = highlight || b.name.is_some() && !b.is_channel_like();
        b.unread += 1;
        b.mentions += for_us as u32;
        b.highlighted |= for_us || all;
        for_us || all
    }

    fn local_line(
        &mut self,
        network: NetworkId,
        buffer: Option<String>,
        kind: LineKind,
        text: &str,
    ) {
        let idx = self.buffer_index(network, buffer.as_deref());
        let note = Line {
            network,
            buffer,
            kind,
            sender: None,
            sender_host: None,
            text: text.to_string(),
            time: SystemTime::now(),
            msgid: None,
            own: false,
            highlight: false,
            history: false,
            reply_to: None,
        };
        self.buffers[idx].push(note, None);
    }

    fn info(&mut self, text: &str) {
        if let Some(b) = self.current() {
            let (net, name) = (b.network, b.name.clone());
            self.local_line(net, name, LineKind::Server, text);
        } else {
            self.set_status(text);
        }
    }

    /// (Re)load every script. Failures are reported in the active buffer.
    pub fn load_scripts(&mut self) {
        let Some(dir) = self.host.scripts.clone() else {
            return;
        };
        if !dir.exists() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("example.lua.txt"), EXAMPLE_SCRIPT);
        }
        let mut host = match murk_script::ScriptHost::new() {
            Ok(h) => h,
            Err(e) => {
                self.set_status(format!("Scripting unavailable: {e}"));
                return;
            }
        };
        let errors = host.load_dir(&dir);
        self.scripts = Some(host);
        for e in errors {
            self.info(&format!("Script failed to load: {e}"));
        }
    }

    fn script_ctx(&self) -> murk_script::Ctx {
        match self.current() {
            Some(b) => murk_script::Ctx {
                network: b.network,
                buffer: b.name.clone(),
            },
            None => murk_script::Ctx::default(),
        }
    }

    /// Start or stop watching nicks with MONITOR, where the server supports it.
    fn watch_friends(&self, network: NetworkId, add: bool, nicks: &[String]) {
        if nicks.is_empty() {
            return;
        }
        let supported = self
            .engine
            .with_state(network, |s| s.isupport.get("MONITOR").is_some())
            .unwrap_or(false);
        if !supported {
            return;
        }
        // Keep lines well under the 512-byte limit.
        for chunk in nicks.chunks(20) {
            let sign = if add { '+' } else { '-' };
            self.engine.send(
                network,
                Command::Raw(format!("MONITOR {sign} {}", chunk.join(","))),
            );
        }
    }

    /// Friends and where they are online, sorted with online friends first.
    pub fn friends(&self) -> Vec<(String, Vec<String>)> {
        let mut v: Vec<(String, Vec<String>)> = self
            .config
            .ui
            .friends
            .iter()
            .map(|f| {
                let nets = self
                    .online
                    .iter()
                    .filter(|(_, list)| list.iter().any(|n| n.eq_ignore_ascii_case(f)))
                    .map(|(id, _)| self.net_name(*id))
                    .collect();
                (f.clone(), nets)
            })
            .collect();
        v.sort_by(|a, b| {
            b.1.is_empty()
                .cmp(&a.1.is_empty())
                .reverse()
                .then(a.0.cmp(&b.0))
        });
        v
    }

    /// Keep a network's autojoin list in step with the channels actually open,
    /// so the next launch rejoins them. Ad-hoc networks not in the config are
    /// left alone.
    fn remember_channel(&mut self, network: NetworkId, channel: &str, open: bool) {
        let name = self.net_name(network);
        let Some(net) = self
            .config
            .networks
            .iter_mut()
            .find(|n| n.name.eq_ignore_ascii_case(&name))
        else {
            return;
        };
        let had = net.autojoin.iter().any(|c| c.eq_ignore_ascii_case(channel));
        if open == had {
            return;
        }
        if open {
            net.autojoin.push(channel.to_string());
        } else {
            net.autojoin.retain(|c| !c.eq_ignore_ascii_case(channel));
        }
        if let Some(p) = &self.config_path {
            let _ = self.config.save(p);
        }
    }

    /// Add or remove a friend everywhere, and save.
    pub fn set_friend(&mut self, nick: &str, friend: bool) {
        let nick = nick.trim().to_string();
        if nick.is_empty() {
            return;
        }
        self.config
            .ui
            .friends
            .retain(|f| !f.eq_ignore_ascii_case(&nick));
        if friend {
            self.config.ui.friends.push(nick.clone());
        }
        if let Some(p) = &self.config_path {
            let _ = self.config.save(p);
        }
        let connected: Vec<NetworkId> = self
            .networks
            .iter()
            .filter(|(_, n)| n.state == ConnState::Connected)
            .map(|(id, _)| *id)
            .collect();
        for net in connected {
            self.watch_friends(net, friend, std::slice::from_ref(&nick));
            if !friend && let Some(list) = self.online.get_mut(&net) {
                list.retain(|n| !n.eq_ignore_ascii_case(&nick));
            }
        }
    }

    fn notify_command(&mut self, args: &str) {
        let idx = self.active;
        if args.is_empty() {
            let level = self.notify_level(idx).name();
            self.info(&format!(
                "Notifications here: {level}. /notify all|default|mentions|none"
            ));
            return;
        }
        let Some(level) = NotifyLevel::parse(args) else {
            self.info("Usage: /notify all|default|mentions|none");
            return;
        };
        self.set_notify_level(idx, level);
        if let Some(p) = &self.config_path
            && let Err(e) = self.config.save(p)
        {
            self.set_status(format!("Could not save settings: {e}"));
        }
        self.info(&format!("Notifications here: {}", level.name()));
    }

    fn view_for(&self, cmd: &str, args: &str) -> Option<ViewRequest> {
        let here = self.current().map(|b| (b.network, b.name.clone()));
        match cmd {
            "list" => Some(ViewRequest::Channels {
                network: here?.0,
                query: args.to_string(),
            }),
            "search" | "grep" => {
                let only_here = args == "-here" || args.starts_with("-here ");
                let words = if only_here { &args[5..] } else { args };
                Some(ViewRequest::Search {
                    words: words.trim().to_string(),
                    within: here.filter(|_| only_here),
                })
            }
            "dcc" if matches!(args, "" | "list") => Some(ViewRequest::Transfers),
            _ => None,
        }
    }

    /// Prints log hits into the current buffer; `-here` limits the search to it.
    fn search_command(&mut self, args: &str) {
        let (here, words) = match args.split_once(char::is_whitespace) {
            Some(("-here", rest)) => (true, rest.trim()),
            _ if args == "-here" => (true, ""),
            _ => (false, args),
        };
        if words.is_empty() {
            self.info("Usage: /search [-here] <words>");
            return;
        }
        let scope = if here {
            self.current()
                .and_then(|b| b.name.clone().map(|n| (self.net_name(b.network), n)))
        } else {
            None
        };
        let hits = match &self.store {
            Some(store) => store.search(
                &fts_query(words),
                scope.as_ref().map(|s| s.0.as_str()),
                scope.as_ref().map(|s| s.1.as_str()),
                SEARCH_LIMIT,
            ),
            None => {
                self.info("Search needs the message log, which is not open.");
                return;
            }
        };
        let hits = match hits {
            Ok(h) => h,
            Err(e) => {
                self.info(&format!("Search failed: {e}"));
                return;
            }
        };
        self.info(&format!("{} result(s) for \"{words}\"", hits.len()));
        // Oldest first so the newest hit lands next to the prompt.
        for h in hits.iter().rev() {
            let who = h.sender.as_deref().unwrap_or("*");
            let line = format!(
                "  {} {}/{} <{who}> {}",
                ago(h.time),
                h.network,
                h.buffer,
                murk_proto::format::strip(&h.text)
            );
            self.info(&line);
        }
    }

    fn friend_command(&mut self, args: &str) {
        let mut it = args.split_whitespace();
        match (it.next(), it.next()) {
            (Some("add"), Some(n)) => {
                self.set_friend(n, true);
                self.info(&format!(
                    "{n} is now a friend. You will see when they come online."
                ));
            }
            (Some("remove") | Some("del"), Some(n)) => {
                self.set_friend(n, false);
                self.info(&format!("{n} removed from friends"));
            }
            _ => {
                let lines: Vec<String> = self
                    .friends()
                    .into_iter()
                    .map(|(n, nets)| {
                        if nets.is_empty() {
                            format!("  {n}: offline")
                        } else {
                            format!("  {n}: online on {}", nets.join(", "))
                        }
                    })
                    .collect();
                if lines.is_empty() {
                    self.info("No friends yet. /friend add <nick> watches someone.");
                }
                for l in lines {
                    self.info(&l);
                }
            }
        }
    }

    /// Accept a DCC offer (the newest pending one when `id` is None).
    pub fn dcc_accept(&mut self, id: Option<u32>) {
        let id = id.or_else(|| {
            self.transfers
                .list
                .iter()
                .rev()
                .find(|t| t.state == crate::dcc::State::Offered)
                .map(|t| t.id)
        });
        let Some(id) = id else {
            return self.info("No pending DCC offers");
        };
        let Some(dir) = self.host.downloads.clone() else {
            return self.info("There is no downloads folder to save to");
        };
        match self.transfers.accept(id, &dir, &self.engine) {
            Ok(p) => self.info(&format!("Downloading to {}", p.display())),
            Err(e) => self.info(&e),
        }
    }

    pub fn dcc_decline(&mut self, id: u32) {
        if !self.transfers.decline(id) {
            self.info("No such pending offer");
        }
    }

    /// Offer a file to a nick on the active buffer's network.
    pub fn dcc_send(&mut self, nick: &str, path: &str) {
        let Some(net) = self.current().map(|b| b.network) else {
            return self.info("Not connected");
        };
        let path = std::path::PathBuf::from(path.trim().trim_matches('"'));
        match self.dcc_send_on(net, nick, path) {
            Ok(_) if self.transfers.passive => self.info(&format!(
                "Offered to {nick}. This machine connects to theirs once they accept."
            )),
            Ok(_) => self.info(&format!(
                "Offered to {nick}. They need to reach this machine directly: on the same network, or with a forwarded port."
            )),
            Err(e) => self.info(&e),
        }
    }

    /// Offer a file to somebody on any network, and return the transfer's id. With
    /// `Transfers::passive` they listen and we connect.
    pub fn dcc_send_on(
        &mut self,
        network: NetworkId,
        nick: &str,
        path: PathBuf,
    ) -> Result<u32, String> {
        if !self.registered(network) {
            return Err("Not connected".into());
        }
        self.transfers.send(network, nick, path, &self.engine)
    }

    fn dcc_command(&mut self, args: &str) {
        let mut it = args.split_whitespace();
        match it.next().unwrap_or("list") {
            "get" | "accept" => self.dcc_accept(it.next().and_then(|s| s.parse().ok())),
            "decline" | "reject" => match it.next().and_then(|s| s.parse().ok()) {
                Some(id) => self.dcc_decline(id),
                None => self.info("Usage: /dcc decline <id>"),
            },
            "send" => {
                let nick = it.next().unwrap_or("").to_string();
                let path = args.splitn(3, ' ').nth(2).unwrap_or("").to_string();
                if nick.is_empty() || path.is_empty() {
                    return self.info("Usage: /dcc send <nick> <path>");
                }
                self.dcc_send(&nick, &path);
            }
            "list" => {
                if self.transfers.list.is_empty() {
                    return self.info("No DCC transfers. /dcc send <nick> <path> offers a file.");
                }
                let lines: Vec<String> = self
                    .transfers
                    .list
                    .iter()
                    .map(|t| {
                        let dir = if t.outgoing { "to" } else { "from" };
                        let size = t
                            .size
                            .map(crate::dcc::human_size)
                            .unwrap_or_else(|| "?".into());
                        let state = match &t.state {
                            crate::dcc::State::Offered => "offered: /dcc get to accept".to_string(),
                            crate::dcc::State::Waiting => "waiting for them to connect".into(),
                            crate::dcc::State::Active => format!(
                                "{} of {size}, {}/s",
                                crate::dcc::human_size(t.done),
                                crate::dcc::human_size(t.rate as u64)
                            ),
                            crate::dcc::State::Done => "done".into(),
                            crate::dcc::State::Failed(e) => format!("failed: {e}"),
                            crate::dcc::State::Declined => "declined".into(),
                        };
                        format!(
                            "  #{} {} {dir} {} ({size}): {state}",
                            t.id, t.filename, t.peer
                        )
                    })
                    .collect();
                for l in lines {
                    self.info(&l);
                }
            }
            other => self.info(&format!(
                "Unknown /dcc action '{other}': use list, get, decline or send"
            )),
        }
    }

    fn script_command(&mut self, args: &str) {
        let Some(dir) = self.host.scripts.clone() else {
            return self.info("Scripting is not available here");
        };
        match args {
            "reload" => {
                self.load_scripts();
                let n = self.scripts.as_ref().map_or(0, |s| s.loaded().len());
                self.info(&format!("Reloaded {n} script(s) from {}", dir.display()));
            }
            "" | "list" => {
                let (loaded, cmds) = match &self.scripts {
                    Some(s) => (s.loaded().join(", "), s.commands()),
                    None => (String::new(), vec![]),
                };
                self.info(&format!(
                    "Scripts in {}: {}",
                    dir.display(),
                    if loaded.is_empty() { "none" } else { &loaded }
                ));
                for (_, help) in cmds {
                    self.info(&format!("  {help}"));
                }
                self.info("/script reload picks up changes. See example.lua.txt in that folder.");
            }
            other => self.info(&format!(
                "Unknown /script action '{other}': use list or reload"
            )),
        }
    }

    /// Carry out what scripts asked for. Runs a few rounds so scripts reacting to
    /// their own output settle, without letting a loop run away.
    fn run_script_actions(&mut self) {
        for _ in 0..4 {
            let Some(actions) = self.scripts.as_ref().map(|s| s.take_actions()) else {
                return;
            };
            if actions.is_empty() {
                return;
            }
            for (ctx, a) in actions {
                let net = ctx.network;
                use murk_script::Action as A;
                match a {
                    A::Say { target, text } => {
                        self.engine.send(
                            net,
                            Command::Say {
                                target,
                                text,
                                action: false,
                            },
                        );
                    }
                    A::Action { target, text } => {
                        self.engine.send(
                            net,
                            Command::Say {
                                target,
                                text,
                                action: true,
                            },
                        );
                    }
                    A::Raw(line) => {
                        self.engine.send(net, Command::Raw(line));
                    }
                    A::Print(text) => {
                        if self.networks.contains_key(&net) {
                            self.local_line(net, ctx.buffer, LineKind::Server, &text);
                        } else {
                            self.info(&text);
                        }
                    }
                    A::React { msgid, emoji } => {
                        if let Some(target) = ctx.buffer {
                            self.engine.send(
                                net,
                                Command::React {
                                    target,
                                    msgid,
                                    emoji,
                                    remove: false,
                                },
                            );
                        }
                    }
                    A::Run(line) => {
                        let outer = std::mem::replace(&mut self.running_script, true);
                        self.run_line(&line);
                        self.running_script = outer;
                    }
                }
            }
        }
    }

    fn script_event(&mut self, network: NetworkId, event: &str, fields: &[(&str, &str)]) {
        let ctx = murk_script::Ctx {
            network,
            buffer: fields
                .iter()
                .find(|(k, _)| *k == "channel")
                .map(|(_, v)| v.to_string()),
        };
        if let Some(s) = &self.scripts
            && let Err(e) = s.on_event(&ctx, event, fields)
        {
            self.info(&format!("Script error in {event} hook: {e}"));
        }
        self.run_script_actions();
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.apply_hidden_words();
        self.expire_queued();
        self.show_waiting();
        self.settle_arrived();
        self.tell_retry();
        self.catch_up_tick();
        for (_, msg) in self.transfers.poll() {
            self.info(&msg);
        }
        if let Some(s) = &self.scripts {
            for e in s.tick(now) {
                self.set_status(format!("Script timer failed: {e}"));
            }
            self.run_script_actions();
            self.sync_draft();
        }
        for b in &mut self.buffers {
            b.typing
                .retain(|_, t| now.duration_since(*t) < TYPING_EXPIRE);
        }
        if self
            .status
            .as_ref()
            .is_some_and(|(_, t)| now.duration_since(*t) > Duration::from_secs(5))
        {
            self.status = None;
        }
    }

    /// Called after each edit, to send throttled typing notifications.
    pub fn typing_changed(&mut self) {
        let text = self.editor.text().to_string();
        self.typing_in(self.active, &text);
    }

    /// The same for the text being written in buffer `idx`.
    pub fn typing_in(&mut self, idx: usize, text: &str) {
        let Some(b) = self.buffers.get(idx) else {
            return;
        };
        let Some(target) = b.name.clone() else { return };
        let net = b.network;
        if self.config.ui.hide_typing || text.is_empty() || text.starts_with('/') {
            return;
        }
        if self
            .last_typing_sent
            .is_some_and(|t| t.elapsed() < TYPING_SEND_INTERVAL)
        {
            return;
        }
        self.last_typing_sent = Some(Instant::now());
        self.engine.send(
            net,
            Command::Typing {
                target,
                active: true,
            },
        );
    }

    /// Key used for per-buffer settings such as muting: "Network/#chan" or "Network".
    pub fn buffer_key(&self, idx: usize) -> String {
        let Some(b) = self.buffers.get(idx) else {
            return String::new();
        };
        let net = self.net_name(b.network);
        match &b.name {
            Some(n) => format!("{net}/{}", n.to_lowercase()),
            None => net,
        }
    }

    /// True for buffers that only alert on mentions, or not at all.
    pub fn is_muted(&self, idx: usize) -> bool {
        matches!(
            self.notify_level(idx),
            NotifyLevel::Mentions | NotifyLevel::None
        )
    }

    pub fn notify_level(&self, idx: usize) -> NotifyLevel {
        let key = self.buffer_key(idx);
        let has = |list: &[String]| list.iter().any(|m| m.eq_ignore_ascii_case(&key));
        let ui = &self.config.ui;
        // Most restrictive wins if a hand-edited config lists a buffer twice.
        if has(&ui.silenced) {
            NotifyLevel::None
        } else if has(&ui.muted) {
            NotifyLevel::Mentions
        } else if has(&ui.notify_all) {
            NotifyLevel::All
        } else {
            NotifyLevel::Default
        }
    }

    /// The caller saves the config.
    pub fn set_notify_level(&mut self, idx: usize, level: NotifyLevel) {
        let key = self.buffer_key(idx);
        let ui = &mut self.config.ui;
        for list in [&mut ui.muted, &mut ui.notify_all, &mut ui.silenced] {
            list.retain(|m| !m.eq_ignore_ascii_case(&key));
        }
        match level {
            NotifyLevel::Default => return,
            NotifyLevel::All => ui.notify_all.push(key),
            NotifyLevel::Mentions => ui.muted.push(key),
            NotifyLevel::None => ui.silenced.push(key),
        }
        if self.is_muted(idx)
            && let Some(b) = self.buffers.get_mut(idx)
        {
            b.seen();
        }
    }

    /// Mute or unmute a buffer. The caller saves the config.
    pub fn set_muted(&mut self, idx: usize, muted: bool) {
        let level = if muted {
            NotifyLevel::Mentions
        } else {
            NotifyLevel::Default
        };
        self.set_notify_level(idx, level);
    }

    /// Whether a line in this buffer should raise a desktop alert.
    pub fn should_alert(&self, idx: usize, highlight: bool, query: bool) -> bool {
        match self.notify_level(idx) {
            NotifyLevel::None => false,
            NotifyLevel::Mentions => highlight,
            NotifyLevel::Default => highlight || query,
            NotifyLevel::All => true,
        }
    }

    pub fn mark_read_at(&mut self, idx: usize) {
        if let Some(b) = self.buffers.get_mut(idx) {
            b.seen();
        }
        self.mark_place(idx);
    }

    /// Switch to a buffer named the way the store names it. False if the network is not running.
    pub fn open_stored(&mut self, network: &str, buffer: &str) -> bool {
        let Some(net) = self
            .networks
            .iter()
            .find(|(_, n)| n.name.eq_ignore_ascii_case(network))
            .map(|(id, _)| *id)
        else {
            return false;
        };
        let name = (buffer != murk_store::SERVER_BUFFER).then_some(buffer);
        let i = self.buffer_index(net, name);
        self.switch(i);
        true
    }

    /// Whether the network relays a client-only tag to other users.
    fn relays_tag(&self, net: NetworkId, tag: &str) -> bool {
        self.engine
            .with_state(net, |s| {
                s.has_cap("message-tags") && s.isupport.client_tag_allowed(tag)
            })
            .unwrap_or(false)
    }

    /// React to a message in the active buffer, or take back our own reaction.
    pub fn react(&mut self, msgid: &str, emoji: &str) {
        self.react_in(self.active, msgid, emoji);
    }

    pub fn react_in(&mut self, idx: usize, msgid: &str, emoji: &str) {
        let Some(b) = self.buffers.get(idx) else {
            return;
        };
        let Some(target) = b.name.clone() else { return };
        let net = b.network;
        let me = self
            .networks
            .get(&net)
            .map(|n| n.nick.clone())
            .unwrap_or_default();
        let remove = b.has_reaction(msgid, emoji, &me);
        if !self.relays_tag(net, "draft/react") && !self.told_no_reactions.contains(&net) {
            self.told_no_reactions.push(net);
            let text = format!(
                "{} does not pass reactions between people, so only you will see them here.",
                self.net_name(net)
            );
            self.local_line(net, Some(target.clone()), LineKind::Server, &text);
        }
        self.engine.send(
            net,
            Command::React {
                target,
                msgid: msgid.to_string(),
                emoji: emoji.to_string(),
                remove,
            },
        );
    }

    /// Send `text` in the active buffer as a reply to `msgid`. Commands are run normally.
    pub fn reply(&mut self, msgid: &str, text: &str) {
        self.reply_in(self.active, msgid, text);
    }

    pub fn reply_in(&mut self, idx: usize, msgid: &str, text: &str) {
        if text.starts_with('/') {
            self.submit_to(idx, text);
            return;
        }
        let Some(b) = self.buffers.get(idx) else {
            return;
        };
        let Some(target) = b.name.clone() else { return };
        let (net, text) = (b.network, crate::emoji::expand(text));
        let back = std::mem::replace(&mut self.active, idx);
        self.say(net, target, text, false, Some(msgid.to_string()));
        self.active = back;
    }

    /// Nick and command completion candidates for `prefix`.
    pub fn completions(&self, prefix: &str) -> Vec<String> {
        self.completions_in(self.active, prefix)
    }

    pub fn completions_in(&self, idx: usize, prefix: &str) -> Vec<String> {
        let lower = prefix.to_lowercase();
        if let Some(cmd) = prefix.strip_prefix('/') {
            let cmd = cmd.to_lowercase();
            let scripted = self
                .scripts
                .as_ref()
                .map(|s| s.commands())
                .unwrap_or_default();
            let mut names: Vec<String> = input::HELP
                .iter()
                .map(|(n, _)| n.to_string())
                .chain(scripted.into_iter().map(|(n, _)| n))
                .chain(["script".to_string()])
                .filter(|n| n.starts_with(&cmd))
                .map(|n| format!("/{n}"))
                .collect();
            names.sort();
            names.dedup();
            return names;
        }
        if let Some(code) = prefix.strip_prefix(':')
            && !code.is_empty()
        {
            return crate::emoji::complete(&code.to_lowercase());
        }
        let Some(b) = self.buffers.get(idx) else {
            return Vec::new();
        };
        if prefix.starts_with('#') {
            return self
                .buffers
                .iter()
                .filter(|x| x.network == b.network)
                .filter_map(|x| x.name.clone())
                .filter(|n| n.to_lowercase().starts_with(&lower))
                .collect();
        }
        let Some(name) = &b.name else {
            return Vec::new();
        };
        // Recent speakers first, then everyone else alphabetically.
        let mut out: Vec<String> = Vec::new();
        for l in b.lines.iter().rev().take(300) {
            if let Some(s) = &l.sender
                && s.to_lowercase().starts_with(&lower)
                && !out.contains(s)
                && !l.own
            {
                out.push(s.clone());
            }
        }
        let members = self
            .engine
            .with_state(b.network, |s| s.sorted_members(name))
            .unwrap_or_default();
        let mut rest: Vec<String> = members
            .into_iter()
            .map(|m| m.nick)
            .filter(|n| n.to_lowercase().starts_with(&lower) && !out.contains(n))
            .collect();
        rest.sort_by_key(|n| n.to_lowercase());
        out.extend(rest);
        if !b.is_channel_like() && name.to_lowercase().starts_with(&lower) && !out.contains(name) {
            out.push(name.clone());
        }
        out
    }

    pub fn submit_quit(&mut self) {
        self.run_line("/quit");
    }

    pub fn submit(&mut self) {
        let text = self.editor.take();
        self.submit_text(&text);
    }

    /// Run text one command or message per line, bypassing the editor and its history.
    pub fn submit_text(&mut self, text: &str) {
        self.run_lines(text);
        self.sync_draft();
    }

    fn run_lines(&mut self, text: &str) {
        for line in text.split('\n') {
            self.run_line(line);
        }
    }

    /// Run text as if typed into buffer `index`, without switching to it.
    pub fn submit_to(&mut self, index: usize, text: &str) {
        if index >= self.buffers.len() {
            return;
        }
        let back = self.active;
        self.active = index;
        self.run_lines(text);
        // A command may have closed or added buffers; only restore what still exists.
        if self.active == index && back < self.buffers.len() {
            self.active = back;
        }
        self.sync_draft();
    }

    fn run_line(&mut self, text: &str) {
        // Aliases expand before parsing, one level deep.
        let expanded;
        let mut text = text;
        if let Some(body) = text.strip_prefix('/') {
            let (cmd, args) = body.split_once(' ').unwrap_or((body, ""));
            if let Some(alias) = self.config.aliases.get(&cmd.to_lowercase()) {
                expanded = murk_config::expand_alias(alias, args);
                text = &expanded;
            }
        }
        // Raw protocol lines go out verbatim; everything else gets :shortcode: emoji.
        let lower = text.to_ascii_lowercase();
        let emojied;
        if !(lower.starts_with("/quote ") || lower.starts_with("/raw ")) {
            emojied = crate::emoji::expand(text);
            text = &emojied;
        }

        // Scripts: /script itself, then script-defined commands, then the input filter.
        let ctx = self.script_ctx();
        let filtered;
        if let Some(body) = text.strip_prefix('/') {
            let (cmd, args) = body.split_once(' ').unwrap_or((body, ""));
            let cmd = cmd.to_lowercase();
            if cmd == "script" || cmd == "scripts" {
                self.script_command(args.trim());
                return;
            }
            if cmd == "theme" {
                const THEMES: [&str; 7] = [
                    "murk",
                    "aurora",
                    "ember",
                    "synthwave",
                    "mocha",
                    "phosphor",
                    "paper",
                ];
                let want = args.trim().to_lowercase();
                if THEMES.contains(&want.as_str()) {
                    self.config.ui.theme = want.clone();
                    if let Some(p) = &self.config_path {
                        let _ = self.config.save(p);
                    }
                    self.info(&format!("Theme set to {want}"));
                } else {
                    self.info(&format!(
                        "Themes: {}. Current: {}",
                        THEMES.join(", "),
                        self.config.ui.theme
                    ));
                }
                return;
            }
            if cmd == "update" {
                match args.trim() {
                    "" | "check" => self.update_request = Some(UpdateRequest::Check),
                    "install" => self.update_request = Some(UpdateRequest::Install),
                    _ => self.info("Usage: /update [check|install]"),
                }
                return;
            }
            if cmd == "notify" {
                self.notify_command(args.trim());
                return;
            }
            if self.options.has_views
                && let Some(view) = self.view_for(&cmd, args.trim())
            {
                self.view_request = Some(view);
                return;
            }
            if cmd == "search" || cmd == "grep" {
                self.search_command(args.trim());
                return;
            }
            if cmd == "friend" || cmd == "friends" {
                self.friend_command(args.trim());
                return;
            }
            if cmd == "dcc" {
                self.dcc_command(args.trim());
                return;
            }
            if cmd == "react" || cmd == "reply" {
                let last = self.current().and_then(|b| {
                    b.lines
                        .iter()
                        .rev()
                        .find(|l| {
                            !l.own
                                && l.msgid.is_some()
                                && matches!(l.kind, LineKind::Privmsg | LineKind::Action)
                        })
                        .and_then(|l| l.msgid.clone())
                });
                let args = args.trim();
                match (last, args.is_empty()) {
                    (None, _) => self.info("Nothing to respond to here yet"),
                    (Some(_), true) => self.info(&format!(
                        "Usage: /{cmd} <{}>",
                        if cmd == "react" { "emoji" } else { "text" }
                    )),
                    (Some(id), false) if cmd == "react" => {
                        let emoji = crate::emoji::lookup(args.trim_matches(':'))
                            .unwrap_or(args)
                            .to_string();
                        self.react(&id, &emoji);
                    }
                    (Some(id), false) => self.reply(&id, args),
                }
                return;
            }
            // Scripts could define these before Murk explained them.
            let free = ["ctcp", "halfop", "who"].contains(&cmd.as_str());
            if (free || !input::HELP.iter().any(|(n, _)| *n == cmd))
                && let Some(r) = self
                    .scripts
                    .as_ref()
                    .and_then(|s| s.run_command(&ctx, &cmd, args))
            {
                if let Err(e) = r {
                    self.info(&format!("Script error: {e}"));
                }
                self.run_script_actions();
                return;
            }
        } else if let Some(s) = &self.scripts {
            match s.on_input(&ctx, text) {
                Ok(Some(t)) => {
                    filtered = t;
                    text = &filtered;
                }
                Ok(None) => {
                    self.run_script_actions();
                    return;
                }
                Err(e) => self.info(&format!("Script error in input hook: {e}")),
            }
            self.run_script_actions();
        }

        let (net, target) = match self.current() {
            Some(b) => (Some(b.network), b.name.clone()),
            None => (None, None),
        };
        let is_channel = |s: &str| {
            net.and_then(|n| self.engine.with_state(n, |st| st.isupport.is_channel(s)))
                .unwrap_or_else(|| s.starts_with('#'))
        };
        let action = input::parse(text, target.as_deref(), is_channel);

        match action {
            Action::Nothing => {}
            Action::Error(e) => self.info(&e),
            Action::Send(CommandEq(cmd)) => match net {
                Some(n) => {
                    if let Command::Say { text, .. } = &cmd
                        && text.is_empty()
                    {
                        return;
                    }
                    if matches!(cmd, Command::History { .. })
                        && self.registered(n)
                        && !self.keeps_history(n)
                    {
                        return self.info("This server keeps no history to ask for");
                    }
                    // Only retract a typing notice we actually sent.
                    if let Some(name) = target.clone()
                        && matches!(cmd, Command::Say { .. })
                        && self.last_typing_sent.is_some()
                    {
                        self.engine.send(
                            n,
                            Command::Typing {
                                target: name,
                                active: false,
                            },
                        );
                        self.last_typing_sent = None;
                    }
                    // A part the user asked for closes its buffer once the server
                    // confirms it; a kick or a forced part leaves the buffer to read.
                    if let Command::Part { channel, .. } = &cmd {
                        for c in channel.split(',') {
                            self.closing.push((n, c.to_ascii_lowercase()));
                        }
                    }
                    if let Command::Join { channel, .. } = &cmd {
                        for c in channel.split(',') {
                            self.pending_focus.push((n, c.to_string()));
                        }
                    }
                    match cmd {
                        Command::Say {
                            target,
                            text,
                            action,
                        } => self.say(n, target, text, action, None),
                        cmd => {
                            // The engine has nowhere to keep it until there is a connection.
                            let off = self
                                .networks
                                .get(&n)
                                .is_some_and(|x| x.state == ConnState::Disconnected);
                            if off && !matches!(cmd, Command::Disconnect { .. }) {
                                self.info("Not connected, so this was not sent. Type it again once connected.");
                                self.engine.retry(n);
                                return;
                            }
                            self.engine.send(n, cmd);
                        }
                    }
                }
                None => self.info("Not connected. Use /connect <network>"),
            },
            Action::Query { nick, text } => {
                let Some(n) = net else {
                    return self.info("Not connected");
                };
                let i = self.buffer_index(n, Some(&nick));
                self.switch(i);
                if let Some(t) = text {
                    self.say(n, nick, t, false, None);
                }
            }
            Action::Close => self.close(self.active),
            Action::Connect(None) => match net {
                Some(n)
                    if self
                        .networks
                        .get(&n)
                        .is_some_and(|x| x.state == ConnState::Disconnected) =>
                {
                    self.engine.send(n, Command::Connect);
                }
                _ => {
                    let names: Vec<String> = self
                        .config
                        .networks
                        .iter()
                        .map(|n| n.name.clone())
                        .collect();
                    self.info(&format!(
                        "Networks: {}. Use /connect <name> or /connect host:port",
                        names.join(", ")
                    ));
                }
            },
            Action::Connect(Some(name)) => {
                if let Err(e) = self.connect(&name) {
                    self.info(&e);
                }
            }
            Action::Disconnect(reason) => {
                if let Some(n) = net {
                    let reason = reason.or_else(|| Some(self.config.identity.quit_message.clone()));
                    self.engine.send(n, Command::Disconnect { reason });
                }
            }
            Action::Search(q) => self.search(&q),
            Action::Clear => {
                if let Some(b) = self.buffers.get_mut(self.active) {
                    b.clear();
                }
            }
            Action::Help(topic) => {
                let lines: Vec<String> = match topic {
                    Some(t) => input::HELP
                        .iter()
                        .filter(|(n, _)| *n == t.trim_start_matches('/'))
                        .map(|(_, u)| u.to_string())
                        .collect(),
                    None => {
                        let mut v: Vec<String> =
                            input::HELP.iter().map(|(_, u)| u.to_string()).collect();
                        v.extend(self.options.key_help.clone());
                        v
                    }
                };
                for l in lines {
                    self.info(&l);
                }
            }
            Action::Quit(reason) => {
                let reason = reason.unwrap_or_else(|| self.config.identity.quit_message.clone());
                for id in self.networks.keys() {
                    self.engine.send(
                        *id,
                        Command::Disconnect {
                            reason: Some(reason.clone()),
                        },
                    );
                }
                self.mark_read();
                self.quit = true;
                self.keep_waiting();
            }
            Action::Window(w) => {
                if let Ok(n) = w.parse::<usize>() {
                    self.switch(n.saturating_sub(1));
                } else if let Some(i) = self.buffers.iter().position(|b| {
                    b.name
                        .as_deref()
                        .is_some_and(|x| x.eq_ignore_ascii_case(&w))
                }) {
                    self.switch(i);
                }
            }
        }
    }

    /// Drop buffer `i`, keeping the same buffer active when it was a different one.
    fn remove_buffer(&mut self, i: usize) {
        if i >= self.buffers.len() {
            return;
        }
        let b = self.buffers.remove(i);
        self.keep_open(b.network, b.name.as_deref(), false);
        if self.active > i {
            self.active -= 1;
        }
        self.active = self.active.min(self.buffers.len().saturating_sub(1));
        self.sync_draft();
    }

    /// Leave and close conversation `idx`, whichever is shown. The server's own
    /// closes the network with everything in it. Messages that wait there are
    /// dropped; ask before when `outbox` has any.
    pub fn close(&mut self, idx: usize) {
        let Some(b) = self.buffers.get(idx) else {
            return;
        };
        let net = b.network;
        let part = b.joined && b.is_channel_like();
        let Some(n) = b.name.clone() else {
            return self.drop_network(net, None);
        };
        self.drop_queued_where(|q| q.network == net && q.target.eq_ignore_ascii_case(&n));
        if part {
            self.engine.send(
                net,
                Command::Part {
                    channel: n,
                    reason: None,
                },
            );
        }
        self.remove_buffer(idx);
    }

    /// Disconnect a network until it is connected by hand. Its conversations stay,
    /// and so does what waits to be sent.
    pub fn disconnect(&mut self, network: NetworkId) {
        let reason = Some(self.config.identity.quit_message.clone());
        self.engine.send(network, Command::Disconnect { reason });
    }

    /// `disconnect` for every network, without ending the program. What waits to be
    /// sent is also put in the log, as when the program ends.
    pub fn disconnect_all(&mut self) {
        let all: Vec<NetworkId> = self.networks.keys().copied().collect();
        for id in all {
            self.disconnect(id);
        }
        self.keep_waiting();
    }

    fn search(&mut self, q: &str) {
        let Some(store) = &self.store else {
            return self.info("Logging is disabled");
        };
        let net = self.current().map(|b| self.net_name(b.network));
        let results = match store.search(q, net.as_deref(), None, 50) {
            Ok(r) => r,
            Err(e) => return self.info(&format!("Search failed: {e}")),
        };
        let mut out = vec![format!("{} result(s) for \"{q}\"", results.len())];
        for r in results.iter().rev() {
            out.push(format!(
                "[{}] {} <{}> {}",
                murk_core::time::format(r.time).get(..16).unwrap_or(""),
                r.buffer,
                r.sender.as_deref().unwrap_or("*"),
                r.text
            ));
        }
        for l in out {
            self.info(&l);
        }
    }
}

/// The keyring entries a network's configuration points to.
fn secret_keys(n: &murk_config::Network) -> Vec<&str> {
    let sasl = match &n.sasl {
        Some(murk_config::SaslConfig::Plain { password, .. }) => Some(password),
        _ => None,
    };
    n.password
        .iter()
        .chain(sasl)
        .filter_map(|s| match s {
            murk_config::Secret::Keyring { keyring } => Some(keyring.as_str()),
            murk_config::Secret::Inline(_) => None,
        })
        .collect()
}

/// Glob match (`*` and `?`) of an ignore mask against a nick or full hostmask, case-insensitively.
pub fn mask_matches(mask: &str, nick: &str) -> bool {
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => glob(&p[1..], s) || (!s.is_empty() && glob(p, &s[1..])),
            (Some(b'?'), Some(_)) => glob(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => glob(&p[1..], &s[1..]),
            _ => false,
        }
    }
    // No nick has an @, so this is a user and host without the nick.
    if mask.contains('@') && !mask.contains('!') {
        return mask_matches(&format!("*!{mask}"), nick);
    }
    let target = if mask.contains('!') {
        nick.to_string()
    } else {
        nick.split('!').next().unwrap_or("").to_string()
    };
    glob(mask.as_bytes(), target.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::bare(Engine::new(), None, Config::default())
    }

    #[test]
    fn notify_levels_round_trip() {
        let mut a = app();
        let i = a.buffer_index(1, Some("#rust"));
        assert_eq!(a.notify_level(i), NotifyLevel::Default);
        for level in [
            NotifyLevel::All,
            NotifyLevel::Mentions,
            NotifyLevel::None,
            NotifyLevel::Default,
        ] {
            a.set_notify_level(i, level);
            assert_eq!(a.notify_level(i), level);
        }
        // Switching level never leaves the buffer listed twice.
        a.set_notify_level(i, NotifyLevel::All);
        a.set_notify_level(i, NotifyLevel::None);
        let ui = &a.config.ui;
        assert!(ui.notify_all.is_empty() && ui.muted.is_empty());
        assert_eq!(ui.silenced.len(), 1);
    }

    #[test]
    fn alert_rules_per_level() {
        let mut a = app();
        let i = a.buffer_index(1, Some("#rust"));
        a.set_notify_level(i, NotifyLevel::All);
        assert!(a.should_alert(i, false, false));
        a.set_notify_level(i, NotifyLevel::Default);
        assert!(!a.should_alert(i, false, false));
        assert!(a.should_alert(i, false, true));
        a.set_notify_level(i, NotifyLevel::Mentions);
        assert!(!a.should_alert(i, false, true));
        assert!(a.should_alert(i, true, false));
        a.set_notify_level(i, NotifyLevel::None);
        assert!(!a.should_alert(i, true, true));
        assert!(a.is_muted(i));
    }

    #[test]
    fn fts_query_quotes_words() {
        assert_eq!(fts_query("foo-bar baz"), "\"foo-bar\" \"baz\"");
        assert_eq!(fts_query("say \"hi\""), "\"say\" \"\"\"hi\"\"\"");
    }

    #[test]
    fn switcher_ranks_names() {
        let mut a = app();
        let rust = a.buffer_index(1, Some("#rust"));
        let off = a.buffer_index(1, Some("#rust-offtopic"));
        let _ = a.buffer_index(1, Some("#python"));
        let m = a.switcher_matches("rust");
        assert_eq!(m, vec![rust, off]);
    }

    #[test]
    fn masks() {
        assert!(mask_matches("spam*", "SpamBot"));
        assert!(mask_matches("b?b", "bob"));
        assert!(!mask_matches("bob", "bobby"));
    }
}
