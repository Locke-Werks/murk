//! Messages typed without a connection. They wait here and go out after the
//! reconnect, unless that takes so long that they would arrive out of nowhere.

use super::App;
use super::catchup::is_channel;
use super::echo::Awaited;
use murk_core::{Command, LineKind, NetworkId, Refusal};
use murk_store::Unsent;
use std::borrow::Cow;
use std::time::{Duration, SystemTime};

/// How many sent messages are remembered to tell what became of them.
const REMEMBERED: usize = 200;
/// A refusal that does not say which message it means is about one sent just now.
const JUST_NOW: Duration = Duration::from_secs(30);
/// The refusals for the lines of one message come this close together. After that, one
/// is about something else.
const TOGETHER: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub id: u64,
    pub network: NetworkId,
    pub target: String,
    pub text: String,
    /// Typed with `/me`.
    pub action: bool,
    /// msgid of the message this answers.
    pub reply_to: Option<String>,
    /// When it was typed.
    pub time: SystemTime,
    /// Waited too long, was refused or is in doubt. It is only sent by
    /// `App::send_queued`.
    pub expired: bool,
    /// The connection or the program ended while it was on its way, so it may have
    /// arrived. Without this an expired message was certainly not delivered.
    pub in_doubt: bool,
    /// Why it was not sent: the server refused it, or the channel it is for. In the
    /// second case it still goes out by itself once we are in the channel.
    pub refused: Option<Refusal>,
    /// It is for a service of the network and may hold a password. Such a message is
    /// not kept in the log, and once it could not go out only `App::send_queued` sends
    /// it.
    pub private: bool,
    /// Its row in the log, with `Options::keep_unsent`.
    stored: Option<i64>,
    /// Its place among the waiting ones, the id of what was typed.
    order: u64,
    /// Typed before the program was last started.
    earlier: bool,
}

/// What became of a message sent with `App::send_tracked`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// In `App::outbox`, or waiting for its turn on the way out.
    Waiting,
    /// On its way. It stays so on servers that neither confirm nor repeat messages.
    Sent,
    /// The server passed it on.
    Confirmed { msgid: Option<String> },
    /// It is in `App::outbox` again, with the reason.
    Refused(Refusal),
}

#[derive(Debug)]
pub(super) struct Sent {
    message: Queued,
    /// The server will say whether it got it.
    pub(super) confirms: bool,
    /// The engine has handed it to the system. Until then it waits for its turn.
    pub(super) written: bool,
    /// What the server has not repeated yet, if it repeats messages. Until then the
    /// message is not in the log.
    pub(super) echo: Option<Awaited>,
    /// msgid of the last line that was recognised as one of this message.
    pub(super) repeated: Option<String>,
    /// The label or `send_tracked` tells whose answer a refusal is.
    tracked: bool,
    /// Calls of `App::tick` it has waited through.
    ticks: u8,
    at: SystemTime,
    pub(super) delivery: Delivery,
    /// How many lines it was sent as. Each of them may be refused.
    lines: u32,
}

/// Refusals still to come for the other lines of a message that is back already.
#[derive(Debug)]
pub(super) struct MoreRefusals {
    network: NetworkId,
    target: String,
    id: u64,
    /// How many came.
    had: u32,
    /// Once all of it is written: how many lines it was, and when that was known.
    /// Until then no later message can have been refused.
    lines: Option<(u32, SystemTime)>,
}

impl MoreRefusals {
    fn open(&self) -> bool {
        self.lines
            .is_none_or(|(n, at)| self.had < n && at.elapsed().is_ok_and(|d| d < TOGETHER))
    }
}

impl Sent {
    pub(super) fn is_for(&self, network: NetworkId) -> bool {
        self.message.network == network
    }

    /// Its lines are in the log, or never will be. Returns the row that kept it.
    pub(super) fn settle(&mut self) -> Option<i64> {
        self.echo = None;
        if self.delivery == Delivery::Sent {
            let msgid = self.repeated.clone();
            self.delivery = Delivery::Confirmed { msgid };
        }
        self.message.stored.take()
    }

    /// Whether it may have arrived or not, should the connection end now.
    fn is_open(&self) -> bool {
        self.echo.is_some() && self.delivery == Delivery::Sent
    }
}

fn label(id: u64) -> String {
    format!("out{id}")
}

/// The services networks commonly have, in lower case.
const SERVICES: [&str; 18] = [
    "authserv",
    "botserv",
    "chanserv",
    "groupserv",
    "helpserv",
    "hostserv",
    "l",
    "memoserv",
    "nickserv",
    "operserv",
    "passserv",
    "q",
    "regserv",
    "saslserv",
    "spamserv",
    "userserv",
    "w",
    "x",
];
/// What services take besides the words `mentions_login` knows.
const SHORT_LOGINS: [&str; 7] = [
    "drop",
    "group",
    "id",
    "resetpass",
    "setpass",
    "sidentify",
    "sregister",
];

/// What `/ctcp` sends is framed in characters that cannot be shown.
fn readable(text: &str) -> Cow<'_, str> {
    match murk_proto::ctcp::parse(text) {
        Some(c) => format!("CTCP {} {}", c.command, c.args)
            .trim_end()
            .to_string()
            .into(),
        None => text.into(),
    }
}

/// Whether a host is one networks give to their services.
fn service_host(host: &str) -> bool {
    let host = host.rsplit('@').next().unwrap_or(host);
    host.split(['.', '/'])
        .any(|part| part.eq_ignore_ascii_case("services"))
}

impl App {
    /// Whether this is for a service and may hold a password.
    pub(super) fn is_private(&self, network: NetworkId, target: &str, text: &str) -> bool {
        let login = murk_config::mentions_login(text)
            || text
                .split_whitespace()
                .next()
                .is_some_and(|w| SHORT_LOGINS.iter().any(|s| w.eq_ignore_ascii_case(s)));
        if !login || is_channel(target) {
            return false;
        }
        // Also written as Q@CServe.example.
        let (name, host) = target.split_once('@').unwrap_or((target, ""));
        let known = SERVICES.contains(&name.to_lowercase().as_str()) || service_host(host);
        known
            || self.find(network, Some(target)).is_some_and(|i| {
                let theirs = |l: &&murk_core::Line| {
                    let from = l.sender.as_deref().unwrap_or_default();
                    from.eq_ignore_ascii_case(target) && l.sender_host.is_some()
                };
                let last = self.buffers[i].lines.iter().rev().find(theirs);
                last.is_some_and(|l| service_host(l.sender_host.as_deref().unwrap_or_default()))
            })
    }

    /// Whether a command, typed without its `/`, may carry a password: to a service, by
    /// one of the many ways there are, or to the server.
    pub(super) fn is_login(&self, network: NetworkId, cmd: &str, args: &str) -> bool {
        let args = args.trim();
        let (first, rest) = args.split_once(' ').unwrap_or((args, ""));
        let rest = rest.trim_start().trim_start_matches(':');
        match cmd {
            "oper" | "pass" | "identify" | "authenticate" => !args.is_empty(),
            "quote" | "raw" => self.is_login(network, &first.to_lowercase(), rest),
            // The usual short forms of NickServ and its like.
            "ns" | "cs" | "ms" | "os" | "hs" | "bs" => self.is_private(network, "nickserv", args),
            _ => self.is_private(network, cmd, args) || self.is_private(network, first, rest),
        }
    }

    /// A private message that did not go out. Front ends that show the outbox offer it
    /// there; for the others it is gone.
    fn park(&mut self, mut q: Queued) {
        let text = format!(
            "The message to {} was not sent and has to be typed again. It may hold a password, so it is not repeated here.",
            q.target
        );
        self.note(q.network, &q.target.clone(), &text);
        if self.options.quiet_outbox {
            q.expired = true;
            self.put_back(q);
        }
    }

    /// Send what the user typed, or keep it while that is not possible. What a
    /// script sends is not kept: a timer would fill the queue.
    pub(super) fn say(
        &mut self,
        network: NetworkId,
        target: String,
        text: String,
        action: bool,
        reply_to: Option<String>,
    ) {
        let track = self.options.quiet_outbox && !self.running_script;
        self.new_message(network, target, text, action, reply_to, track);
    }

    fn new_message(
        &mut self,
        network: NetworkId,
        target: String,
        text: String,
        action: bool,
        reply_to: Option<String>,
        track: bool,
    ) -> u64 {
        self.next_queued += 1;
        let id = self.next_queued;
        let private = !self.running_script && self.is_private(network, &target, &text);
        let message = Queued {
            private,
            id,
            network,
            target,
            text,
            action,
            reply_to,
            time: SystemTime::now(),
            expired: false,
            in_doubt: false,
            refused: None,
            stored: None,
            order: id,
            earlier: false,
        };
        self.dispatch(message, track);
        id
    }

    /// Send a message to buffer `idx` as it is, without looking for commands in it,
    /// and follow it by the id this returns, see `App::delivery`.
    pub fn send_tracked(&mut self, idx: usize, text: &str) -> Option<u64> {
        let b = self.buffers.get_mut(idx)?;
        let (network, target) = (b.network, b.name.clone()?);
        let reply_to = b.reply.take().map(|r| r.msgid);
        Some(self.new_message(network, target, text.to_string(), false, reply_to, true))
    }

    /// What became of a message, while it is remembered.
    pub fn delivery(&self, id: u64) -> Option<Delivery> {
        if let Some(q) = self.outbox.iter().find(|q| q.id == id) {
            return Some(match &q.refused {
                Some(r) if q.expired => Delivery::Refused(r.clone()),
                _ => Delivery::Waiting,
            });
        }
        let sent = self.sent.iter().find(|s| s.message.id == id)?;
        Some(match sent.delivery {
            Delivery::Sent if !sent.written => Delivery::Waiting,
            ref d => d.clone(),
        })
    }

    fn dispatch(&mut self, q: Queued, track: bool) {
        let (network, target) = (q.network, q.target.clone());
        let up = self.registered(network) && !self.visiting(network);
        let behind_others = self
            .outbox
            .iter()
            .any(|o| !o.expired && o.network == network && o.target.eq_ignore_ascii_case(&target));
        if q.private {
            if up {
                return self.transmit(q, track);
            }
            self.park(q);
            self.engine.retry(network);
            return;
        }
        let outside = self.options.quiet_outbox && self.waits_for_join(network, &target);
        if self.running_script || (up && !behind_others && !outside) {
            return self.transmit(q, track);
        }
        if !self.options.quiet_outbox {
            let when = if up {
                format!("once {target} is joined")
            } else {
                "after reconnecting".to_string()
            };
            self.info(&format!("This will be sent {when}: {}", readable(&q.text)));
        }
        self.enqueue(q);
        self.engine.retry(network);
    }

    /// Whether we were in this channel and are not back in it yet.
    fn waits_for_join(&self, network: NetworkId, target: &str) -> bool {
        self.find(network, Some(target))
            .is_some_and(|i| self.buffers[i].was_joined && !self.buffers[i].joined)
    }

    fn enqueue(&mut self, mut q: Queued) {
        if self.options.keep_unsent || self.quit || q.stored.is_some() {
            let (held, in_doubt) = (q.expired, q.in_doubt);
            self.keep(&mut q, held, in_doubt);
        }
        self.outbox.push(q);
    }

    /// The program is closing: keep what waits for the next start.
    pub(super) fn keep_waiting(&mut self) {
        let mut waiting = std::mem::take(&mut self.outbox);
        for q in waiting.iter_mut().filter(|q| !q.expired) {
            self.keep(q, false, false);
        }
        self.outbox = waiting;
        let mut leaving = std::mem::take(&mut self.sent);
        for s in leaving.iter_mut().filter(|s| !s.written || s.is_open()) {
            self.keep(&mut s.message, true, true);
        }
        self.sent = leaving;
    }

    /// Have the message in the log. `held` when it must not go out by itself later.
    fn keep(&self, q: &mut Queued, held: bool, in_doubt: bool) {
        if q.private {
            return;
        }
        let Some(store) = &self.store else { return };
        // Whoever starts next must not send what we are about to send ourselves.
        let ours = self.options.log_shared && !self.quit;
        let (held, in_doubt) = (held || ours, in_doubt || ours);
        // Another program that shares the log may have removed it.
        let there = q
            .stored
            .is_some_and(|row| store.update_unsent(row, &q.text, held, in_doubt) != Ok(false));
        if !there {
            let row = Unsent {
                id: 0,
                target: q.target.clone(),
                text: q.text.clone(),
                action: q.action,
                reply_to: q.reply_to.clone(),
                time: q.time,
                held,
                in_doubt,
            };
            q.stored = store.add_unsent(&self.net_name(q.network), &row).ok();
        }
    }

    /// Tell in the conversation what becomes of a message, for front ends that do not
    /// show the outbox.
    fn note(&mut self, network: NetworkId, target: &str, text: &str) {
        if self.options.quiet_outbox {
            return;
        }
        let there = self.find(network, Some(target)).is_some();
        let buffer = there.then(|| target.to_string());
        self.local_line(network, buffer, LineKind::Server, text);
    }

    /// A message shows up when it is written. That some have to wait for it is told
    /// once for each conversation until none does, so that they do not look lost.
    pub(super) fn show_waiting(&mut self) {
        let unwritten = |s: &&mut Sent| !s.written;
        let mut slow = Vec::new();
        for s in self.sent.iter_mut().filter(unwritten) {
            s.ticks = s.ticks.saturating_add(1);
            if s.ticks >= 2 {
                slow.push((s.message.network, s.message.target.clone()));
            }
        }
        let sent = &self.sent;
        let of = |network: NetworkId, target: &str| {
            let target = target.to_lowercase();
            sent.iter().filter(move |s| {
                !s.written && s.is_for(network) && s.message.target.to_lowercase() == target
            })
        };
        self.told_waiting
            .retain(|(network, target)| of(*network, target).next().is_some());
        let mut notes = Vec::new();
        for (network, target) in slow {
            let told = |(n, t): &(NetworkId, String)| {
                *n == network && t.to_lowercase() == target.to_lowercase()
            };
            if self.told_waiting.iter().any(told) {
                continue;
            }
            let waiting: Vec<&Queued> = of(network, &target).map(|s| &s.message).collect();
            let text = match waiting[..] {
                [m] if m.private => {
                    format!("Your message to {target} will be sent when its turn comes")
                }
                [m] => format!(
                    "This will be sent when its turn comes: {}",
                    readable(&m.text)
                ),
                _ => format!(
                    "{} messages will be sent when their turn comes",
                    waiting.len()
                ),
            };
            self.told_waiting.push((network, target.clone()));
            notes.push((network, target, text));
        }
        for (network, target, text) in notes {
            self.note(network, &target, &text);
        }
    }

    /// Put back what was on its way, in the order it was typed.
    fn put_back(&mut self, q: Queued) {
        let order = q.order;
        self.enqueue(q);
        if let Some(at) = self.outbox.iter().position(|o| o.order > order) {
            self.outbox[at..].rotate_right(1);
        }
    }

    /// Call this when the receiver of the engine's events reports that it missed some,
    /// after handling the ones it still had. Finds out what became of messages that
    /// were on their way.
    pub fn events_lost(&mut self) {
        let open: Vec<_> = self
            .sent
            .iter()
            .filter(|s| !s.written)
            .map(|s| (s.message.network, s.message.id))
            .collect();
        for (network, id) in open {
            if let Some(ev) = self.engine.fate(network, id) {
                self.handle_event(ev);
            }
        }
    }

    pub(super) fn written(&mut self, network: NetworkId, id: u64, lines: u32) {
        let refused = |m: &&mut MoreRefusals| m.network == network && m.id == id;
        if let Some(m) = self.more_refusals.iter_mut().find(refused) {
            m.lines = Some((lines, SystemTime::now()));
        }
        let mine = |s: &&mut Sent| s.is_for(network) && s.message.id == id;
        if let Some(s) = self.sent.iter_mut().find(mine) {
            s.written = true;
            s.lines = lines;
            s.at = SystemTime::now();
            let done = match &s.echo {
                // Our own line of it is there already.
                None => s.message.stored.take(),
                Some(e) if e.is_done() && (!s.confirms || lines == 0) => s.settle(),
                Some(_) => None,
            };
            self.remove_rows(done.into_iter().collect());
        }
    }

    /// The network is gone, and with it what was sent there.
    pub(super) fn forget_sent(&mut self, network: NetworkId) {
        let sent = std::mem::take(&mut self.sent);
        let (gone, kept): (Vec<_>, Vec<_>) = sent.into_iter().partition(|s| s.is_for(network));
        self.sent = kept;
        for mut s in gone {
            self.forget_stored(&mut s.message);
        }
    }

    /// The connection ended before all of this was written.
    pub(super) fn unwritten(
        &mut self,
        network: NetworkId,
        id: Option<u64>,
        started: bool,
        torn: Option<String>,
        rest: String,
    ) {
        let Some(id) = id else {
            let known = self.networks.contains_key(&network);
            // Friends are watched anew on every connection.
            if known && !self.visiting(network) && rest != "MONITOR" {
                let text = match murk_config::mentions_login(&rest) {
                    true => "The connection ended before a command was sent that may hold a password. It has to be typed again.".to_string(),
                    false if rest == "TAGMSG" => "The connection ended before a reaction was sent".to_string(),
                    false => format!("The connection ended before this was sent: {rest}"),
                };
                self.local_line(network, None, LineKind::Server, &text);
            }
            return;
        };
        let mine = |s: &Sent| s.is_for(network) && s.message.id == id;
        let Some(i) = self.sent.iter().position(mine) else {
            return;
        };
        let sent = self.sent.remove(i);
        let left = rest.split('\n').filter(|l| !l.is_empty()).count();
        let unwritten = left + usize::from(torn.is_some());
        // Lines of it that were written, and that nobody has seen since.
        let begun = started || torn.is_some();
        let echo = sent.echo.as_ref().filter(|_| begun);
        let open = echo.and_then(|e| e.open_text(unwritten));
        // Nobody looks into the outbox: the conversation tells it, once.
        let only_told =
            sent.echo.is_some() && !sent.tracked && !self.options.quiet_outbox && !self.quit;
        let torn = match (open, torn) {
            (Some(o), Some(t)) => Some(format!("{o}\n{t}")),
            (o, t) => o.or(t),
        };
        let mut q = sent.message;
        let target = q.target.clone();
        if q.private {
            return self.park(q);
        }
        if let Some(text) = torn {
            let note = format!(
                "The connection ended while this was being sent, so it may not have arrived: {}",
                readable(&text)
            );
            self.note(network, &target, &note);
            // Whoever wrote it decides whether to risk sending it twice.
            let mut part = q.clone();
            part.text = text;
            part.expired = true;
            part.in_doubt = true;
            if !rest.is_empty() {
                self.next_queued += 1;
                q.id = self.next_queued;
                q.stored = None;
            }
            if !self.options.quiet_outbox && !self.quit {
                self.forget_stored(&mut part);
            }
            if !only_told {
                self.put_back(part);
            }
        }
        if !rest.is_empty() {
            let note = format!("This will be sent after reconnecting: {}", readable(&rest));
            self.note(network, &target, &note);
            if started {
                q.text = rest;
                q.reply_to = None;
            }
            self.put_back(q);
        }
    }

    fn forget_stored(&self, q: &mut Queued) {
        if let (Some(store), Some(row)) = (&self.store, q.stored.take()) {
            let _ = store.remove_unsent(row);
        }
    }

    /// What waited for this network when the program last ran.
    pub(super) fn load_unsent(&mut self, network: NetworkId) {
        if self.options.log_shared {
            return;
        }
        let Some(store) = &self.store else { return };
        // Another program with this log must not send them as well.
        let mut kept = store
            .claim_unsent(&self.net_name(network))
            .unwrap_or_default();
        kept.sort_by_key(|u| u.time);
        let ours = |u: &Unsent| {
            let sent = self.sent.iter().map(|s| &s.message);
            self.outbox
                .iter()
                .chain(sent)
                .any(|q| q.stored == Some(u.id))
        };
        kept.retain(|u| !ours(u));
        for u in kept {
            self.next_queued += 1;
            let private = self.is_private(network, &u.target, &u.text);
            if private && let Some(store) = &self.store {
                let _ = store.remove_unsent(u.id);
            }
            let note = match u.in_doubt {
                true => format!("This may not have arrived last time: {}", readable(&u.text)),
                false => format!("This is still waiting to be sent: {}", readable(&u.text)),
            };
            if !private {
                if !self.options.quiet_outbox {
                    // The row goes with the note, so it belongs where it is looked for.
                    self.buffer_index(network, None);
                    self.buffer_index(network, Some(&u.target));
                }
                self.note(network, &u.target, &note);
            }
            let mut q = Queued {
                private,
                id: self.next_queued,
                network,
                target: u.target,
                text: u.text,
                action: u.action,
                reply_to: u.reply_to,
                time: u.time,
                expired: u.held,
                in_doubt: u.in_doubt,
                refused: None,
                stored: Some(u.id),
                order: self.next_queued,
                earlier: true,
            };
            if private {
                q.stored = None;
                self.park(q);
                continue;
            }
            if q.expired && !self.options.quiet_outbox {
                self.forget_stored(&mut q);
            }
            if !q.expired && self.options.keep_unsent {
                self.keep(&mut q, false, false);
            }
            self.outbox.push(q);
        }
    }

    /// The program that had the log has ended, and nobody else can take its place now:
    /// the end of `Options::log_shared`. What it left waiting is ours to send.
    pub fn take_over_unsent(&mut self) {
        if !std::mem::take(&mut self.options.log_shared) {
            return;
        }
        let networks: Vec<NetworkId> = self.networks.keys().copied().collect();
        for id in &networks {
            self.load_unsent(*id);
        }
        // So far they were only there as ones that may have arrived.
        let mut waiting = std::mem::take(&mut self.outbox);
        for q in waiting.iter_mut().filter(|q| q.stored.is_some()) {
            let (held, in_doubt) = (q.expired, q.in_doubt);
            self.keep(q, held, in_doubt);
        }
        self.outbox = waiting;
        for id in networks {
            if self.registered(id) {
                self.flush_outbox(id, None);
            }
        }
    }

    fn transmit(&mut self, mut q: Queued, track: bool) {
        q.expired = false;
        q.in_doubt = false;
        q.refused = None;
        let network = q.network;
        let (target, text, action) = (q.target.clone(), q.text.clone(), q.action);
        let cmd = match q.reply_to.clone() {
            Some(msgid) if self.relays_tag(network, "draft/reply") => Command::Reply {
                target,
                msgid,
                text,
            },
            // Without reply tags, fall back to the classic "nick: text" so it still reads as a reply.
            Some(msgid) => {
                let who = self
                    .find(network, Some(&target))
                    .and_then(|i| self.buffers[i].find_msgid(&msgid))
                    .and_then(|l| l.sender.clone());
                let text = match who {
                    Some(n) if !text.starts_with(&format!("{n}:")) => format!("{n}: {text}"),
                    _ => text,
                };
                Command::Say {
                    target,
                    text,
                    action,
                }
            }
            None => Command::Say {
                target,
                text,
                action,
            },
        };
        if self.running_script {
            self.engine.send(network, cmd);
            return;
        }
        // Until it is written, or repeated where the server does that, a program that is
        // killed leaves it in the log as a message that may have arrived.
        if self.options.keep_unsent || q.stored.is_some() {
            self.keep(&mut q, true, true);
        }
        let confirms = track
            && self.engine.with_state(network, |s| {
                s.has_cap("labeled-response") && s.has_cap("echo-message")
            }) == Some(true);
        let echo = self.engine.with_state(network, |s| Awaited::new(s, &cmd));
        let cmd = match track {
            true => Command::Labeled {
                label: label(q.id),
                command: Box::new(cmd),
            },
            false => cmd,
        };
        let cmd = Command::Typed {
            id: q.id,
            command: Box::new(cmd),
        };
        self.engine.send(network, cmd);
        if self.sent.len() >= REMEMBERED
            && let Some(old) = self.sent.iter().position(|s| s.written && s.echo.is_none())
        {
            let mut old = self.sent.remove(old);
            self.forget_stored(&mut old.message);
        }
        self.sent.push(Sent {
            message: q,
            confirms,
            written: false,
            echo: echo.flatten(),
            repeated: None,
            tracked: track,
            ticks: 0,
            at: SystemTime::now(),
            delivery: Delivery::Sent,
            lines: 1,
        });
    }

    pub(super) fn delivered(&mut self, network: NetworkId, name: &str, msgid: Option<String>) {
        let mine = |s: &&mut Sent| s.message.network == network && label(s.message.id) == name;
        if let Some(s) = self.sent.iter_mut().find(mine) {
            s.delivery = Delivery::Confirmed { msgid };
            let done = match &mut s.echo {
                Some(e) if !e.is_done() => {
                    e.wait_for_line();
                    None
                }
                _ => s.settle(),
            };
            self.remove_rows(done.into_iter().collect());
        }
    }

    pub(super) fn send_refused(
        &mut self,
        network: NetworkId,
        target: &str,
        name: Option<&str>,
        refusal: Refusal,
    ) {
        if name.is_none() {
            self.more_refusals.retain(MoreRefusals::open);
            let more = self
                .more_refusals
                .iter_mut()
                .find(|m| m.network == network && m.target.eq_ignore_ascii_case(target));
            if let Some(m) = more {
                m.had += 1;
                return;
            }
        }
        // Behind the one being written, nothing has reached the server.
        let writing = |s: &Sent| s.message.network == network && !s.written;
        let writing = self.sent.iter().find(|s| writing(s)).map(|s| s.message.id);
        let fits = |s: &Sent| {
            (s.tracked || s.echo.is_some())
                && (s.written || name.is_some() || writing == Some(s.message.id))
                && s.message.network == network
                && s.delivery == Delivery::Sent
                && match name {
                    Some(l) => label(s.message.id) == l,
                    None => {
                        !s.confirms
                            && s.message.target.eq_ignore_ascii_case(target)
                            && s.at.elapsed().is_ok_and(|d| d < JUST_NOW)
                    }
                }
        };
        // A server that repeats messages answers them in order, with one or the other.
        let next = |s: &Sent| s.echo.as_ref().is_some_and(|e| !e.may_be_changed());
        let mut sent = self.sent.iter();
        let at = sent
            .position(|s| fits(s) && next(s))
            .or_else(|| self.sent.iter().rposition(fits));
        if let Some(i) = at {
            if !self.sent[i].tracked {
                // The conversation has the refusal, and nobody looks into the outbox.
                // What is still to be written goes its way.
                let s = &mut self.sent[i];
                if let Some(e) = &mut s.echo {
                    e.refuse_one();
                    if e.is_done() && s.written {
                        let mut gone = self.sent.remove(i);
                        self.forget_stored(&mut gone.message);
                    }
                }
                return;
            }
            let sent = self.sent.remove(i);
            let mut q = sent.message;
            let repeated = sent.echo.map_or(0, |e| e.repeated() as u32);
            if name.is_none() && (sent.lines > repeated + 1 || !sent.written) {
                self.more_refusals.push(MoreRefusals {
                    network,
                    target: q.target.clone(),
                    id: q.id,
                    had: 1 + repeated,
                    lines: sent.written.then(|| (sent.lines, SystemTime::now())),
                });
            }
            q.expired = true;
            q.refused = Some(refusal);
            self.enqueue(q);
        }
    }

    /// Messages the server neither confirmed nor repeated before the connection ended
    /// may be lost or not. Whoever wrote them decides. The engine still reports the ones
    /// it has not written.
    pub(super) fn unconfirmed(&mut self, network: NetworkId) {
        self.more_refusals.retain(|m| m.network != network);
        self.unrepeated(network);
    }

    pub(super) fn in_doubt(&mut self, sent: Sent) {
        let open = sent.is_open();
        let mut q = sent.message;
        if !open {
            return self.forget_stored(&mut q);
        }
        // Of a long message, only what did not come back.
        if let Some(e) = sent.echo.filter(|e| e.repeated() > 0)
            && let Some(text) = e.open_text(0)
        {
            q.text = text;
            q.reply_to = None;
        }
        q.expired = true;
        q.in_doubt = true;
        let text = match q.private {
            true => format!(
                "The message to {} may not have arrived. It may hold a password, so it is not repeated here.",
                q.target
            ),
            false => format!("This may not have arrived: {}", readable(&q.text)),
        };
        self.note(q.network, &q.target.clone(), &text);
        if self.options.quiet_outbox {
            self.put_back(q);
        } else if self.quit {
            // Nobody reads the note any more; the next start says it again.
            self.keep(&mut q, true, true);
        } else {
            self.forget_stored(&mut q);
            if sent.tracked {
                self.put_back(q);
            }
        }
    }

    /// The messages for a channel that did not let us in wait, and say why.
    pub(super) fn hold_queued(&mut self, network: NetworkId, channel: &str, refusal: &Refusal) {
        for q in &mut self.outbox {
            if q.network == network && !q.expired && q.target.eq_ignore_ascii_case(channel) {
                q.refused = Some(refusal.clone());
            }
        }
    }

    /// Send what waits for this network. Messages to a channel we were in go out
    /// when we are back in it, so this runs again, with its name, after each join.
    pub(super) fn flush_outbox(&mut self, network: NetworkId, joined: Option<&str>) {
        if self.visiting(network) {
            return;
        }
        self.expire_queued();
        let track = self.options.quiet_outbox;
        let mut join: Vec<String> = Vec::new();
        for q in std::mem::take(&mut self.outbox) {
            let mine = !q.expired
                && q.network == network
                && joined.is_none_or(|c| c.eq_ignore_ascii_case(&q.target));
            let outside = || {
                let at = self.find(network, Some(&q.target));
                !at.is_some_and(|i| self.buffers[i].joined)
            };
            // There is no conversation yet that would know we were in it.
            let new_here = q.earlier && is_channel(&q.target) && outside();
            let waits = new_here || self.waits_for_join(network, &q.target);
            if mine && !waits {
                self.transmit(q, track);
                continue;
            }
            // `rejoin_channels` has asked for the others already.
            let asked = self.rejoin && self.waits_for_join(network, &q.target);
            let ask = mine && !asked;
            if ask && !join.iter().any(|c| c.eq_ignore_ascii_case(&q.target)) {
                join.push(q.target.clone());
            }
            self.outbox.push(q);
        }
        for channel in join {
            self.engine
                .send(network, Command::Join { channel, key: None });
        }
    }

    pub(super) fn expire_queued(&mut self) {
        let now = SystemTime::now();
        let age = self.options.queue_age;
        let quiet = self.options.quiet_outbox;
        let mut late = Vec::new();
        for q in &mut self.outbox {
            if !q.expired && now.duration_since(q.time).is_ok_and(|d| d > age) {
                q.expired = true;
                late.push((q.network, q.target.clone(), readable(&q.text).into_owned()));
                // Said once, in the conversation, and not again at every start.
                if !quiet && let (Some(store), Some(row)) = (&self.store, q.stored.take()) {
                    let _ = store.remove_unsent(row);
                }
            }
        }
        let minutes = age.as_secs() / 60;
        for (network, target, text) in late {
            let text = format!("Not sent, it waited more than {minutes} minutes: {text}");
            self.note(network, &target, &text);
        }
    }

    /// Send a queued message now, also one that expired. Without a connection it
    /// goes back in the queue, as if it had just been typed.
    pub fn send_queued(&mut self, id: u64) {
        if let Some(i) = self.outbox.iter().position(|q| q.id == id) {
            let mut q = self.outbox.remove(i);
            self.forget_stored(&mut q);
            q.time = SystemTime::now();
            q.expired = false;
            q.in_doubt = false;
            q.refused = None;
            self.next_queued += 1;
            q.order = self.next_queued;
            self.dispatch(q, self.options.quiet_outbox);
        }
    }

    /// Change the text of a waiting message, which also makes it young again. One
    /// the server refused still waits for `send_queued`. False when it is gone.
    pub fn edit_queued(&mut self, id: u64, text: &str) -> bool {
        let Some(q) = self.outbox.iter().find(|q| q.id == id) else {
            return false;
        };
        let private = self.is_private(q.network, &q.target, text);
        let Some(q) = self.outbox.iter_mut().find(|q| q.id == id) else {
            return false;
        };
        q.text = text.to_string();
        q.time = SystemTime::now();
        q.private = private;
        q.expired = private || q.expired && q.refused.is_some();
        q.in_doubt = false;
        let network = q.network;
        let mut now = q.clone();
        match private {
            true => self.forget_stored(&mut now),
            false if self.options.keep_unsent || now.stored.is_some() => {
                let held = now.expired;
                self.keep(&mut now, held, false);
            }
            false => {}
        }
        if let Some(q) = self.outbox.iter_mut().find(|q| q.id == id) {
            q.stored = now.stored;
        }
        if self.registered(network) {
            self.flush_outbox(network, None);
        }
        true
    }

    /// Forget a queued message.
    pub fn drop_queued(&mut self, id: u64) {
        self.drop_queued_where(|q| q.id == id);
    }

    /// Their rows in the log were deleted. What is on its way already still goes out.
    pub(super) fn forget_unsent(&mut self, gone: impl Fn(&Queued) -> bool) {
        self.outbox.retain(|q| !gone(q));
        for s in self.sent.iter_mut().filter(|s| gone(&s.message)) {
            // The number of a deleted row may be given to another message.
            s.message.stored = None;
            // Nor does it come back as one in doubt.
            s.echo = None;
        }
    }

    pub(super) fn drop_queued_where(&mut self, gone: impl Fn(&Queued) -> bool) {
        let (dropped, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.outbox).into_iter().partition(gone);
        self.outbox = kept;
        for mut q in dropped {
            self.forget_stored(&mut q);
        }
    }
}
