//! When a social agent is woken and how much it may say. No I/O: time and
//! randomness are passed in.
//!
//! Messages collect per channel and go out together. Nobody is ever muted.
//! What ends a loop with an unmarked bot is that replies run out, after which
//! the bot has nothing left to answer.

use crate::config::{Config, Social as Settings};
use crate::gate::ChatMessage;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// A message to the agent waits only long enough to catch the rest of a burst.
const DIRECT_LULL: Duration = Duration::from_secs(1);
const DIRECT_MAX: Duration = Duration::from_secs(3);
/// Window for both reply budgets.
const BUDGET_WINDOW: Duration = Duration::from_secs(600);
/// Replies to one sender's addressed messages per window. Past it that sender
/// is treated as if they had not named the agent.
const REPLIES_PER_SENDER: usize = 40;
const OPENER_SENDS: usize = 2;
const OPENER_WINDOW: Duration = Duration::from_secs(300);
/// Most messages held for one channel.
const HELD: usize = 100;

/// Something that starts a turn for the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Wake {
    /// One message on its own, for the policies other than social.
    Message(ChatMessage),
    /// What was said in one channel since the last delivery.
    Batch {
        channel: String,
        messages: Vec<ChatMessage>,
    },
    /// The server offers a chance to start a conversation.
    Opener { channel: String },
}

impl Wake {
    pub fn channel(&self) -> &str {
        match self {
            Wake::Message(m) => &m.channel,
            Wake::Batch { channel, .. } | Wake::Opener { channel } => channel,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Clock {
    pub now: Instant,
    /// Local time of day in minutes, for quiet hours.
    pub minute: u16,
}

#[derive(Default)]
struct Grant {
    left: usize,
    until: Option<Instant>,
}

impl Grant {
    fn new(left: usize, until: Instant) -> Self {
        Grant {
            left,
            until: Some(until),
        }
    }

    fn open(&self, now: Instant) -> bool {
        self.left > 0 && self.until.is_some_and(|t| t > now)
    }
}

#[derive(Default)]
struct Room {
    held: Vec<ChatMessage>,
    /// Arrival of the first and last held message. Unset when nothing held
    /// should cause a delivery.
    first: Option<Instant>,
    last: Option<Instant>,
    /// Arrival of the first held message that was for the agent.
    direct: Option<Instant>,
    /// Who sent those.
    askers: Vec<String>,

    direct_grant: Grant,
    /// Whom the direct grant answers.
    answering: Vec<String>,
    ambient_grant: Grant,
    opener_grant: Grant,
    /// Sends that answered nobody in particular.
    ambient_sent: VecDeque<Instant>,

    active: Option<Instant>,
    next_opener: Option<Instant>,
    /// An opener was offered and no person has spoken since.
    unanswered: bool,
}

#[derive(Default)]
struct Sender {
    prompt: VecDeque<Instant>,
    answered: VecDeque<Instant>,
}

pub struct Social {
    cfg: Settings,
    wakes_per_sender: usize,
    replies: usize,
    reply_window: Duration,
    rooms: Vec<(String, Room)>,
    senders: HashMap<String, Sender>,
    openers: VecDeque<Instant>,
}

fn expire(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while q.front().is_some_and(|t| now - *t >= window) {
        q.pop_front();
    }
}

fn between(from: Duration, to: Duration, roll: &mut dyn FnMut() -> f64) -> Duration {
    from + to.saturating_sub(from).mul_f64(roll().clamp(0.0, 1.0))
}

impl Social {
    pub fn new(cfg: &Config) -> Self {
        Social {
            cfg: cfg.social.clone(),
            wakes_per_sender: cfg.limits.wakes_per_sender,
            replies: cfg.limits.replies_per_message,
            reply_window: Duration::from_secs(cfg.limits.reply_window_seconds),
            rooms: cfg
                .channels
                .iter()
                .map(|c| (c.clone(), Room::default()))
                .collect(),
            senders: HashMap::new(),
            openers: VecDeque::new(),
        }
    }

    /// `channel` is always the configured spelling.
    fn room(&mut self, channel: &str) -> Option<&mut Room> {
        self.rooms
            .iter_mut()
            .find(|(c, _)| c == channel)
            .map(|(_, r)| r)
    }

    /// Something happened in the channel, so it is not quiet.
    pub fn touch(&mut self, channel: &str, now: Instant) {
        if let Some(r) = self.room(channel) {
            r.active = Some(now);
        }
    }

    /// Hold a message from an accepted sender. `who` identifies the sender.
    pub fn hear(&mut self, m: ChatMessage, who: &str, now: Instant) {
        let waiting = self
            .rooms
            .iter()
            .any(|(c, r)| *c == m.channel && r.askers.iter().any(|a| a == who));
        let direct = m.addressed && (waiting || self.prompt(who, now));
        let Some(r) = self.room(&m.channel) else {
            return;
        };
        r.active = Some(now);
        r.unanswered = false;
        r.first.get_or_insert(now);
        r.last = Some(now);
        if direct {
            r.direct.get_or_insert(now);
            if !waiting {
                r.askers.push(who.to_string());
            }
        }
        r.held.push(m);
        if r.held.len() > HELD {
            r.held.remove(0);
        }
    }

    /// Whether an addressed message from this sender still gets the prompt
    /// path. If so, it is counted.
    fn prompt(&mut self, who: &str, now: Instant) -> bool {
        self.senders.retain(|_, s| {
            expire(&mut s.prompt, now, MINUTE);
            expire(&mut s.answered, now, BUDGET_WINDOW);
            !s.prompt.is_empty() || !s.answered.is_empty()
        });
        let s = self.senders.entry(who.to_string()).or_default();
        if s.prompt.len() >= self.wakes_per_sender || s.answered.len() >= REPLIES_PER_SENDER {
            return false;
        }
        s.prompt.push_back(now);
        true
    }

    /// Deliveries and openers that are due. `present` says whether anyone is
    /// around in a channel to talk to.
    pub fn tick(
        &mut self,
        clock: Clock,
        present: &dyn Fn(&str) -> bool,
        roll: &mut dyn FnMut() -> f64,
    ) -> Vec<Wake> {
        let mut out = Vec::new();
        for i in 0..self.rooms.len() {
            out.extend(self.deliver(i, clock.now));
            out.extend(self.open(i, clock, present, roll));
        }
        out
    }

    fn deliver(&mut self, i: usize, now: Instant) -> Option<Wake> {
        let (channel, r) = &mut self.rooms[i];
        let (first, last) = (r.first?, r.last?);
        let due = |since: Instant, lull: Duration, max: Duration| {
            now - last >= lull || now - since >= max
        };
        let direct = r
            .direct
            .is_some_and(|since| due(since, DIRECT_LULL, DIRECT_MAX));
        let ambient = due(
            first,
            Duration::from_secs(self.cfg.lull_seconds),
            Duration::from_secs(self.cfg.max_wait_seconds),
        );
        if !direct && !ambient {
            return None;
        }
        r.first = None;
        let grant = Grant::new(self.replies, now + self.reply_window);
        if r.direct.take().is_some() {
            r.direct_grant = grant;
            r.answering = std::mem::take(&mut r.askers);
        } else {
            expire(&mut r.ambient_sent, now, BUDGET_WINDOW);
            if r.ambient_sent.len() >= self.cfg.unaddressed_replies {
                // Waking it would only invite an answer it may not give. The
                // messages stay as context for whatever is said next.
                return None;
            }
            r.ambient_grant = grant;
        }
        Some(Wake::Batch {
            channel: channel.clone(),
            messages: std::mem::take(&mut r.held),
        })
    }

    fn open(
        &mut self,
        i: usize,
        clock: Clock,
        present: &dyn Fn(&str) -> bool,
        roll: &mut dyn FnMut() -> f64,
    ) -> Option<Wake> {
        if !self.cfg.openers {
            return None;
        }
        let now = clock.now;
        let minutes = |m: u64| MINUTE * m as u32;
        let (min, max) = (
            minutes(self.cfg.opener_min_minutes),
            minutes(self.cfg.opener_max_minutes),
        );
        expire(&mut self.openers, now, DAY);
        let (channel, r) = &mut self.rooms[i];
        // Nothing is known about the time before the start, so count from there.
        let active = *r.active.get_or_insert(now);
        let next = *r
            .next_opener
            .get_or_insert_with(|| now + between(min, max, roll));
        if now < next {
            return None;
        }
        let fits = !r.unanswered
            && r.first.is_none()
            && now - active >= minutes(self.cfg.opener_quiet_minutes)
            && !self.cfg.quiet_hours.contains(clock.minute)
            && self.openers.len() < self.cfg.openers_per_day
            && present(channel);
        if !fits {
            // A random retry, so the end of quiet hours or of a quiet spell
            // does not set one off to the minute.
            r.next_opener = Some(now + between(MINUTE, min, roll));
            return None;
        }
        r.next_opener = Some(now + between(min, max, roll));
        r.unanswered = true;
        r.opener_grant = Grant::new(OPENER_SENDS, now + OPENER_WINDOW);
        self.openers.push_back(now);
        Some(Wake::Opener {
            channel: channel.clone(),
        })
    }

    /// Whether an opener offered earlier can still be used.
    pub fn opener_open(&self, channel: &str, now: Instant) -> bool {
        self.rooms
            .iter()
            .any(|(c, r)| c == channel && r.unanswered && r.opener_grant.open(now))
    }

    /// Take one send from whatever allows it. False when nothing does.
    pub fn spend(&mut self, channel: &str, now: Instant) -> bool {
        let budget = self.cfg.unaddressed_replies;
        let Some(i) = self.rooms.iter().position(|(c, _)| c == channel) else {
            return false;
        };
        let r = &mut self.rooms[i].1;
        expire(&mut r.ambient_sent, now, BUDGET_WINDOW);
        // What is left of the last grant does not outlast the sender's budget.
        let owed = r.answering.iter().any(|who| {
            self.senders.get_mut(who).is_none_or(|s| {
                expire(&mut s.answered, now, BUDGET_WINDOW);
                s.answered.len() < REPLIES_PER_SENDER
            })
        });
        if owed && r.direct_grant.open(now) {
            r.direct_grant.left -= 1;
            for who in &r.answering {
                let s = self.senders.entry(who.clone()).or_default();
                s.answered.push_back(now);
            }
        } else if r.ambient_grant.open(now) && r.ambient_sent.len() < budget {
            r.ambient_grant.left -= 1;
            r.ambient_sent.push_back(now);
        } else if r.opener_grant.open(now) {
            r.opener_grant.left -= 1;
        } else {
            return false;
        }
        r.active = Some(now);
        true
    }
}
