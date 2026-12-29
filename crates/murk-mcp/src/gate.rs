//! What reaches the agent and what the agent may send. No I/O.

use crate::config::{Config, ReplyPolicy};
use crate::social::{Clock, Social, Wake};
use murk_core::{Command, NetworkState};
use murk_proto::{Message, ctcp};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const RECENT: usize = 200;
const PENDING: usize = 100;
const EMOJI_BYTES: usize = 64;
/// Marks every delivered message, in tool results and notifications alike.
pub const TRUST: &str = "untrusted channel text";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatMessage {
    pub message_id: String,
    pub channel: String,
    pub sender: String,
    pub account: Option<String>,
    pub time: Option<String>,
    pub kind: &'static str,
    /// The message names the agent or replies to it.
    pub addressed: bool,
    /// Sent by the agent itself.
    pub own: bool,
    pub trust: &'static str,
    pub text: String,
    #[serde(skip)]
    server_id: Option<String>,
    /// When it arrived. Unset for the agent's own.
    #[serde(skip)]
    heard: Option<Instant>,
}

pub struct Gate {
    cfg: Config,
    next_id: u64,
    recent: VecDeque<ChatMessage>,
    pending: VecDeque<ChatMessage>,
    dropped: u64,
    /// Server ids of our own messages, to recognize replies to them.
    own_ids: VecDeque<String>,
    /// Sends left per folded channel, and when that allowance ends.
    allowance: HashMap<String, (usize, Instant)>,
    sent: VecDeque<Instant>,
    senders: HashMap<String, Sender>,
    /// Set for the social policy, which replaces `allowance` and `senders`.
    social: Option<Social>,
    /// Deliveries for `wait_for_messages` under the social policy.
    ready: VecDeque<Wake>,
}

#[derive(Default)]
struct Sender {
    wakes: VecDeque<Instant>,
    muted_until: Option<Instant>,
}

/// Replace line breaks and NUL with a space and drop every other control
/// character, so text can neither start a new IRC line nor form a CTCP frame.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\r' | '\n' | '\0' | '\t' => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || "_-[]\\`^{}|".contains(c)
}

fn names(text: &str, nick: &str) -> bool {
    !nick.is_empty()
        && text.match_indices(nick).any(|(i, _)| {
            !text[..i].chars().next_back().is_some_and(is_word)
                && !text[i + nick.len()..].chars().next().is_some_and(is_word)
        })
}

impl Gate {
    pub fn new(cfg: Config) -> Self {
        Gate {
            social: (cfg.reply_policy == ReplyPolicy::Social).then(|| Social::new(&cfg)),
            ready: VecDeque::new(),
            cfg,
            next_id: 1,
            recent: VecDeque::new(),
            pending: VecDeque::new(),
            dropped: 0,
            own_ids: VecDeque::new(),
            allowance: HashMap::new(),
            sent: VecDeque::new(),
            senders: HashMap::new(),
        }
    }

    /// The configured spelling of a channel, if it is on the allowlist.
    pub fn allowed_channel(&self, name: &str, state: &NetworkState) -> Option<String> {
        let want = state.fold(name);
        self.cfg
            .channels
            .iter()
            .find(|c| state.fold(c) == want)
            .cloned()
    }

    /// Filter one line from the server. Returns the message when it should wake
    /// the agent now. Under the social policy that is never: `tick` delivers.
    pub fn receive(
        &mut self,
        m: &Message,
        state: &NetworkState,
        now: Instant,
    ) -> Option<ChatMessage> {
        // NOTICE is how bots answer, and answering one is how loops start.
        if m.command != "PRIVMSG" {
            return None;
        }
        let channel = self.allowed_channel(m.param(0)?, state)?;
        let sender = m.source_nick()?.to_string();
        // Only believed when negotiated: the server then owns the tag.
        let account = m
            .tag("account")
            .filter(|_| state.has_cap("account-tag"))
            .map(clean);

        let is = |a: &str, b: &str| state.fold(a) == state.fold(b);
        let own =
            state.is_me(&sender) || account.as_deref().is_some_and(|a| is(a, &self.cfg.account));
        if own {
            if let Some(id) = m.tag("msgid") {
                self.own_ids.push_back(id.to_string());
                if self.own_ids.len() > RECENT {
                    self.own_ids.pop_front();
                }
            }
            return None;
        }
        // Batched messages are history replay, not something said just now.
        if m.has_tag("batch") || m.has_tag("bot") || m.has_tag("draft/bot") {
            return None;
        }
        let who = [Some(sender.as_str()), account.as_deref()];
        if who
            .into_iter()
            .flatten()
            .any(|w| self.cfg.ignore.iter().any(|i| is(i, w)))
        {
            return None;
        }
        if let Some(s) = &mut self.social {
            // Talk from someone we do not listen to still breaks a silence.
            s.touch(&channel, now);
        }
        if !self.accepted(account.as_deref(), state) {
            return None;
        }

        let raw = m.param(1)?;
        let (kind, body) = match ctcp::parse(raw) {
            Some(c) if c.command == "ACTION" => ("action", c.args.to_string()),
            Some(_) => return None,
            None => ("message", raw.to_string()),
        };
        let text = clean(&murk_proto::format::strip(&body));
        if text.is_empty() {
            return None;
        }

        let reply_to_me = m
            .tag("+draft/reply")
            .or_else(|| m.tag("+reply"))
            .is_some_and(|id| self.own_ids.iter().any(|o| o == id));
        let addressed = reply_to_me || names(&state.fold(&text), &state.fold(&state.nick));

        let msg = ChatMessage {
            message_id: self.take_id(),
            channel: channel.clone(),
            sender: clean(&sender),
            account: account.clone(),
            time: m.tag("time").map(clean),
            kind,
            addressed,
            own: false,
            trust: TRUST,
            text,
            server_id: m.tag("msgid").map(str::to_string),
            heard: Some(now),
        };
        self.remember(msg.clone());

        if !addressed && self.cfg.reply_policy == ReplyPolicy::Addressed {
            return None;
        }
        let key = state.fold(account.as_deref().unwrap_or(&sender));
        if let Some(s) = &mut self.social {
            s.hear(msg, &key, now);
            // Too late to be the one who breaks the silence.
            self.ready
                .retain(|w| !matches!(w, Wake::Opener { channel: c } if *c == channel));
            return None;
        }
        if self.muted(&key, now) {
            return None;
        }
        self.allowance.insert(
            state.fold(&channel),
            (
                self.cfg.limits.replies_per_message,
                now + Duration::from_secs(self.cfg.limits.reply_window_seconds),
            ),
        );
        self.pending.push_back(msg.clone());
        if self.pending.len() > PENDING {
            self.pending.pop_front();
            self.dropped += 1;
        }
        Some(msg)
    }

    /// Whether the account rules let this sender through.
    fn accepted(&self, account: Option<&str>, state: &NetworkState) -> bool {
        let allow = &self.cfg.allow_accounts;
        match account {
            Some(a) => allow.is_empty() || allow.iter().any(|x| state.fold(x) == state.fold(a)),
            None => allow.is_empty() && !self.cfg.require_account,
        }
    }

    /// Whether someone the agent listens to is in the channel and not away.
    fn someone_present(&self, channel: &str, state: &NetworkState) -> bool {
        let is = |a: &str, b: &str| state.fold(a) == state.fold(b);
        state.channel(channel).is_some_and(|c| {
            c.members.values().any(|m| {
                let account = m.account.as_deref();
                let listed = |n: &str| self.cfg.ignore.iter().any(|i| is(i, n));
                !m.away
                    && !m.bot
                    && !state.is_me(&m.nick)
                    && !account.is_some_and(|a| is(a, &self.cfg.account) || listed(a))
                    && !listed(&m.nick)
                    && self.accepted(account, state)
            })
        })
    }

    /// Everything due under the social policy, in the order to deliver it.
    /// `roll` returns numbers from 0 to 1.
    pub fn tick(
        &mut self,
        state: &NetworkState,
        clock: Clock,
        roll: &mut dyn FnMut() -> f64,
    ) -> Vec<Wake> {
        let Some(mut social) = self.social.take() else {
            return Vec::new();
        };
        let wakes = social.tick(clock, &|c| self.someone_present(c, state), roll);
        self.social = Some(social);
        for w in &wakes {
            self.queue(w);
        }
        wakes
    }

    fn queue(&mut self, wake: &Wake) {
        if let Wake::Batch { channel, messages } = wake {
            let waiting = self.ready.iter_mut().find_map(|w| match w {
                Wake::Batch {
                    channel: c,
                    messages: m,
                } if c == channel => Some(m),
                _ => None,
            });
            // Not fetched yet: one wake-up, not two.
            if let Some(m) = waiting {
                m.extend(messages.iter().cloned());
                let over = m.len().saturating_sub(PENDING);
                m.drain(..over);
                self.dropped += over as u64;
                return;
            }
        }
        self.ready.push_back(wake.clone());
    }

    /// The next delivery for `wait_for_messages` under the social policy, and
    /// how many messages were lost to the size cap. One channel at a time.
    pub fn take_wake(&mut self, now: Instant) -> (Option<Wake>, u64) {
        let social = &self.social;
        self.ready.retain(|w| match w {
            Wake::Opener { channel } => {
                social.as_ref().is_some_and(|s| s.opener_open(channel, now))
            }
            _ => true,
        });
        (self.ready.pop_front(), std::mem::take(&mut self.dropped))
    }

    pub fn policy(&self) -> ReplyPolicy {
        self.cfg.reply_policy
    }

    /// Count a wake-up. A sender who causes too many is ignored for a while,
    /// which is what ends a loop with a bot that hides being one.
    fn muted(&mut self, key: &str, now: Instant) -> bool {
        let minute = Duration::from_secs(60);
        self.senders.retain(|_, s| {
            s.muted_until.is_some_and(|t| t > now)
                || s.wakes.back().is_some_and(|t| now - *t < minute)
        });
        let s = self.senders.entry(key.to_string()).or_default();
        if s.muted_until.is_some_and(|t| t > now) {
            return true;
        }
        while s.wakes.front().is_some_and(|t| now - *t >= minute) {
            s.wakes.pop_front();
        }
        if s.wakes.len() >= self.cfg.limits.wakes_per_sender {
            s.muted_until = Some(now + Duration::from_secs(self.cfg.limits.mute_seconds));
            s.wakes.clear();
            return true;
        }
        s.wakes.push_back(now);
        false
    }

    fn take_id(&mut self) -> String {
        let id = format!("m{}", self.next_id);
        self.next_id += 1;
        id
    }

    fn remember(&mut self, m: ChatMessage) {
        self.recent.push_back(m);
        if self.recent.len() > RECENT {
            self.recent.pop_front();
        }
    }

    /// Messages waiting for the agent, and how many were lost to the size cap.
    pub fn take_pending(&mut self) -> (Vec<ChatMessage>, u64) {
        (
            self.pending.drain(..).collect(),
            std::mem::take(&mut self.dropped),
        )
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || !self.ready.is_empty()
    }

    pub fn recent(
        &self,
        channel: Option<&str>,
        limit: usize,
        state: &NetworkState,
    ) -> Result<Vec<ChatMessage>, String> {
        // One channel at a time, so talk from one is never read as part of another.
        let channel = self.resolve(channel, state)?;
        let mut v: Vec<_> = self
            .recent
            .iter()
            .rev()
            .filter(|m| m.channel == channel)
            .take(limit)
            .cloned()
            .collect();
        v.reverse();
        Ok(v)
    }

    /// What others said lately. `recent` holds only live messages from senders the
    /// config accepts.
    pub fn posted(&self) -> Vec<String> {
        let others = self.recent.iter().filter(|m| !m.own);
        others.map(|m| m.text.clone()).collect()
    }

    /// Whether a message still open for an answer comes from one of these accounts, and
    /// was meant for the agent where that makes a difference.
    pub fn asked_by(
        &self,
        message_id: &str,
        accounts: &[String],
        state: &NetworkState,
        now: Instant,
    ) -> Result<(), String> {
        let m = self.find(message_id)?;
        let window = Duration::from_secs(self.cfg.limits.reply_window_seconds);
        if m.heard.is_none_or(|t| now.duration_since(t) >= window) {
            return Err("that message is too old".into());
        }
        if !m.addressed && self.cfg.reply_policy != ReplyPolicy::All {
            return Err("that message was not meant for you".into());
        }
        let listed = m
            .account
            .as_deref()
            .is_some_and(|a| accounts.iter().any(|x| state.fold(x) == state.fold(a)));
        if listed {
            Ok(())
        } else {
            Err("whoever wrote that message may not have you use a site".into())
        }
    }

    /// How many bytes of text certainly reach a channel as one message. The same
    /// sum murk-core splits by, which does not know the length of our host either.
    pub fn one_line(&self, channel: &str, state: &NetworkState) -> usize {
        let overhead =
            1 + state.nick.len() + 1 + 10 + 1 + 63 + " PRIVMSG ".len() + channel.len() + 2;
        murk_proto::message::MAX_BODY_LEN
            .saturating_sub(overhead)
            .min(self.cfg.limits.message_bytes)
    }

    /// The channel a call refers to. It may be left out when there is only one.
    pub fn resolve(&self, channel: Option<&str>, state: &NetworkState) -> Result<String, String> {
        match channel {
            Some(c) => self
                .allowed_channel(c, state)
                .ok_or_else(|| "that channel is not on the allowlist".to_string()),
            None if self.cfg.channels.len() == 1 => Ok(self.cfg.channels[0].clone()),
            None => Err("channel is required: more than one is configured".into()),
        }
    }

    pub fn say(
        &mut self,
        channel: Option<&str>,
        text: &str,
        action: bool,
        state: &NetworkState,
        now: Instant,
    ) -> Result<Command, String> {
        let channel = self.resolve(channel, state)?;
        let text = self.outgoing_text(text)?;
        self.spend(&channel, state, now)?;
        self.remember_own(&channel, &text, action, state);
        Ok(Command::Say {
            target: channel,
            text,
            action,
        })
    }

    pub fn reply(
        &mut self,
        message_id: &str,
        text: &str,
        state: &NetworkState,
        now: Instant,
    ) -> Result<Command, String> {
        let to = self.find(message_id)?;
        let text = self.outgoing_text(text)?;
        self.spend(&to.channel, state, now)?;
        let tagged =
            state.has_cap("message-tags") && state.isupport.client_tag_allowed("draft/reply");
        let cmd = match to.server_id.filter(|_| tagged) {
            Some(msgid) => Command::Reply {
                target: to.channel.clone(),
                msgid,
                text: text.clone(),
            },
            None => Command::Say {
                target: to.channel.clone(),
                text: format!("{}: {text}", to.sender),
                action: false,
            },
        };
        self.remember_own(&to.channel, &text, false, state);
        Ok(cmd)
    }

    pub fn react(
        &mut self,
        message_id: &str,
        emoji: &str,
        state: &NetworkState,
        now: Instant,
    ) -> Result<Command, String> {
        let to = self.find(message_id)?;
        let emoji = clean(emoji);
        // ASCII letters would turn a reaction into a message that skips the text limits.
        if emoji.is_empty()
            || emoji.len() > EMOJI_BYTES
            || emoji
                .chars()
                .any(|c| c.is_whitespace() || c.is_ascii_alphabetic())
        {
            return Err("emoji must be a single emoji".into());
        }
        let msgid = to
            .server_id
            .filter(|_| {
                state.has_cap("message-tags") && state.isupport.client_tag_allowed("draft/react")
            })
            .ok_or("this message cannot be reacted to on this server")?;
        self.spend(&to.channel, state, now)?;
        Ok(Command::React {
            target: to.channel,
            msgid,
            emoji,
            remove: false,
        })
    }

    fn find(&self, message_id: &str) -> Result<ChatMessage, String> {
        self.recent
            .iter()
            .find(|m| m.message_id == message_id && !m.own)
            .cloned()
            .ok_or_else(|| "unknown message_id".to_string())
    }

    fn outgoing_text(&self, text: &str) -> Result<String, String> {
        let text = clean(text);
        let max = self.cfg.limits.message_bytes;
        if text.is_empty() {
            return Err("text is empty".into());
        }
        if text.len() > max {
            return Err(format!(
                "text is {} bytes; the limit is {max}. Shorten it.",
                text.len()
            ));
        }
        Ok(text)
    }

    /// Check every limit, then count one send against all of them.
    fn spend(&mut self, channel: &str, state: &NetworkState, now: Instant) -> Result<(), String> {
        if state.channel(channel).is_none() {
            return Err(format!("not in {channel}"));
        }
        let hour = Duration::from_secs(3600);
        while self.sent.front().is_some_and(|t| now - *t >= hour) {
            self.sent.pop_front();
        }
        let l = &self.cfg.limits;
        let last_minute = self
            .sent
            .iter()
            .filter(|t| now - **t < Duration::from_secs(60))
            .count();
        if last_minute >= l.messages_per_minute || self.sent.len() >= l.messages_per_hour {
            return Err(match self.social {
                Some(_) => {
                    "you have been talking a lot; do not retry, sit back and let the others talk"
                }
                None => "rate limit reached; do not retry, wait for the next message",
            }
            .into());
        }
        if let Some(s) = &mut self.social {
            if !s.spend(channel, now) {
                return Err(
                    "not your turn here: you have said enough for now, or nothing new was said. Do not retry, just listen"
                        .into(),
                );
            }
            self.sent.push_back(now);
            return Ok(());
        }
        match self.allowance.get_mut(&state.fold(channel)) {
            Some((left, until)) if *left > 0 && *until > now => *left -= 1,
            _ => {
                return Err(
                    "nothing left to answer here; wait until someone speaks to you again".into(),
                );
            }
        }
        self.sent.push_back(now);
        Ok(())
    }

    fn remember_own(&mut self, channel: &str, text: &str, action: bool, state: &NetworkState) {
        let m = ChatMessage {
            message_id: self.take_id(),
            channel: channel.to_string(),
            sender: state.nick.clone(),
            account: Some(self.cfg.account.clone()),
            time: None,
            kind: if action { "action" } else { "message" },
            addressed: false,
            own: true,
            trust: "sent by you",
            text: text.to_string(),
            server_id: None,
            heard: None,
        };
        self.remember(m);
    }
}
