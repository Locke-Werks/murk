//! Protocol state machine for one network. No I/O: messages in, lines and events out.

use crate::config::{NetworkConfig, Sasl};
use crate::event::{Command, ConnState, Event, Line, LineKind, NetworkId, SignInFailure};
use crate::history::{self, HistoryQuery};
use crate::state::{Channel, Member, NetworkState};
use base64::Engine as _;
use murk_proto::{Message, Prefix, ctcp};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, SystemTime};

mod answers;
use answers::{Asked, Batch};

/// Capabilities we request when the server offers them.
pub const WANTED_CAPS: &[&str] = &[
    "account-notify",
    "account-tag",
    "away-notify",
    "batch",
    "cap-notify",
    "chghost",
    "draft/chathistory",
    "chathistory",
    "echo-message",
    "extended-join",
    "invite-notify",
    "labeled-response",
    "message-tags",
    "multi-prefix",
    "server-time",
    "setname",
    "userhost-in-names",
    "draft/read-marker",
    "standard-replies",
    "sasl",
];

/// SASL payloads are sent in chunks of at most this many bytes.
const SASL_CHUNK: usize = 400;

/// Start of the disconnect detail when `sasl_required` ended the connection.
pub const SASL_REQUIRED: &str = "SASL login did not succeed";

/// How many nicks of our own making are tried when those in the settings are refused.
const MORE_NICKS: usize = 6;

/// What is said about somebody this much later is about the past. Longer than people
/// leave an offer open, and than clocks usually differ.
const PAST: Duration = Duration::from_secs(300);

/// Marks a `WHO <channel> %tnfa,<token>` query whose replies fill in the
/// member list instead of being shown.
pub const WHO_TOKEN: &str = "627";

#[derive(Debug, Default)]
pub struct Output {
    pub send: Vec<Message>,
    pub events: Vec<Event>,
    /// Set when the connection must be closed and not retried.
    pub fatal: Option<SignInFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CapPhase {
    Listing,
    Requesting(usize),
    Authenticating,
    Done,
}

/// What the server said against the way we introduced ourselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    what: &'static str,
    words: String,
    /// It will not let us in on this connection, though it may take a while to say so.
    pub hopeless: bool,
    /// Another attempt may go better without anybody changing something.
    pub passes: bool,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The server refused the {}: {}", self.what, self.words)
    }
}

#[derive(Debug)]
pub struct Session {
    pub id: NetworkId,
    pub config: NetworkConfig,
    pub state: NetworkState,
    cap_phase: CapPhase,
    offered: HashMap<String, Option<String>>,
    nick_attempt: usize,
    /// Until we are let in.
    pub(crate) refused: Option<Refused>,
    /// One of the nicks we wanted belongs to somebody, who may leave.
    nick_taken: bool,
    /// The server confirmed our SASL login on this connection.
    authenticated: bool,
    /// What the server said against it.
    sign_in_error: Option<SignInFailure>,
    /// See `Command::ConnectWithoutAccount`.
    pub without_account: bool,
    /// Open batches by reference tag.
    batches: HashMap<String, Batch>,
    /// Questions about history the server has not answered yet, oldest first.
    asked: VecDeque<Asked>,
    /// Labels on the wire and the caller's labels they stand for.
    labels: HashMap<String, String>,
    next_label: u64,
    /// Channels asked for and not entered yet, folded.
    joining: HashSet<String>,
    /// Who was last written to, folded, to tell what a refusal is about.
    addressed: VecDeque<String>,
    /// The configured nick was taken, so another one is in use.
    fallback_nick: bool,
    /// Set to only look: the channels and commands of the settings are left alone.
    pub visit: bool,
    pub highlights: Vec<String>,
    /// WHOIS replies being collected, by lowercased nick.
    whois: HashMap<String, crate::event::Whois>,
    /// LIST replies gathered until RPL_LISTEND.
    listing: Vec<crate::event::ListedChannel>,
}

impl Session {
    pub fn new(id: NetworkId, config: NetworkConfig) -> Self {
        let state = NetworkState {
            nick: config.nick.clone(),
            ..Default::default()
        };
        Session {
            id,
            config,
            state,
            cap_phase: CapPhase::Listing,
            offered: HashMap::new(),
            nick_attempt: 0,
            refused: None,
            nick_taken: false,
            authenticated: false,
            sign_in_error: None,
            without_account: false,
            batches: HashMap::new(),
            asked: VecDeque::new(),
            labels: HashMap::new(),
            next_label: 0,
            joining: HashSet::new(),
            addressed: VecDeque::new(),
            fallback_nick: false,
            visit: false,
            whois: HashMap::new(),
            listing: Vec::new(),
            highlights: Vec::new(),
        }
    }

    /// Lines to send immediately after the transport connects.
    pub fn start(&mut self) -> Output {
        let nick = self.config.nick.clone();
        self.state = NetworkState {
            nick: nick.clone(),
            ..Default::default()
        };
        self.cap_phase = CapPhase::Listing;
        self.offered.clear();
        self.batches.clear();
        self.asked.clear();
        self.labels.clear();
        self.joining.clear();
        self.addressed.clear();
        self.fallback_nick = false;
        self.nick_attempt = 0;
        self.refused = None;
        self.nick_taken = false;
        self.authenticated = false;
        self.sign_in_error = None;

        let mut out = Output::default();
        out.send.push(msg("CAP", &["LS", "302"]));
        // Servers refuse what is there and empty, some only after a minute.
        let or_nick = |s: &str| match s.trim() {
            "" => nick.clone(),
            _ => s.to_string(),
        };
        if let Some(pass) = self.config.password.as_ref().filter(|p| !p.is_empty()) {
            out.send.push(msg("PASS", &[pass]));
        }
        out.send.push(msg("NICK", &[&nick]));
        out.send.push(msg(
            "USER",
            &[
                &or_nick(&self.config.username),
                "0",
                "*",
                &or_nick(&self.config.realname),
            ],
        ));
        out.events.push(Event::State {
            network: self.id,
            state: ConnState::Registering,
            detail: None,
        });
        out
    }

    fn line(
        &self,
        buffer: Option<String>,
        kind: LineKind,
        sender: Option<&str>,
        text: &str,
        m: &Message,
    ) -> Line {
        let time = m
            .tag("time")
            .and_then(crate::time::parse)
            .unwrap_or_else(SystemTime::now);
        let batch = m.tag("batch").and_then(|b| self.batches.get(b));
        let history = batch.is_some_and(|b| b.kind.ends_with("chathistory"));
        // In the history of a private conversation, what went to the other one is ours,
        // under whatever nick we had then.
        let with = batch
            .filter(|b| history && buffer.is_some() && !self.state.isupport.is_channel(&b.target))
            .map(|b| b.target.as_str())
            .filter(|with| {
                let same = |a: &str| self.state.fold(a) == self.state.fold(with);
                !self.state.is_me(with)
                    && same(m.param(0).unwrap_or(""))
                    && !sender.is_some_and(same)
            });
        let own = with.is_some() || sender.is_some_and(|s| self.state.is_me(s));
        let buffer = with.map(str::to_string).or(buffer);
        let highlight =
            !own && matches!(
                kind,
                LineKind::Privmsg | LineKind::Notice | LineKind::Action
            ) && self.is_highlight(text);
        Line {
            network: self.id,
            buffer,
            kind,
            sender: sender.map(str::to_string),
            sender_host: sender_host(m),
            text: text.to_string(),
            time,
            msgid: m.tag("msgid").map(str::to_string),
            own,
            highlight,
            history,
            reply_to: m
                .tag("+draft/reply")
                .or_else(|| m.tag("+reply"))
                .map(str::to_string),
        }
    }

    fn is_highlight(&self, text: &str) -> bool {
        let plain = murk_proto::format::strip(text);
        let folded = self.state.fold(&plain);
        std::iter::once(self.state.nick.as_str())
            .chain(self.highlights.iter().map(String::as_str))
            .filter(|w| !w.is_empty())
            .any(|w| contains_word(&folded, &self.state.fold(w)))
    }

    fn server_line(&self, out: &mut Output, m: &Message, text: String) {
        let l = self.line(None, LineKind::Server, m.source_nick(), &text, m);
        out.events.push(Event::Line(l));
    }

    fn refuse(&mut self, what: &'static str, m: &Message, hopeless: bool) {
        let words = m.params.last().map_or("", String::as_str);
        self.refused = Some(Refused {
            what,
            words: murk_proto::format::strip(words).trim().to_string(),
            hopeless,
            passes: self.nick_taken,
        });
    }

    /// Remember what the server has against the way we introduced ourselves.
    fn note_unwelcome(&mut self, m: &Message) {
        let about = m.param(1).unwrap_or("");
        match (m.command.as_str(), about) {
            ("461", "USER") | ("468", _) => self.refuse("user name or real name", m, true),
            ("461", "NICK") | ("431", _) => self.refuse("nickname", m, true),
            // Bouncers ask for the password this way, and wait for it.
            ("461", "PASS") | ("464", _) => self.refuse("password", m, false),
            _ => {}
        }
    }

    /// Whether this was said some time ago, to be read and not to be acted on.
    fn is_past(&self, m: &Message) -> bool {
        let batch = m.tag("batch").and_then(|b| self.batches.get(b));
        let replayed = |b: &Batch| b.kind.ends_with("chathistory") || b.kind.ends_with("playback");
        let said = m.tag("time").and_then(crate::time::parse);
        batch.is_some_and(replayed) || said.is_some_and(|t| t.elapsed().is_ok_and(|age| age > PAST))
    }

    pub fn handle(&mut self, m: &Message) -> Output {
        let mut out = Output::default();
        out.events.push(Event::Raw {
            network: self.id,
            msg: m.clone(),
            outgoing: false,
        });
        let p = |i: usize| m.param(i).unwrap_or("");
        let src = m.source_nick().unwrap_or("").to_string();
        self.count_in_batch(m);
        if !self.state.registered {
            self.note_unwelcome(m);
        }
        self.note_account(m, &src, &mut out);
        self.settle_label(m, &mut out);
        self.note_refusal(m, &mut out);

        match m.command.as_str() {
            "PING" => out.send.push(Message::new("PONG", m.params.clone())),
            "CAP" => self.on_cap(m, &mut out),
            "AUTHENTICATE" => self.on_authenticate(m, &mut out),
            "900" => self.server_line(&mut out, m, m.params.last().cloned().unwrap_or_default()),
            "903" | "904" | "905" | "906" | "907" | "908" => {
                if m.command != "903" {
                    let text = m.params.last().cloned().unwrap_or_default();
                    self.sign_in_error = Some(match m.command.as_str() {
                        "906" => SignInFailure::NoAnswer,
                        "908" => SignInFailure::NotOffered,
                        _ => SignInFailure::Refused(text),
                    });
                    let why = p(m.params.len().saturating_sub(1));
                    let hint = self.certificate_hint();
                    self.server_line(&mut out, m, format!("SASL failed: {why}{hint}"));
                }
                if self.cap_phase == CapPhase::Authenticating {
                    self.authenticated = m.command == "903";
                    self.end_cap(&mut out);
                }
            }
            "902" if self.must_sign_in() => {
                let text = m.params.last().cloned().unwrap_or_default();
                self.sign_in_error = Some(SignInFailure::Refused(text));
                self.sasl_missing(&mut out);
            }
            "001" if self.must_sign_in() && !self.authenticated => self.sasl_missing(&mut out),
            "001" => {
                self.state.nick = p(0).to_string();
                self.state.registered = true;
                self.cap_phase = CapPhase::Done;
                out.events.push(Event::OwnNick {
                    network: self.id,
                    nick: self.state.nick.clone(),
                });
                out.events.push(Event::State {
                    network: self.id,
                    state: ConnState::Connected,
                    detail: None,
                });
                if !self.visit {
                    for line in &self.config.perform {
                        if let Ok(pm) = Message::parse(line) {
                            out.send.push(pm);
                        }
                    }
                }
                if !self.visit && !self.config.autojoin.is_empty() {
                    for c in &self.config.autojoin {
                        let name = c.split(' ').next().unwrap_or(c);
                        self.joining.insert(self.state.fold(name));
                    }
                    out.send
                        .push(msg("JOIN", &[&self.config.autojoin.join(",")]));
                }
                self.server_line(&mut out, m, p(1).to_string());
            }
            "005" => {
                let n = m.params.len();
                if n > 2 {
                    self.state
                        .isupport
                        .apply(m.params[1..n - 1].iter().map(String::as_str));
                }
            }
            "433" | "432" if !self.state.registered => {
                self.nick_attempt += 1;
                let hopeless = self.nick_attempt > self.config.alt_nicks.len() + MORE_NICKS;
                self.nick_taken |= m.command == "433";
                // Until then a nick of our own making is tried, and a connection that
                // is lost meanwhile was lost for another reason.
                if hopeless {
                    self.refuse("nickname", m, true);
                    return out;
                }
                self.fallback_nick = true;
                let next = self
                    .config
                    .alt_nicks
                    .get(self.nick_attempt - 1)
                    .cloned()
                    .unwrap_or_else(|| {
                        format!("{}{}", self.config.nick, "_".repeat(self.nick_attempt))
                    });
                self.state.nick = next.clone();
                out.send.push(msg("NICK", &[&next]));
            }
            // Our own attempt to get the nick back, which nobody typed.
            "433" | "437" if self.wants_nick() && self.is_configured_nick(p(1)) => {}
            "INVITE" => out.events.push(Event::Invited {
                network: self.id,
                channel: p(1).to_string(),
                by: src,
                nick: p(0).to_string(),
            }),
            "MARKREAD" => {
                let at = p(1).strip_prefix("timestamp=");
                if at.is_some() || p(1) == "*" {
                    out.events.push(Event::ReadMarker {
                        network: self.id,
                        target: p(0).to_string(),
                        time: at.and_then(crate::time::parse),
                    });
                }
            }
            "SETNAME" => {
                let name = Some(p(0).to_string());
                self.update_member(&src, |mem| mem.realname = name.clone(), &mut out)
            }
            "NICK" => {
                let new = p(0).to_string();
                let was_me = self.state.is_me(&src);
                let old_key = self.state.fold(&src);
                let new_key = self.state.fold(&new);
                let mut affected = Vec::new();
                for ch in self.state.channels.values_mut() {
                    if let Some(mut mem) = ch.members.remove(&old_key) {
                        mem.nick = new.clone();
                        ch.members.insert(new_key.clone(), mem);
                        affected.push(ch.name.clone());
                    }
                }
                if was_me {
                    self.state.nick = new.clone();
                    out.events.push(Event::OwnNick {
                        network: self.id,
                        nick: new.clone(),
                    });
                } else if self.is_configured_nick(&src) {
                    out.send.extend(self.regain().send);
                }
                for ch in affected {
                    let l = self.line(
                        Some(ch.clone()),
                        LineKind::Nick { new: new.clone() },
                        Some(&src),
                        "",
                        m,
                    );
                    out.events.push(Event::Line(l));
                    out.events.push(Event::Members {
                        network: self.id,
                        channel: ch,
                    });
                }
            }
            "JOIN" => {
                let chan = p(0).to_string();
                let (user, host) = user_host(m);
                if self.state.is_me(&src) {
                    let key = self.state.fold(&chan);
                    self.joining.remove(&key);
                    self.state.channels.insert(
                        key,
                        Channel {
                            name: chan.clone(),
                            ..Default::default()
                        },
                    );
                    out.events.push(Event::Joined {
                        network: self.id,
                        channel: chan.clone(),
                    });
                    if self.config.history_on_join && history::supported(&self.state) {
                        out.send
                            .push(msg("CHATHISTORY", &["LATEST", &chan, "*", "50"]));
                        self.expect(HistoryQuery::Latest {
                            target: chan.clone(),
                            after: None,
                            limit: 50,
                        });
                    }
                }
                let account = if self.state.has_cap("extended-join") {
                    m.param(1).filter(|a| *a != "*").map(str::to_string)
                } else {
                    m.tag("account").map(str::to_string)
                };
                let realname = m.param(2).map(str::to_string);
                let key = self.state.fold(&src);
                if let Some(ch) = self.state.channel_mut(&chan) {
                    ch.members.insert(
                        key,
                        Member {
                            nick: src.clone(),
                            user,
                            host,
                            account,
                            realname,
                            ..Default::default()
                        },
                    );
                }
                let l = self.line(Some(chan.clone()), LineKind::Join, Some(&src), "", m);
                out.events.push(Event::Line(l));
                out.events.push(Event::Members {
                    network: self.id,
                    channel: chan,
                });
            }
            "PART" => {
                let chan = p(0).to_string();
                let reason = m.param(1).map(str::to_string);
                let l = self.line(
                    Some(chan.clone()),
                    LineKind::Part { reason },
                    Some(&src),
                    "",
                    m,
                );
                out.events.push(Event::Line(l));
                self.remove_member(&chan, &src, &mut out);
            }
            "KICK" => {
                let chan = p(0).to_string();
                let target = p(1).to_string();
                let reason = m.param(2).map(str::to_string);
                let l = self.line(
                    Some(chan.clone()),
                    LineKind::Kick {
                        target: target.clone(),
                        reason,
                    },
                    Some(&src),
                    "",
                    m,
                );
                out.events.push(Event::Line(l));
                self.remove_member(&chan, &target, &mut out);
            }
            "QUIT" => {
                let reason = m.param(0).map(str::to_string);
                let key = self.state.fold(&src);
                let chans: Vec<String> = self
                    .state
                    .channels
                    .values_mut()
                    .filter_map(|c| c.members.remove(&key).map(|_| c.name.clone()))
                    .collect();
                for ch in chans {
                    let l = self.line(
                        Some(ch.clone()),
                        LineKind::Quit {
                            reason: reason.clone(),
                        },
                        Some(&src),
                        "",
                        m,
                    );
                    out.events.push(Event::Line(l));
                    out.events.push(Event::Members {
                        network: self.id,
                        channel: ch,
                    });
                }
                if self.is_configured_nick(&src) {
                    out.send.extend(self.regain().send);
                }
            }
            "PRIVMSG" | "NOTICE" => self.on_message(m, &src, &mut out),
            "TAGMSG" => {
                let unreact = m.tag("+draft/unreact").or_else(|| m.tag("+unreact"));
                let react = m
                    .tag("+draft/react")
                    .or_else(|| m.tag("+react"))
                    .or(unreact);
                let reply = m.tag("+draft/reply").or_else(|| m.tag("+reply"));
                if let (Some(emoji), Some(msgid)) = (react, reply) {
                    let buffer = self.buffer_for(p(0), &src);
                    out.events.push(Event::React {
                        network: self.id,
                        buffer,
                        msgid: msgid.to_string(),
                        nick: src.clone(),
                        emoji: emoji.to_string(),
                        remove: unreact.is_some(),
                    });
                }
                if let Some(state) = m.tag("+typing") {
                    let buffer = self.buffer_for(p(0), &src);
                    out.events.push(Event::Typing {
                        network: self.id,
                        buffer,
                        nick: src,
                        active: state == "active",
                    });
                }
            }
            "TOPIC" => {
                let chan = p(0).to_string();
                let topic = m.param(1).filter(|t| !t.is_empty()).map(str::to_string);
                if let Some(ch) = self.state.channel_mut(&chan) {
                    ch.topic = topic.clone();
                    ch.topic_setter = Some(src.clone());
                }
                let l = self.line(
                    Some(chan.clone()),
                    LineKind::Topic,
                    Some(&src),
                    topic.as_deref().unwrap_or(""),
                    m,
                );
                out.events.push(Event::Line(l));
                out.events.push(Event::Topic {
                    network: self.id,
                    channel: chan,
                    topic,
                });
            }
            "332" => {
                let chan = p(1).to_string();
                let topic = Some(p(2).to_string()).filter(|t| !t.is_empty());
                if let Some(ch) = self.state.channel_mut(&chan) {
                    ch.topic = topic.clone();
                }
                out.events.push(Event::Topic {
                    network: self.id,
                    channel: chan,
                    topic,
                });
            }
            "353" => {
                let chan = p(2).to_string();
                let entries: Vec<Member> = p(3)
                    .split(' ')
                    .filter(|s| !s.is_empty())
                    .map(|e| self.state.parse_names_entry(e))
                    .collect();
                let keys: Vec<String> = entries.iter().map(|e| self.state.fold(&e.nick)).collect();
                if let Some(ch) = self.state.channel_mut(&chan) {
                    if !ch.names_pending {
                        ch.members.clear();
                        ch.names_pending = true;
                    }
                    for (k, e) in keys.into_iter().zip(entries) {
                        ch.members.insert(k, e);
                    }
                }
            }
            "366" => {
                let chan = p(1).to_string();
                if let Some(ch) = self.state.channel_mut(&chan) {
                    ch.names_pending = false;
                }
                out.events.push(Event::Members {
                    network: self.id,
                    channel: chan,
                });
            }
            "354" if p(1) == WHO_TOKEN && m.params.len() == 5 => {
                let (flags, account) = (p(3).to_string(), p(4).to_string());
                let bot = self.state.isupport.get("BOT").flatten().map(str::to_string);
                self.update_member(
                    p(2),
                    |mem| {
                        mem.away = flags.starts_with('G');
                        mem.bot = bot.as_deref().is_some_and(|b| flags.contains(b));
                        mem.account = Some(account.clone()).filter(|a| a != "0" && a != "*");
                    },
                    &mut out,
                )
            }
            "MODE" => self.on_mode(m, &src, &mut out),
            "AWAY" => self.update_member(&src, |mem| mem.away = m.param(0).is_some(), &mut out),
            "ACCOUNT" => {
                let acct = Some(p(0).to_string()).filter(|a| a != "*");
                self.update_member(&src, |mem| mem.account = acct.clone(), &mut out)
            }
            "CHGHOST" => {
                let (u, h) = (p(0).to_string(), p(1).to_string());
                self.update_member(
                    &src,
                    |mem| {
                        mem.user = Some(u.clone());
                        mem.host = Some(h.clone());
                    },
                    &mut out,
                )
            }
            "BATCH" => {
                let r = p(0);
                if let Some(id) = r.strip_prefix('+') {
                    self.batches.insert(id.to_string(), Batch::open(m));
                } else if let Some(b) = r.strip_prefix('-').and_then(|id| self.batches.remove(id)) {
                    self.batch_ended(b, &mut out);
                }
            }
            "ERROR" => {
                let l = self.line(None, LineKind::Error, None, p(0), m);
                out.events.push(Event::Line(l));
            }
            "FAIL" if self.history_failed(m, &mut out) => {}
            "FAIL" | "WARN" | "NOTE" => {
                let text = format!(
                    "{} {}: {}",
                    m.command,
                    p(0),
                    m.params.last().map(String::as_str).unwrap_or("")
                );
                self.server_line(&mut out, m, text);
            }
            // MONITOR presence: "nick!user@host,nick2" online, "nick,nick2" offline.
            "730" | "731" => {
                let nicks: Vec<String> = m
                    .params
                    .last()
                    .map(|s| {
                        s.split(',')
                            .map(|t| t.split('!').next().unwrap_or("").trim().to_string())
                            .filter(|n| !n.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                out.events.push(Event::Presence {
                    network: self.id,
                    nicks,
                    online: m.command == "730",
                });
            }
            // Channel LIST: gathered and published once, never printed line by line.
            "321" => self.listing.clear(),
            "322" => {
                if self.listing.len() < 50_000 {
                    self.listing.push(crate::event::ListedChannel {
                        name: p(1).to_string(),
                        users: p(2).parse().unwrap_or(0),
                        topic: m.params.get(3).cloned().unwrap_or_default(),
                    });
                }
            }
            "323" => {
                let mut channels = std::mem::take(&mut self.listing);
                channels.sort_by_key(|c| std::cmp::Reverse(c.users));
                out.events.push(Event::ChannelList {
                    network: self.id,
                    channels,
                });
            }
            cmd if cmd.len() == 3 && cmd.bytes().all(|b| b.is_ascii_digit()) => {
                self.collect_whois(cmd, m, &mut out);
                // Show remaining numerics without the leading target nick.
                let text = m
                    .params
                    .iter()
                    .skip(1)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !text.is_empty() {
                    self.server_line(&mut out, m, text);
                }
            }
            _ => {}
        }
        out
    }

    fn remove_member(&mut self, chan: &str, nick: &str, out: &mut Output) {
        if self.state.is_me(nick) {
            let key = self.state.fold(chan);
            self.state.channels.remove(&key);
            out.events.push(Event::Parted {
                network: self.id,
                channel: chan.to_string(),
            });
        } else {
            let key = self.state.fold(nick);
            if let Some(ch) = self.state.channel_mut(chan) {
                ch.members.remove(&key);
            }
            out.events.push(Event::Members {
                network: self.id,
                channel: chan.to_string(),
            });
        }
    }

    fn update_member(&mut self, nick: &str, f: impl Fn(&mut Member), out: &mut Output) {
        let key = self.state.fold(nick);
        for ch in self.state.channels.values_mut() {
            if let Some(mem) = ch.members.get_mut(&key) {
                f(mem);
                out.events.push(Event::Members {
                    network: self.id,
                    channel: ch.name.clone(),
                });
            }
        }
    }

    /// The buffer a message to `target` from `src` belongs in.
    fn buffer_for(&self, target: &str, src: &str) -> String {
        let target =
            target.trim_start_matches(|c: char| self.state.isupport.prefix_rank(c).is_some());
        if self.state.isupport.is_channel(target) || self.state.is_me(src) {
            target.to_string()
        } else {
            src.to_string()
        }
    }

    fn on_message(&mut self, m: &Message, src: &str, out: &mut Output) {
        let target = m.param(0).unwrap_or("");
        let text = m.param(1).unwrap_or("");
        let notice = m.command == "NOTICE";
        let server_notice = matches!(m.prefix, Some(Prefix::Server(_)) | None) || target == "*";

        if let Some(c) = ctcp::parse(text) {
            // Our own offers come back to us through echo-message; they are not offers to us.
            if c.command == "DCC" && self.state.is_me(src) {
                return;
            }
            let past = self.is_past(m);
            if c.command == "DCC" && !notice && past {
                // Nobody waits for the answer any more, and somebody else may be at
                // that address by now.
                if let Some(o) = murk_proto::dcc::parse(c.args) {
                    let kind = c.args.split(' ').next().unwrap_or("");
                    let text = format!("An earlier DCC offer from {src}: {kind} {}", o.filename);
                    self.server_line(out, m, text);
                }
                return;
            }
            if c.command == "DCC" && !notice {
                match murk_proto::dcc::parse(c.args) {
                    Some(offer) => out.events.push(Event::DccOffer {
                        network: self.id,
                        from: src.to_string(),
                        from_host: sender_host(m),
                        offer,
                    }),
                    None => match murk_proto::dcc::parse_control(c.args) {
                        Some(control) => out.events.push(Event::DccControl {
                            network: self.id,
                            from: src.to_string(),
                            control,
                        }),
                        None => self.server_line(
                            out,
                            m,
                            format!("Unsupported DCC from {src}: {}", c.args),
                        ),
                    },
                }
                return;
            }
            if c.command != "ACTION" {
                if !notice
                    && !past
                    && self.config.ctcp_replies
                    && !self.state.is_me(src)
                    && let Some(reply) = ctcp_reply(&c.command, c.args)
                {
                    out.send.push(msg("NOTICE", &[src, &reply]));
                }
                let text = match self.state.is_me(src) {
                    true => format!("CTCP {} to {target}", c.command),
                    false => format!("CTCP {} from {src} {}", c.command, c.args),
                };
                self.server_line(out, m, text);
                return;
            }
            let buffer = self.buffer_for(target, src);
            let l = self.line(Some(buffer), LineKind::Action, Some(src), c.args, m);
            out.events.push(Event::Line(l));
            return;
        }

        if server_notice || !self.state.registered && notice {
            let l = self.line(None, LineKind::Notice, Some(src), text, m);
            out.events.push(Event::Line(l));
            return;
        }
        let buffer = self.buffer_for(target, src);
        let kind = if notice {
            LineKind::Notice
        } else {
            LineKind::Privmsg
        };
        let l = self.line(Some(buffer), kind, Some(src), text, m);
        out.events.push(Event::Line(l));
    }

    /// Gather WHOIS replies into one record, published at RPL_ENDOFWHOIS.
    fn collect_whois(&mut self, cmd: &str, m: &Message, out: &mut Output) {
        let nick = m.param(1).unwrap_or("").to_string();
        if nick.is_empty() {
            return;
        }
        let key = nick.to_lowercase();
        let last = m.params.last().cloned().unwrap_or_default();
        if cmd == "318" {
            if let Some(w) = self.whois.remove(&key) {
                out.events.push(Event::Whois {
                    network: self.id,
                    info: w,
                });
            }
            return;
        }
        let tracked = [
            "311", "312", "313", "317", "319", "330", "671", "301", "276", "338",
        ];
        if !tracked.contains(&cmd) {
            return;
        }
        // 301 also answers PRIVMSG to an away user; only record it mid-WHOIS.
        if cmd == "301" && !self.whois.contains_key(&key) {
            return;
        }
        let w = self
            .whois
            .entry(key)
            .or_insert_with(|| crate::event::Whois {
                nick: nick.clone(),
                ..Default::default()
            });
        match cmd {
            "311" => {
                w.user = m.param(2).unwrap_or("").to_string();
                w.host = m.param(3).unwrap_or("").to_string();
                w.realname = last;
            }
            "312" => {
                w.server = m.param(2).unwrap_or("").to_string();
                w.server_info = last;
            }
            "313" => w.operator = true,
            "317" => {
                w.idle_secs = m.param(2).and_then(|s| s.parse().ok());
                w.signon = m.param(3).and_then(|s| s.parse().ok());
            }
            "319" => w
                .channels
                .extend(last.split_whitespace().map(str::to_string)),
            "330" => w.account = m.param(2).map(str::to_string),
            "671" | "276" => w.secure = true,
            "301" => w.away = Some(last),
            _ => {}
        }
    }

    fn on_mode(&mut self, m: &Message, src: &str, out: &mut Output) {
        let target = m.param(0).unwrap_or("").to_string();
        let text = m.params[1.min(m.params.len())..].join(" ");
        if !self.state.isupport.is_channel(&target) {
            self.server_line(out, m, format!("Mode {target} {text}"));
            return;
        }
        let modestr = m.param(1).unwrap_or("");
        let mut args = m.params.iter().skip(2);
        let mut adding = true;
        for c in modestr.chars() {
            match c {
                '+' => adding = true,
                '-' => adding = false,
                c => {
                    let arg = if self.state.isupport.mode_takes_param(c, adding) {
                        args.next()
                    } else {
                        None
                    };
                    if let (Some(sym), Some(nick)) = (self.state.isupport.prefix_for_mode(c), arg) {
                        let nick = nick.clone();
                        self.state.set_prefix(&target, &nick, sym, adding);
                    } else if arg.is_none()
                        && let Some(ch) = self.state.channel_mut(&target)
                    {
                        ch.modes.retain(|x| x != c);
                        if adding {
                            ch.modes.push(c);
                        }
                    }
                }
            }
        }
        let l = self.line(Some(target.clone()), LineKind::Mode, Some(src), &text, m);
        out.events.push(Event::Line(l));
        out.events.push(Event::Members {
            network: self.id,
            channel: target,
        });
    }

    fn on_cap(&mut self, m: &Message, out: &mut Output) {
        let sub = m.param(1).unwrap_or("").to_ascii_uppercase();
        let last = m.params.last().map(String::as_str).unwrap_or("");
        let more = m.param(2) == Some("*");
        match sub.as_str() {
            "LS" | "NEW" => {
                for tok in last.split(' ').filter(|s| !s.is_empty()) {
                    let (k, v) = match tok.split_once('=') {
                        Some((k, v)) => (k.to_string(), Some(v.to_string())),
                        None => (tok.to_string(), None),
                    };
                    self.offered.insert(k, v);
                }
                if more {
                    return;
                }
                let want: Vec<&str> = WANTED_CAPS
                    .iter()
                    .copied()
                    .filter(|c| self.offered.contains_key(*c) && !self.state.has_cap(c))
                    .filter(|c| *c != "sasl" || self.sasl_usable())
                    .collect();
                if want.is_empty() {
                    if sub == "LS" {
                        self.end_cap(out);
                    }
                    return;
                }
                // Keep each REQ line well under the length limit.
                let mut batches: Vec<String> = Vec::new();
                for c in want {
                    match batches.last_mut() {
                        Some(b) if b.len() + c.len() < 400 => {
                            b.push(' ');
                            b.push_str(c);
                        }
                        _ => batches.push(c.to_string()),
                    }
                }
                if sub == "LS" {
                    self.cap_phase = CapPhase::Requesting(batches.len());
                }
                for b in batches {
                    out.send.push(msg("CAP", &["REQ", &b]));
                }
            }
            "ACK" => {
                for c in last.split(' ').filter(|s| !s.is_empty()) {
                    if let Some(off) = c.strip_prefix('-') {
                        self.state.caps.remove(off);
                    } else {
                        self.state.caps.insert(c.to_string());
                    }
                }
                self.req_answered(out);
            }
            "NAK" => self.req_answered(out),
            "DEL" => {
                for c in last.split(' ') {
                    self.state.caps.remove(c);
                    self.offered.remove(c);
                }
            }
            _ => {}
        }
    }

    /// What is wrong on our side with a login by certificate, for the person to read.
    fn certificate_hint(&self) -> &'static str {
        match self.sasl() {
            Some(Sasl::External) if !self.config.tls => {
                ". A client certificate is only shown over TLS, which is off for this network"
            }
            Some(Sasl::External) if self.config.client_cert.is_none() => {
                ". No client certificate is set for this network"
            }
            Some(Sasl::External) => {
                ". Check that its fingerprint is added to your account on the network"
            }
            _ => "",
        }
    }

    fn sasl_usable(&self) -> bool {
        let Some(sasl) = self.sasl() else {
            return false;
        };
        let mech = match sasl {
            Sasl::Plain { .. } => "PLAIN",
            Sasl::External => "EXTERNAL",
        };
        // Pre-3.2 servers send `sasl` without a mechanism list.
        match self.offered.get("sasl") {
            Some(Some(list)) => list.split(',').any(|m| m.eq_ignore_ascii_case(mech)),
            _ => true,
        }
    }

    fn req_answered(&mut self, out: &mut Output) {
        if let CapPhase::Requesting(n) = self.cap_phase {
            if n > 1 {
                self.cap_phase = CapPhase::Requesting(n - 1);
                return;
            }
            if self.state.has_cap("sasl") && self.sasl().is_some() {
                self.cap_phase = CapPhase::Authenticating;
                let mech = match self.sasl() {
                    Some(Sasl::External) => "EXTERNAL",
                    _ => "PLAIN",
                };
                out.send.push(msg("AUTHENTICATE", &[mech]));
            } else {
                self.end_cap(out);
            }
        }
    }

    fn on_authenticate(&mut self, m: &Message, out: &mut Output) {
        if m.param(0) != Some("+") || self.cap_phase != CapPhase::Authenticating {
            return;
        }
        let payload = match self.sasl() {
            Some(Sasl::Plain { username, password }) => {
                format!("{username}\0{username}\0{password}")
            }
            _ => String::new(),
        };
        for chunk in sasl_chunks(payload.as_bytes()) {
            out.send.push(msg("AUTHENTICATE", &[&chunk]));
        }
    }

    fn end_cap(&mut self, out: &mut Output) {
        if self.cap_phase != CapPhase::Done {
            self.cap_phase = CapPhase::Done;
            if self.must_sign_in() && !self.authenticated {
                self.sasl_missing(out);
            } else {
                out.send.push(msg("CAP", &["END"]));
            }
        }
    }

    fn sasl_missing(&mut self, out: &mut Output) {
        let cause = match self.sign_in_error.take() {
            Some(cause) => cause,
            None if self.config.sasl.is_none() => {
                SignInFailure::Refused("No account is set".to_string())
            }
            // Asked, and let in without a word about it.
            None if self.state.has_cap("sasl") => SignInFailure::NoAnswer,
            None => SignInFailure::NotOffered,
        };
        out.fatal = Some(cause);
    }

    fn sasl(&self) -> Option<&Sasl> {
        match self.without_account {
            true => None,
            false => self.config.sasl.as_ref(),
        }
    }

    fn must_sign_in(&self) -> bool {
        self.config.sasl_required && !self.without_account
    }

    /// The server has been asked for a sign-in we cannot do without.
    pub fn awaits_sign_in(&self) -> bool {
        self.must_sign_in() && self.cap_phase == CapPhase::Authenticating
    }

    pub fn signed_in(&self) -> bool {
        self.authenticated
    }

    /// Translate a frontend command into protocol lines and local events.
    pub fn command(&mut self, cmd: Command) -> Output {
        let mut out = Output::default();
        match cmd {
            Command::Chathistory(query) => self.ask_history(query, &mut out),
            Command::MarkRead { target, time } => {
                if self.state.has_cap("draft/read-marker") {
                    let at = format!("timestamp={}", crate::time::format(time));
                    out.send.push(msg("MARKREAD", &[&target, &at]));
                }
            }
            Command::Typed { command, .. } => return self.command(*command),
            Command::Labeled { label, command } => {
                out = self.command(*command);
                self.put_label(label, &mut out);
            }
            Command::Say {
                target,
                text,
                action,
            } => {
                self.note_addressed(&target);
                // From `/ctcp`. What it says is for a program, not for a conversation.
                if !action && let Some(c) = ctcp::parse(&text).filter(|c| c.command != "ACTION") {
                    out.send.push(msg("PRIVMSG", &[&target, &text]));
                    if !self.state.has_cap("echo-message") {
                        let said = format!("CTCP {} to {target}", c.command);
                        let mut l = self.local_line(&target, LineKind::Server, &said);
                        l.buffer = None;
                        l.sender = None;
                        out.events.push(Event::Line(l));
                    }
                    return out;
                }
                for chunk in self.state.split_text(&target, &text, false) {
                    let body = if action {
                        ctcp::encode("ACTION", &chunk)
                    } else {
                        chunk.clone()
                    };
                    out.send.push(msg("PRIVMSG", &[&target, &body]));
                    if !self.state.has_cap("echo-message") {
                        let kind = if action {
                            LineKind::Action
                        } else {
                            LineKind::Privmsg
                        };
                        out.events
                            .push(Event::Line(self.local_line(&target, kind, &chunk)));
                    }
                }
            }
            Command::Notice { target, text } => {
                for chunk in self.state.split_text(&target, &text, false) {
                    out.send.push(msg("NOTICE", &[&target, &chunk]));
                    if !self.state.has_cap("echo-message") {
                        out.events.push(Event::Line(self.local_line(
                            &target,
                            LineKind::Notice,
                            &chunk,
                        )));
                    }
                }
            }
            Command::Join { channel, key } => {
                for c in channel.split(',') {
                    self.joining.insert(self.state.fold(c));
                }
                match key {
                    Some(k) => out.send.push(msg("JOIN", &[&channel, &k])),
                    None => out.send.push(msg("JOIN", &[&channel])),
                }
            }
            Command::Part { channel, reason } => match reason {
                Some(r) => out.send.push(msg("PART", &[&channel, &r])),
                None => out.send.push(msg("PART", &[&channel])),
            },
            Command::Nick(n) => {
                // Chosen by hand now, so it is no longer a stand-in.
                self.fallback_nick = false;
                out.send.push(msg("NICK", &[&n]));
            }
            Command::Raw(line) => {
                if let Ok(m) = Message::parse(&line) {
                    out.send.push(m);
                }
            }
            Command::History {
                target,
                before,
                limit,
            } => {
                if self.state.has_cap("chathistory") || self.state.has_cap("draft/chathistory") {
                    let anchor = match before {
                        Some(b) if crate::time::parse(&b).is_some() => format!("timestamp={b}"),
                        Some(b) => format!("msgid={b}"),
                        None => "*".to_string(),
                    };
                    let verb = if anchor == "*" { "LATEST" } else { "BEFORE" };
                    let limit = limit.to_string();
                    let args: Vec<&str> = if verb == "LATEST" {
                        vec![verb, &target, "*", &limit]
                    } else {
                        vec![verb, &target, &anchor, &limit]
                    };
                    out.send.push(msg("CHATHISTORY", &args));
                    let limit = limit.parse().unwrap_or(0);
                    self.expect(HistoryQuery::Latest {
                        target,
                        after: None,
                        limit,
                    });
                }
            }
            Command::Typing { target, active } => {
                if self.state.has_cap("message-tags") {
                    let v = if active { "active" } else { "done" };
                    out.send
                        .push(msg("TAGMSG", &[&target]).with_tag("+typing", Some(v.into())));
                }
            }
            Command::Disconnect { reason } => {
                let r = reason
                    .or_else(|| self.config.quit_message.clone())
                    .unwrap_or_else(|| "Murk".into());
                out.send.push(msg("QUIT", &[&r]));
            }
            Command::Connect | Command::ConnectWithoutAccount => {}
            Command::React {
                target,
                msgid,
                emoji,
                remove,
            } => {
                let tag = if remove {
                    "+draft/unreact"
                } else {
                    "+draft/react"
                };
                out.send.push(
                    msg("TAGMSG", &[&target])
                        .with_tag(tag, Some(emoji.clone()))
                        .with_tag("+draft/reply", Some(msgid.clone())),
                );
                // Shown at once: not every server echoes tag-only messages, and
                // a later echo is a no-op because reactions dedupe per nick.
                {
                    out.events.push(Event::React {
                        network: self.id,
                        buffer: target,
                        msgid,
                        nick: self.state.nick.clone(),
                        emoji,
                        remove,
                    });
                }
            }
            Command::Reply {
                target,
                msgid,
                text,
            } => {
                for chunk in self.state.split_text(&target, &text, true) {
                    out.send.push(
                        msg("PRIVMSG", &[&target, &chunk])
                            .with_tag("+draft/reply", Some(msgid.clone())),
                    );
                    if !self.state.has_cap("echo-message") {
                        let mut l = self.local_line(&target, LineKind::Privmsg, &chunk);
                        l.reply_to = Some(msgid.clone());
                        out.events.push(Event::Line(l));
                    }
                }
            }
        }
        out
    }

    fn local_line(&self, target: &str, kind: LineKind, text: &str) -> Line {
        Line {
            network: self.id,
            buffer: Some(target.to_string()),
            kind,
            sender: Some(self.state.nick.clone()),
            sender_host: None,
            text: text.to_string(),
            time: SystemTime::now(),
            msgid: None,
            own: true,
            highlight: false,
            history: false,
            reply_to: None,
        }
    }
}

fn msg(cmd: &str, params: &[&str]) -> Message {
    Message::new(cmd, params.iter().map(|s| s.to_string()).collect())
}

fn sender_host(m: &Message) -> Option<String> {
    match user_host(m) {
        (None, None) => None,
        (user, host) => Some(format!(
            "{}@{}",
            user.unwrap_or_default(),
            host.unwrap_or_default()
        )),
    }
}

fn user_host(m: &Message) -> (Option<String>, Option<String>) {
    match &m.prefix {
        Some(Prefix::User { user, host, .. }) => (user.clone(), host.clone()),
        _ => (None, None),
    }
}

/// Whether `word` stands on its own in `hay`: not inside a longer word or nick.
/// Both are expected in the same case and without formatting codes.
pub fn contains_word(hay: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || "_-[]\\`^{}|".contains(c);
    hay.match_indices(word).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + word.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// Whether one of `words` stands on its own in a message, whatever the case and the
/// formatting.
pub fn contains_any(text: &str, words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let text = murk_proto::format::strip(text).to_lowercase();
    words
        .iter()
        .map(|w| w.trim().to_lowercase())
        .any(|w| !w.is_empty() && contains_word(&text, &w))
}

fn ctcp_reply(command: &str, args: &str) -> Option<String> {
    let body = match command {
        "VERSION" => format!("Murk {}", env!("CARGO_PKG_VERSION")),
        "PING" => args.to_string(),
        "TIME" => crate::time::format(SystemTime::now()),
        "CLIENTINFO" => "ACTION CLIENTINFO PING TIME VERSION".to_string(),
        _ => return None,
    };
    Some(ctcp::encode(command, &body))
}

/// Base64-encode and split into AUTHENTICATE chunks; a payload that is an exact
/// multiple of the chunk size is terminated by a lone `+`.
pub fn sasl_chunks(payload: &[u8]) -> Vec<String> {
    if payload.is_empty() {
        return vec!["+".into()];
    }
    let enc = base64::engine::general_purpose::STANDARD.encode(payload);
    let mut chunks: Vec<String> = enc
        .as_bytes()
        .chunks(SASL_CHUNK)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    if enc.len().is_multiple_of(SASL_CHUNK) {
        chunks.push("+".into());
    }
    chunks
}

/// Split text into pieces of at most `max` bytes on char boundaries, preferring spaces.
pub fn split_message(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.split(['\n', '\r']).filter(|l| !l.is_empty()) {
        let mut rest = line;
        while rest.len() > max {
            let mut cut = max;
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
            if let Some(sp) = rest[..cut].rfind(' ').filter(|&i| i > max / 2) {
                cut = sp;
            }
            out.push(rest[..cut].to_string());
            rest = rest[cut..].trim_start_matches(' ');
        }
        if !rest.is_empty() {
            out.push(rest.to_string());
        }
    }
    out
}
