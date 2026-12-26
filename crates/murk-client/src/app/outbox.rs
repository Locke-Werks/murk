//! Messages typed without a connection. They wait here and go out after the
//! reconnect, unless that takes so long that they would arrive out of nowhere.

use super::App;
use murk_core::{Command, LineKind, NetworkId};
use std::time::{Duration, SystemTime};

const MAX_WAIT: Duration = Duration::from_secs(600);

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
    /// Waited too long. It is only sent by `App::send_queued`.
    pub expired: bool,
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
        let up = self.engine.with_state(network, |s| s.registered) == Some(true);
        let behind_others = self
            .outbox
            .iter()
            .any(|q| !q.expired && q.network == network && q.target.eq_ignore_ascii_case(&target));
        if self.running_script || (up && !behind_others) {
            return self.transmit(network, target, text, action, reply_to);
        }
        let when = if up {
            format!("once {target} is joined")
        } else {
            "after reconnecting".to_string()
        };
        self.info(&format!("This will be sent {when}: {text}"));
        self.next_queued += 1;
        self.outbox.push(Queued {
            id: self.next_queued,
            network,
            target,
            text,
            action,
            reply_to,
            time: SystemTime::now(),
            expired: false,
        });
        self.engine.retry(network);
    }

    fn transmit(
        &mut self,
        network: NetworkId,
        target: String,
        text: String,
        action: bool,
        reply_to: Option<String>,
    ) {
        let cmd = match reply_to {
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
        self.engine.send(network, cmd);
    }

    /// Send what waits for this network. Messages to a channel we were in go out
    /// when we are back in it, so this runs again, with its name, after each join.
    pub(super) fn flush_outbox(&mut self, network: NetworkId, joined: Option<&str>) {
        self.expire_queued();
        let mut join: Vec<String> = Vec::new();
        for q in std::mem::take(&mut self.outbox) {
            let mine = !q.expired
                && q.network == network
                && joined.is_none_or(|c| c.eq_ignore_ascii_case(&q.target));
            let waits = self
                .find(network, Some(&q.target))
                .is_some_and(|i| self.buffers[i].was_joined && !self.buffers[i].joined);
            if mine && !waits {
                self.transmit(network, q.target, q.text, q.action, q.reply_to);
                continue;
            }
            if mine && !join.iter().any(|c| c.eq_ignore_ascii_case(&q.target)) {
                join.push(q.target.clone());
            }
            self.outbox.push(q);
        }
        // `rejoin_channels` has asked for them already.
        if !self.rejoin {
            for channel in join {
                self.engine
                    .send(network, Command::Join { channel, key: None });
            }
        }
    }

    pub(super) fn expire_queued(&mut self) {
        let now = SystemTime::now();
        let mut late = Vec::new();
        for q in &mut self.outbox {
            if !q.expired && now.duration_since(q.time).is_ok_and(|d| d > MAX_WAIT) {
                q.expired = true;
                late.push((q.network, q.target.clone(), q.text.clone()));
            }
        }
        for (network, target, text) in late {
            let text = format!("Not sent, it waited more than 10 minutes: {text}");
            let buffer = self.find(network, Some(&target)).map(|_| target);
            self.local_line(network, buffer, LineKind::Server, &text);
        }
    }

    /// Send a queued message now, also one that expired. Without a connection it
    /// goes back in the queue.
    pub fn send_queued(&mut self, id: u64) {
        if let Some(i) = self.outbox.iter().position(|q| q.id == id) {
            let q = self.outbox.remove(i);
            self.say(q.network, q.target, q.text, q.action, q.reply_to);
        }
    }

    /// Forget a queued message.
    pub fn drop_queued(&mut self, id: u64) {
        self.outbox.retain(|q| q.id != id);
    }
}
