//! Which question an answer of the server belongs to: history pages, labelled
//! messages and refusals.

use super::{Output, Session, msg};
use crate::event::Event;
use crate::history::{self, Anchor, HistoryPage, HistoryQuery, Reason, Refusal};
use murk_proto::Message;
use std::time::SystemTime;

/// How many people and channels we wrote to are remembered.
const ADDRESSED: usize = 16;

#[derive(Debug, Default)]
pub(super) struct Batch {
    pub kind: String,
    pub target: String,
    label: Option<String>,
    parent: Option<String>,
    count: u32,
    oldest: Option<Anchor>,
    newest: Option<Anchor>,
    targets: Vec<(String, SystemTime)>,
}

impl Batch {
    pub fn open(m: &Message) -> Batch {
        Batch {
            kind: m.param(1).unwrap_or("").to_string(),
            target: m.param(2).unwrap_or("").to_string(),
            label: m.tag("label").map(str::to_string),
            parent: m.tag("batch").map(str::to_string),
            ..Default::default()
        }
    }

    fn is_history(&self) -> bool {
        self.kind.ends_with("chathistory")
    }

    fn is_targets(&self) -> bool {
        self.kind.ends_with("chathistory-targets")
    }
}

#[derive(Debug)]
pub(super) struct Asked {
    query: HistoryQuery,
    /// The caller waits for the end of the answer.
    report: bool,
    label: Option<String>,
}

impl Session {
    fn fresh_label(&mut self) -> String {
        self.next_label += 1;
        format!("m{}", self.next_label)
    }

    /// Remember a question whose answer nobody waits for, so that it is not taken
    /// for the answer to another one.
    pub(super) fn expect(&mut self, query: HistoryQuery) {
        self.asked.push_back(Asked {
            query,
            report: false,
            label: None,
        });
    }

    pub(super) fn ask_history(&mut self, mut query: HistoryQuery, out: &mut Output) {
        if !history::supported(&self.state) {
            out.events.push(Event::HistoryFailed {
                network: self.id,
                query,
                refusal: Refusal {
                    reason: Reason::Missing,
                    text: "The server keeps no history".into(),
                },
            });
            return;
        }
        if let Some(max) = history::server_limit(&self.state) {
            let limit = query.limit_mut();
            *limit = (*limit).min(max);
        }
        let params = query.params(&self.state);
        let mut m = Message::new("CHATHISTORY", params);
        let label = self
            .state
            .has_cap("labeled-response")
            .then(|| self.fresh_label());
        if let Some(l) = &label {
            m = m.with_tag("label", Some(l.clone()));
        }
        out.send.push(m);
        self.asked.push_back(Asked {
            query,
            report: true,
            label,
        });
    }

    pub(super) fn count_in_batch(&mut self, m: &Message) {
        let Some(b) = m.tag("batch").and_then(|r| self.batches.get_mut(r)) else {
            return;
        };
        if b.is_targets() {
            if let (Some("TARGETS"), Some(name), Some(at)) = (m.param(0), m.param(1), m.param(2))
                && let Some(at) = crate::time::parse(at.trim_start_matches("timestamp="))
            {
                b.count += 1;
                b.targets.push((name.to_string(), at));
            }
        } else if b.is_history() {
            b.count += 1;
            let Some(time) = m.tag("time").and_then(crate::time::parse) else {
                return;
            };
            let here = Anchor {
                msgid: m.tag("msgid").map(str::to_string),
                time,
            };
            if b.oldest.as_ref().is_none_or(|o| time < o.time) {
                b.oldest = Some(here.clone());
            }
            if b.newest.as_ref().is_none_or(|n| time >= n.time) {
                b.newest = Some(here);
            }
        }
    }

    pub(super) fn batch_ended(&mut self, b: Batch, out: &mut Output) {
        if !b.is_history() && !b.is_targets() {
            // Everything there is to say about the message has been said.
            if let Some(l) = &b.label {
                self.delivered(l, None, out);
            }
            return;
        }
        // A history batch can itself be inside the one that carries the label.
        let label = b.label.clone().or_else(|| {
            let outer = self.batches.get(b.parent.as_deref()?)?;
            outer.label.clone()
        });
        let at = self.asked.iter().position(|a| match (&a.label, &label) {
            (Some(x), Some(y)) => x == y,
            (Some(_), None) | (None, Some(_)) => false,
            (None, None) => match a.query.target() {
                Some(t) => b.is_history() && self.state.fold(t) == self.state.fold(&b.target),
                None => b.is_targets(),
            },
        });
        let Some(asked) = at.and_then(|i| self.asked.remove(i)) else {
            return;
        };
        if asked.report {
            out.events.push(Event::History {
                network: self.id,
                page: HistoryPage {
                    query: asked.query,
                    count: b.count,
                    oldest: b.oldest,
                    newest: b.newest,
                    targets: b.targets,
                },
            });
        }
    }

    /// Whether `m` is the refusal of a question somebody waits for.
    pub(super) fn history_failed(&mut self, m: &Message, out: &mut Output) -> bool {
        if m.param(0) != Some("CHATHISTORY") {
            return false;
        }
        let label = m.tag("label");
        // Between the code and the explanation is what the server refers to.
        let context = m
            .params
            .get(2..m.params.len().saturating_sub(1))
            .unwrap_or(&[]);
        let at = self
            .asked
            .iter()
            .position(|a| match (&a.label, label) {
                (Some(x), Some(y)) => x == y,
                _ => a.query.target().is_some_and(|t| {
                    let t = self.state.fold(t);
                    context.iter().any(|c| self.state.fold(c) == t)
                }),
            })
            .or_else(|| (label.is_none() && !self.asked.is_empty()).then_some(0));
        let Some(asked) = at.and_then(|i| self.asked.remove(i)) else {
            return false;
        };
        if asked.report {
            out.events.push(Event::HistoryFailed {
                network: self.id,
                query: asked.query,
                refusal: Refusal {
                    reason: fail_reason(m.param(1).unwrap_or("")),
                    text: explanation(m),
                },
            });
        }
        asked.report
    }

    /// Send the messages in `out` under the caller's `label`.
    pub(super) fn put_label(&mut self, label: String, out: &mut Output) {
        if !self.state.has_cap("labeled-response") || !self.state.has_cap("echo-message") {
            return;
        }
        for m in &mut out.send {
            if m.has_tag("label") {
                continue;
            }
            let wire = self.fresh_label();
            *m = m.clone().with_tag("label", Some(wire.clone()));
            self.labels.insert(wire, label.clone());
        }
    }

    fn label_of(&self, m: &Message) -> Option<String> {
        m.tag("label").map(str::to_string).or_else(|| {
            let b = self.batches.get(m.tag("batch")?)?;
            b.label.clone()
        })
    }

    fn delivered(&mut self, wire: &str, msgid: Option<String>, out: &mut Output) {
        let Some(label) = self.labels.remove(wire) else {
            return;
        };
        // A long message goes out in parts, and it is there when all of them are.
        if !self.labels.values().any(|l| *l == label) {
            out.events.push(Event::Delivered {
                network: self.id,
                label,
                msgid,
            });
        }
    }

    pub(super) fn settle_label(&mut self, m: &Message, out: &mut Output) {
        if !matches!(m.command.as_str(), "ACK" | "PRIVMSG" | "NOTICE") {
            return;
        }
        if let Some(l) = self.label_of(m) {
            self.delivered(&l, m.tag("msgid").map(str::to_string), out);
        }
    }

    pub(super) fn note_addressed(&mut self, target: &str) {
        let t = self.state.fold(target);
        self.addressed.retain(|x| *x != t);
        self.addressed.push_back(t);
        if self.addressed.len() > ADDRESSED {
            self.addressed.pop_front();
        }
    }

    pub(super) fn note_refusal(&mut self, m: &Message, out: &mut Output) {
        let cmd = m.command.as_str();
        let fail = cmd == "FAIL";
        let named = if fail {
            m.params
                .get(2..m.params.len().saturating_sub(1))
                .and_then(|c| c.last())
                .cloned()
        } else {
            m.param(1).map(str::to_string)
        };
        let label = self
            .label_of(m)
            .and_then(|wire| self.labels.get(&wire).cloned());
        let reason = if fail {
            fail_reason(m.param(1).unwrap_or(""))
        } else {
            match cmd {
                "471" => Reason::Full,
                "473" => Reason::Invite,
                "474" | "465" => Reason::Banned,
                "475" => Reason::Key,
                "477" => Reason::Account,
                "401" | "403" | "406" => Reason::Missing,
                "405" => Reason::TooMany,
                "404" | "442" | "489" | "520" | "531" | "716" => Reason::NotAllowed,
                "407" | "412" | "415" | "417" | "437" | "476" | "479" => Reason::Other,
                _ => return,
            }
        };
        let refusal = Refusal {
            reason,
            text: explanation(m),
        };
        let target = named.unwrap_or_default();
        let key = self.state.fold(&target);
        if let Some(label) = label {
            self.labels.retain(|_, l| *l != label);
            out.events.push(Event::SendRefused {
                network: self.id,
                target,
                label: Some(label),
                refusal,
            });
        } else if self.joining.contains(&key) && (!fail || m.param(0) == Some("JOIN")) {
            self.joining.remove(&key);
            out.events.push(Event::JoinRefused {
                network: self.id,
                channel: target,
                refusal,
            });
        } else if self.addressed.contains(&key)
            && (matches!(cmd, "401" | "404" | "477" | "531" | "716")
                || fail && matches!(m.param(0), Some("PRIVMSG" | "NOTICE")))
        {
            out.events.push(Event::SendRefused {
                network: self.id,
                target,
                label: None,
                refusal,
            });
        }
    }

    /// `account-tag` says with every message who is logged in as whom, and by its
    /// absence who is not.
    pub(super) fn note_account(&mut self, m: &Message, src: &str, out: &mut Output) {
        // What is in history was true then.
        if !self.state.has_cap("account-tag") || m.has_tag("batch") || self.is_past(m) {
            return;
        }
        let account = m.tag("account");
        // The others tell it themselves. An echo of our own words may lack the tag.
        let speech = matches!(m.command.as_str(), "PRIVMSG" | "NOTICE" | "TAGMSG");
        if account.is_none() && (!speech || self.state.is_me(src)) {
            return;
        }
        let key = self.state.fold(src);
        for ch in self.state.channels.values_mut() {
            if let Some(mem) = ch.members.get_mut(&key)
                && mem.account.as_deref() != account
            {
                mem.account = account.map(str::to_string);
                out.events.push(Event::Members {
                    network: self.id,
                    channel: ch.name.clone(),
                });
            }
        }
    }

    pub(super) fn is_configured_nick(&self, nick: &str) -> bool {
        self.state.fold(nick) == self.state.fold(&self.config.nick)
    }

    pub(super) fn wants_nick(&self) -> bool {
        self.config.regain_nick
            && self.fallback_nick
            && self.state.registered
            && !self.state.is_me(&self.config.nick)
    }

    /// Ask for the configured nick if another one had to be used. Nothing to send
    /// when there is nothing to regain.
    pub fn regain(&self) -> Output {
        let mut out = Output::default();
        if self.wants_nick() {
            out.send.push(msg("NICK", &[&self.config.nick]));
        }
        out
    }
}

fn explanation(m: &Message) -> String {
    m.params.last().cloned().unwrap_or_default()
}

fn fail_reason(code: &str) -> Reason {
    match code {
        "ACCOUNT_REQUIRED" | "NEED_REGISTRATION" | "REGISTRATION_REQUIRED" => Reason::Account,
        "INVALID_TARGET" | "CANNOT_SEND" | "ACCESS_DENIED" => Reason::NotAllowed,
        "NO_SUCH_CHANNEL" | "NO_SUCH_NICK" | "UNKNOWN_COMMAND" => Reason::Missing,
        _ => Reason::Other,
    }
}
