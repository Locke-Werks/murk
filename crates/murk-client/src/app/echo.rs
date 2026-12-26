//! Our own messages, repeated by servers with `echo-message`. The line that comes back is
//! the one that gets into the log, so a message is kept until then. Without labels the
//! server does not say which message it repeats, but it keeps their order.

use super::App;
use super::outbox::{Delivery, Sent};
use murk_core::{Command, Line, LineKind, NetworkId, NetworkState};
use murk_proto::{ctcp, format::strip};

/// A line this long is not typed twice by chance, so one that begins like ours is ours,
/// cut off by the server.
const CUT_OFF: usize = 200;

/// One line of a message, as one of its targets gets it.
#[derive(Debug)]
struct Part {
    /// Which line of the message.
    nth: usize,
    target: String,
    kind: LineKind,
    text: String,
    /// A line of ours came that is none we wait for. It may be this one, changed by the
    /// server, or something said with another client of the same person.
    maybe_changed: bool,
}

/// What the server still has to repeat of a message.
#[derive(Debug)]
pub(super) struct Awaited {
    parts: Vec<Part>,
    /// How many lines the message is sent as.
    lines: usize,
    /// The server has confirmed the message by its label, and its line is the next to
    /// come. Counts the calls of `App::tick` since.
    arrived: Option<u8>,
}

/// A target as the lines of its conversation name it, to compare.
fn key(state: &NetworkState, target: &str) -> String {
    let name = target.trim_start_matches(|c| state.isupport.prefix_rank(c).is_some());
    // The server may repeat Q@CServe.example as Q.
    let name = match state.isupport.is_channel(name) {
        true => name,
        false => name.split('@').next().unwrap_or(name),
    };
    state.fold(name)
}

/// Whether `got` is what a server makes of `sent` that takes out colours or cuts off.
fn altered(sent: &str, got: &str) -> bool {
    let (sent, got) = (strip(sent), strip(got));
    // Cut within a character.
    let got = got.trim_end_matches('\u{FFFD}').trim();
    let sent = sent.trim();
    sent == got || got.len() >= CUT_OFF && sent.starts_with(got)
}

impl Part {
    /// `target` is `None` for what is not shown in a conversation.
    fn is(&self, line: &Line, target: Option<&str>, exactly: bool) -> bool {
        target.is_none_or(|t| self.target == t)
            && self.kind == line.kind
            && match (&self.kind, exactly) {
                (LineKind::Server, _) => self.text.eq_ignore_ascii_case(&line.text),
                (_, true) => self.text == line.text,
                (_, false) => altered(&self.text, &line.text),
            }
    }
}

impl Awaited {
    /// `None` when the server does not repeat messages.
    pub(super) fn new(state: &NetworkState, cmd: &Command) -> Option<Awaited> {
        if !state.has_cap("echo-message") {
            return None;
        }
        let (target, text, action, reply) = match cmd {
            Command::Say {
                target,
                text,
                action,
            } => (target, text, *action, false),
            Command::Reply { target, text, .. } => (target, text, false, true),
            _ => return None,
        };
        let question = ctcp::parse(text).filter(|c| !action && !reply && c.command != "ACTION");
        let each = |t: &str| t.split(',').map(str::to_string).collect::<Vec<_>>();
        let lines: Vec<(LineKind, String)> = match &question {
            // Nothing is shown of these.
            Some(c) if c.command == "DCC" => Vec::new(),
            Some(c) => vec![(LineKind::Server, format!("CTCP {} to ", c.command))],
            None => state
                .split_text(target, text, reply)
                .iter()
                .map(|t| match ctcp::parse(t) {
                    _ if action => (LineKind::Action, t.clone()),
                    Some(c) if c.command == "ACTION" => (LineKind::Action, c.args.to_string()),
                    _ => (LineKind::Privmsg, t.clone()),
                })
                .collect(),
        };
        let mut parts = Vec::new();
        for (nth, (kind, text)) in lines.iter().enumerate() {
            for t in each(target) {
                parts.push(Part {
                    nth,
                    target: key(state, &t),
                    kind: kind.clone(),
                    text: match kind {
                        LineKind::Server => format!("{text}{t}"),
                        _ => text.clone(),
                    },
                    maybe_changed: false,
                });
            }
        }
        Some(Awaited {
            parts,
            lines: lines.len(),
            arrived: None,
        })
    }

    /// All of it was repeated.
    pub(super) fn is_done(&self) -> bool {
        self.parts.is_empty()
    }

    /// How many of its lines were repeated.
    pub(super) fn repeated(&self) -> usize {
        let mut open: Vec<usize> = self.parts.iter().map(|p| p.nth).collect();
        open.dedup();
        self.lines - open.len()
    }

    /// The server refused a line. It answers in order, so that was the oldest.
    pub(super) fn refuse_one(&mut self) {
        if let Some(nth) = self.parts.first().map(|p| p.nth) {
            self.parts.retain(|p| p.nth != nth);
        }
    }

    pub(super) fn may_be_changed(&self) -> bool {
        self.parts.iter().any(|p| p.maybe_changed)
    }

    pub(super) fn wait_for_line(&mut self) {
        self.arrived = Some(0);
    }

    /// What was not repeated, without the last `unwritten` lines.
    pub(super) fn open_text(&self, unwritten: usize) -> Option<String> {
        let written = self.lines.saturating_sub(unwritten);
        let mut open: Vec<&Part> = self.parts.iter().filter(|p| p.nth < written).collect();
        open.dedup_by_key(|p| p.nth);
        let texts: Vec<&str> = open.iter().map(|p| p.text.as_str()).collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    }
}

impl App {
    /// A line on its way into the log. When it completes messages of ours, returns the
    /// rows that kept them, to be removed together with writing the line.
    pub(super) fn echoed(&mut self, line: &Line) -> Vec<i64> {
        let chat = matches!(line.kind, LineKind::Privmsg | LineKind::Action);
        let question = line.kind == LineKind::Server && line.buffer.is_none();
        // What the server has in its history was not said just now.
        if !line.own || line.history || !(chat || question) {
            return Vec::new();
        }
        let network = line.network;
        // What we write to ourselves comes twice: repeated, and delivered.
        let again = |s: &Sent| s.is_for(network) && s.repeated == line.msgid;
        if line.msgid.is_some() && self.sent.iter().any(again) {
            return Vec::new();
        }
        let named = Delivery::Confirmed {
            msgid: line.msgid.clone(),
        };
        let arrived = |s: &Sent| {
            let next = s.echo.as_ref().is_some_and(|e| e.arrived.is_some());
            next && s.is_for(network) && s.delivery == named
        };
        if let Some(s) = self.sent.iter_mut().find(|s| arrived(s)) {
            s.repeated = line.msgid.clone();
            return s.settle().into_iter().collect();
        }

        let target = line.buffer.as_deref().map(|b| {
            self.engine
                .with_state(network, |s| key(s, b))
                .unwrap_or_else(|| b.to_lowercase())
        });
        let mut open: Vec<&mut Sent> = self
            .sent
            .iter_mut()
            .filter(|s| s.is_for(network) && s.echo.is_some())
            .collect();
        let target = target.as_deref();
        let find = |exactly: bool| {
            open.iter().enumerate().find_map(|(i, s)| {
                let parts = &s.echo.as_ref()?.parts;
                Some((i, parts.iter().position(|p| p.is(line, target, exactly))?))
            })
        };
        let Some((at, nth)) = find(true).or_else(|| find(false)) else {
            let mut parts = open
                .iter_mut()
                .filter_map(|s| s.echo.as_mut())
                .flat_map(|e| &mut e.parts);
            let next = |p: &&mut Part| !p.maybe_changed && target == Some(p.target.as_str());
            if chat && let Some(p) = parts.find(next) {
                p.maybe_changed = true;
            }
            return Vec::new();
        };
        open[at].repeated = line.msgid.clone();
        let mut rows = Vec::new();
        for (i, s) in open.into_iter().enumerate().take(at + 1) {
            let Some(e) = &mut s.echo else { continue };
            // The server keeps the order, so what was sent before this has come by.
            let before = if i == at { nth } else { e.parts.len() };
            let mut n = 0;
            e.parts.retain(|p| {
                n += 1;
                let same = target.is_none_or(|t| p.target == t);
                !(n <= before && same && p.maybe_changed || i == at && n == nth + 1)
            });
            // One that is not written yet cannot have been repeated: the line was said
            // with another client, or the news of the writing is still to come. The
            // label says more than the text where there is one.
            if e.is_done() && s.written && !s.confirms {
                rows.extend(s.settle());
            }
        }
        rows
    }

    /// A confirmed message whose line does not come, as the server only said that it
    /// took it, is not kept for longer.
    pub(super) fn settle_arrived(&mut self) {
        let mut rows = Vec::new();
        for s in &mut self.sent {
            if let Some(ticks) = s.echo.as_mut().and_then(|e| e.arrived.as_mut()) {
                *ticks += 1;
                if *ticks > 2 {
                    rows.extend(s.settle());
                }
            }
        }
        self.remove_rows(rows);
    }

    pub(super) fn remove_rows(&self, rows: Vec<i64>) {
        if let Some(store) = &self.store {
            for row in rows {
                let _ = store.remove_unsent(row);
            }
        }
    }

    /// The connection ended before the server had repeated these. Whoever wrote them
    /// decides whether to send them again.
    pub(super) fn unrepeated(&mut self, network: NetworkId) {
        let open = |s: &Sent| s.written && s.echo.is_some() && s.is_for(network);
        let (lost, kept) = std::mem::take(&mut self.sent).into_iter().partition(open);
        self.sent = kept;
        for s in lost {
            self.in_doubt(s);
        }
    }
}
