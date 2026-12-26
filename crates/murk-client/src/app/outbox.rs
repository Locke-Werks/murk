//! Messages typed without a connection. They wait here and go out after the
//! reconnect, unless that takes so long that they would arrive out of nowhere.

use super::App;
use super::catchup::is_channel;
use murk_core::{Command, LineKind, NetworkId, Refusal};
use murk_store::Unsent;
use std::time::{Duration, SystemTime};

/// How many sent messages are remembered to tell what became of them.
const REMEMBERED: usize = 200;
/// A refusal that does not say which message it means is about one sent just now.
const JUST_NOW: Duration = Duration::from_secs(30);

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
    /// Waited too long, or was refused. It is only sent by `App::send_queued`.
    pub expired: bool,
    /// Why it was not sent: the server refused it, or the channel it is for. In the
    /// second case it still goes out by itself once we are in the channel.
    pub refused: Option<Refusal>,
    /// Its row in the log, with `Options::keep_unsent`.
    stored: Option<i64>,
    /// Typed before the program was last started.
    earlier: bool,
}

/// What became of a message sent with `App::send_tracked`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// In `App::outbox`, or waiting for its turn on the way out.
    Waiting,
    /// On its way. It stays so on servers that do not confirm messages.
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
    confirms: bool,
    /// The engine has handed it to the system. Until then it waits for its turn.
    written: bool,
    /// The label or `send_tracked` tells whose answer a refusal is.
    tracked: bool,
    /// Calls of `App::tick` it has waited through.
    ticks: u8,
    at: SystemTime,
    delivery: Delivery,
}

impl Sent {
    pub(super) fn is_for(&self, network: NetworkId) -> bool {
        self.message.network == network
    }
}

fn label(id: u64) -> String {
    format!("out{id}")
}

impl App {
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
        let message = Queued {
            id,
            network,
            target,
            text,
            action,
            reply_to,
            time: SystemTime::now(),
            expired: false,
            refused: None,
            stored: None,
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
            self.info(&format!("This will be sent {when}: {}", q.text));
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
        if self.options.keep_unsent || self.quit {
            self.keep(&mut q);
        }
        self.outbox.push(q);
    }

    /// The program is closing: keep what waits for the next start.
    pub(super) fn keep_waiting(&mut self) {
        let mut waiting = std::mem::take(&mut self.outbox);
        for q in waiting.iter_mut().filter(|q| !q.expired) {
            self.keep(q);
        }
        self.outbox = waiting;
    }

    fn keep(&self, q: &mut Queued) {
        if q.stored.is_none()
            && let Some(store) = &self.store
        {
            let row = Unsent {
                id: 0,
                target: q.target.clone(),
                text: q.text.clone(),
                action: q.action,
                reply_to: q.reply_to.clone(),
                time: q.time,
                held: q.expired,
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

    /// A message shows up when it is written. One that has to wait for that is
    /// announced, so that it does not look lost.
    pub(super) fn show_waiting(&mut self) {
        let mut slow = Vec::new();
        for s in self.sent.iter_mut().filter(|s| !s.written && s.ticks < 2) {
            s.ticks += 1;
            if s.ticks == 2 {
                let m = &s.message;
                slow.push((m.network, m.target.clone(), m.text.clone()));
            }
        }
        for (network, target, text) in slow {
            let text = format!("This will be sent when its turn comes: {text}");
            self.note(network, &target, &text);
        }
    }

    /// Put back what was on its way, in the order it was typed.
    fn put_back(&mut self, q: Queued) {
        let id = q.id;
        self.enqueue(q);
        if let Some(at) = self.outbox.iter().position(|o| o.id > id) {
            self.outbox[at..].rotate_right(1);
        }
    }

    pub(super) fn written(&mut self, network: NetworkId, id: u64) {
        let mine = |s: &&mut Sent| s.is_for(network) && s.message.id == id;
        if let Some(s) = self.sent.iter_mut().find(mine) {
            s.written = true;
            s.at = SystemTime::now();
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
            if self.options.quiet_outbox && known && !self.visiting(network) {
                let text = format!("The connection ended before this was sent: {rest}");
                self.local_line(network, None, LineKind::Server, &text);
            }
            return;
        };
        let mine = |s: &Sent| s.is_for(network) && s.message.id == id;
        let Some(i) = self.sent.iter().position(mine) else {
            return;
        };
        let mut q = self.sent.remove(i).message;
        let target = q.target.clone();
        if let Some(text) = torn {
            let note = format!(
                "The connection ended while this was being sent, so it may not have arrived: {text}"
            );
            self.note(network, &target, &note);
            // Whoever wrote it decides whether to risk sending it twice.
            let mut part = q.clone();
            part.text = text;
            part.expired = true;
            if !rest.is_empty() {
                self.next_queued += 1;
                q.id = self.next_queued;
            }
            self.put_back(part);
        }
        if !rest.is_empty() {
            let note = format!("This will be sent after reconnecting: {rest}");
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
        let Some(store) = &self.store else { return };
        let mut kept = store.unsent(&self.net_name(network)).unwrap_or_default();
        kept.sort_by_key(|u| u.time);
        for u in kept {
            self.next_queued += 1;
            let note = match u.held {
                true => format!("This may not have arrived last time: {}", u.text),
                false => format!("This is still waiting to be sent: {}", u.text),
            };
            self.note(network, &u.target, &note);
            let mut q = Queued {
                id: self.next_queued,
                network,
                target: u.target,
                text: u.text,
                action: u.action,
                reply_to: u.reply_to,
                time: u.time,
                expired: u.held,
                refused: None,
                stored: Some(u.id),
                earlier: true,
            };
            if q.expired && !self.options.quiet_outbox {
                self.forget_stored(&mut q);
            }
            self.outbox.push(q);
        }
    }

    fn transmit(&mut self, mut q: Queued, track: bool) {
        self.forget_stored(&mut q);
        q.expired = false;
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
        let confirms = track
            && self.engine.with_state(network, |s| {
                s.has_cap("labeled-response") && s.has_cap("echo-message")
            }) == Some(true);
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
            && let Some(old) = self.sent.iter().position(|s| s.written)
        {
            self.sent.remove(old);
        }
        self.sent.push(Sent {
            message: q,
            confirms,
            written: false,
            tracked: track,
            ticks: 0,
            at: SystemTime::now(),
            delivery: Delivery::Sent,
        });
    }

    pub(super) fn delivered(&mut self, network: NetworkId, name: &str, msgid: Option<String>) {
        let mine = |s: &&mut Sent| s.message.network == network && label(s.message.id) == name;
        if let Some(s) = self.sent.iter_mut().find(mine) {
            s.delivery = Delivery::Confirmed { msgid };
        }
    }

    pub(super) fn send_refused(
        &mut self,
        network: NetworkId,
        target: &str,
        name: Option<&str>,
        refusal: Refusal,
    ) {
        let at = self.sent.iter().rposition(|s| {
            s.tracked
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
        });
        if let Some(i) = at {
            let mut q = self.sent.remove(i).message;
            q.expired = true;
            q.refused = Some(refusal);
            self.enqueue(q);
        }
    }

    /// Messages the server never confirmed before the connection ended may be lost
    /// or not. Whoever wrote them decides.
    pub(super) fn unconfirmed(&mut self, network: NetworkId) {
        let open =
            |s: &Sent| s.message.network == network && s.confirms && s.delivery == Delivery::Sent;
        let (lost, kept) = std::mem::take(&mut self.sent).into_iter().partition(open);
        self.sent = kept;
        for s in lost {
            let mut q = s.message;
            q.expired = true;
            self.enqueue(q);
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
                late.push((q.network, q.target.clone(), q.text.clone()));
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
            q.refused = None;
            self.dispatch(q, self.options.quiet_outbox);
        }
    }

    /// Change the text of a waiting message, which also makes it young again. One
    /// the server refused still waits for `send_queued`. False when it is gone.
    pub fn edit_queued(&mut self, id: u64, text: &str) -> bool {
        let Some(q) = self.outbox.iter_mut().find(|q| q.id == id) else {
            return false;
        };
        q.text = text.to_string();
        q.time = SystemTime::now();
        q.expired &= q.refused.is_some();
        let (network, stored, held) = (q.network, q.stored, q.expired);
        if let (Some(store), Some(row)) = (&self.store, stored) {
            let _ = store.update_unsent(row, text, held);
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

    pub(super) fn drop_queued_where(&mut self, gone: impl Fn(&Queued) -> bool) {
        let (dropped, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.outbox).into_iter().partition(gone);
        self.outbox = kept;
        for mut q in dropped {
            self.forget_stored(&mut q);
        }
    }
}
