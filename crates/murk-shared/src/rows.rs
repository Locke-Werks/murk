//! The lines of a conversation as rows: grouping, day breaks, the unread divider,
//! folded joins and parts, replies and reactions are decided here, so that a front
//! end only draws.

use crate::text::{self, Run};
use murk_client::{App, Buffer};
use murk_core::{Line, LineKind};
use serde::Serialize;
use std::ops::Range;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Consecutive messages from one sender within this window share a header.
const GROUP_WINDOW: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// msg, action, notice, join, leave, nick, topic, mode, server or error.
    pub kind: &'static str,
    pub sender: String,
    pub initial: String,
    pub color: &'static str,
    /// The message text. Empty for events, which have `event` instead.
    #[serde(skip)]
    pub body: Vec<Run>,
    /// A message in the network's own conversation, which reads as a log: show the
    /// sender within the line.
    #[serde(skip)]
    pub log: bool,
    /// The text without formatting.
    pub plain: String,
    /// What happened, for joins, topics and other events.
    pub event: String,
    /// Not shown: a later row summarises it.
    pub folded: bool,
    /// `event` summarises this row and the folded ones before it.
    pub summary: bool,
    #[serde(skip)]
    pub at: SystemTime,
    pub time: String,
    pub stamp: String,
    pub day: String,
    /// First row of its day.
    pub new_day: bool,
    /// Follows a message of the same sender closely, so it needs no header.
    pub grouped: bool,
    /// First message that was missed: the unread divider goes above it.
    pub unread: bool,
    /// What was missed, for the divider.
    pub digest: String,
    pub own: bool,
    pub highlight: bool,
    pub history: bool,
    pub msgid: String,
    pub reply: Option<Quote>,
    pub reactions: Vec<Reaction>,
}

/// The message a row answers. Without a sender when it is not loaded.
#[derive(Debug, Clone, Serialize)]
pub struct Quote {
    pub sender: String,
    pub color: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub count: usize,
    /// We are among those who reacted.
    pub mine: bool,
    pub who: String,
}

pub(crate) fn local(t: SystemTime) -> chrono::DateTime<chrono::Local> {
    let ms = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0) as i64;
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
}

fn day_label(t: SystemTime) -> String {
    let d = local(t).date_naive();
    let today = chrono::Local::now().date_naive();
    if d == today {
        "Today".into()
    } else if Some(d) == today.pred_opt() {
        "Yesterday".into()
    } else {
        d.format("%A, %B %-d, %Y").to_string()
    }
}

fn is_chat(k: &LineKind) -> bool {
    matches!(k, LineKind::Privmsg | LineKind::Action | LineKind::Notice)
}

/// Spoken, not a notice.
fn is_speech(k: &LineKind) -> bool {
    matches!(k, LineKind::Privmsg | LineKind::Action)
}

fn kind_name(k: &LineKind) -> &'static str {
    match k {
        LineKind::Privmsg => "msg",
        LineKind::Action => "action",
        LineKind::Notice => "notice",
        LineKind::Join => "join",
        LineKind::Part { .. } | LineKind::Quit { .. } | LineKind::Kick { .. } => "leave",
        LineKind::Nick { .. } => "nick",
        LineKind::Topic => "topic",
        LineKind::Mode => "mode",
        LineKind::Server => "server",
        LineKind::Error => "error",
    }
}

/// Text for event lines, which carry no message body of their own.
fn event_text(l: &Line) -> String {
    let who = l.sender.as_deref().unwrap_or("");
    let opt = |r: &Option<String>| {
        r.as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| format!(" ({})", murk_proto::format::strip(r)))
            .unwrap_or_default()
    };
    match &l.kind {
        LineKind::Join => format!("{who} joined"),
        LineKind::Part { reason } => format!("{who} left{}", opt(reason)),
        LineKind::Quit { reason } => format!("{who} quit{}", opt(reason)),
        LineKind::Kick { target, reason } => format!("{target} was kicked by {who}{}", opt(reason)),
        LineKind::Nick { new } => format!("{who} is now known as {new}"),
        LineKind::Topic => format!("{who} changed the topic"),
        LineKind::Mode => format!("{who} set mode {}", l.text),
        _ => String::new(),
    }
}

/// Whether the unread divider goes above `b.lines[i]`: the first message from someone
/// else after the read marker. Local notes and joins after the marker do not count.
fn is_first_missed(b: &Buffer, i: usize) -> bool {
    let Some(m) = b.read_marker else { return false };
    let missed = |x: &Line| x.time > m && !x.own && is_chat(&x.kind);
    i > 0
        && missed(&b.lines[i])
        && !b
            .lines
            .range(..i)
            .rev()
            .take_while(|x| x.time > m)
            .any(missed)
}

/// What there is to read from `b.lines[i]` on, in one sentence.
fn digest(b: &Buffer, i: usize) -> String {
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut count = 0;
    let mut mentions = 0;
    let mut who: Vec<(&str, usize)> = Vec::new();
    for x in b.lines.range(i..) {
        if !is_speech(&x.kind) || x.own {
            continue;
        }
        count += 1;
        mentions += x.highlight as usize;
        let s = x.sender.as_deref().unwrap_or_default();
        match who.iter_mut().find(|(n, _)| *n == s) {
            Some((_, c)) => *c += 1,
            None => who.push((s, 1)),
        }
    }
    who.sort_by_key(|w| std::cmp::Reverse(w.1));
    let from = match who[..] {
        [] => String::new(),
        [(a, _)] => format!(" from {a}"),
        [(a, _), (b, _)] => format!(" from {a} and {b}"),
        [(a, _), (b, _), ref rest @ ..] => {
            let n = rest.len();
            format!(" from {a}, {b} and {n} other{}", plural(n))
        }
    };
    let mut s = format!("{count} new message{}{from}", plural(count));
    if mentions > 0 {
        s.push_str(&format!(
            "  \u{b7}  {mentions} mention{} you",
            plural(mentions)
        ));
    }
    s
}

/// The row for `b.lines[i]`. `me` is our nick.
pub fn row(b: &Buffer, i: usize, me: &str) -> Row {
    let l = &b.lines[i];
    // A run of membership lines shows once, as a summary on its last line.
    let (folded, summary) = murk_client::fold::fold_at(&b.lines, i);
    let prev = i.checked_sub(1).and_then(|p| b.lines.get(p));
    let t = local(l.time);
    let new_day = prev.is_none_or(|p| local(p.time).date_naive() != t.date_naive());
    let grouped = !new_day
        && prev.is_some_and(|p| {
            is_speech(&l.kind)
                && is_speech(&p.kind)
                && p.sender == l.sender
                && l.time.duration_since(p.time).unwrap_or_default() < GROUP_WINDOW
                && l.reply_to.is_none()
        });
    let unread = is_first_missed(b, i);
    let sender = l.sender.clone().unwrap_or_default();
    let reply = l.reply_to.as_deref().map(|id| match b.find_msgid(id) {
        Some(r) => Quote {
            sender: r.sender.clone().unwrap_or_default(),
            color: text::nick_color(r.sender.as_deref().unwrap_or("")),
            text: text::truncate(&murk_proto::format::strip(&r.text), 140),
        },
        None => Quote {
            sender: String::new(),
            color: "",
            text: "an earlier message".into(),
        },
    });
    let reactions = l
        .msgid
        .as_deref()
        .and_then(|id| b.reactions.get(id))
        .into_iter()
        .flatten()
        .map(|(e, who)| Reaction {
            emoji: e.clone(),
            count: who.len(),
            mine: who.iter().any(|w| w.eq_ignore_ascii_case(me)),
            who: who.join(", "),
        })
        .collect();
    // The network buffer reads as a log: server notices stay one compact line each.
    let log = b.name.is_none() && is_chat(&l.kind);
    let has_body =
        is_chat(&l.kind) || matches!(l.kind, LineKind::Topic | LineKind::Server | LineKind::Error);
    Row {
        kind: if log { "server" } else { kind_name(&l.kind) },
        initial: text::initial(&sender),
        color: if l.own {
            text::OWN
        } else {
            text::nick_color(&sender)
        },
        sender,
        body: if has_body {
            text::runs(&l.text)
        } else {
            Vec::new()
        },
        log,
        plain: murk_proto::format::strip(&l.text),
        summary: summary.is_some(),
        event: summary.unwrap_or_else(|| event_text(l)),
        folded,
        at: l.time,
        time: t.format("%H:%M").to_string(),
        stamp: t.format("%A, %B %-d %Y, %H:%M:%S").to_string(),
        day: day_label(l.time),
        new_day,
        grouped,
        unread,
        digest: if unread { digest(b, i) } else { String::new() },
        own: l.own,
        highlight: l.highlight,
        history: l.history,
        msgid: l.msgid.clone().unwrap_or_default(),
        reply,
        reactions,
    }
}

/// What a view shows of a conversation, to send it only what is new.
#[derive(Default, PartialEq, Clone, Debug)]
pub struct Shown {
    pub buffer: Option<(u32, Option<String>)>,
    rev: u64,
    len: usize,
    /// Cleared to have everything sent again.
    pub last: Option<(SystemTime, String)>,
}

/// How a view gets up to date, as indexes of lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Changes {
    /// Replace every row.
    pub reset: bool,
    /// Rows to add at the end.
    pub appended: Range<usize>,
    /// Rows to replace.
    pub changed: Vec<usize>,
}

/// How to get from `prev` to conversation `idx` as it is now. `dirty` holds msgids
/// whose reactions changed.
pub fn changes(app: &App, idx: usize, prev: &Shown, dirty: &[String]) -> (Shown, Changes) {
    let mut out = Changes::default();
    let Some(b) = app.buffers.get(idx) else {
        out.reset = prev.buffer.is_some();
        return (Shown::default(), out);
    };
    let shown = Shown {
        buffer: Some((b.network, b.name.clone())),
        rev: b.rev,
        len: b.lines.len(),
        last: b.lines.back().map(|l| (l.time, l.text.clone())),
    };
    if prev.buffer != shown.buffer || prev.last.is_none() {
        out.reset = true;
        return (shown, out);
    }
    if prev.rev == shown.rev {
        return (shown, out);
    }
    if prev.last != shown.last {
        // Find the last line the view has and send what follows it.
        let pos = b.lines.iter().rev().take(2000).position(|l| {
            prev.last
                .as_ref()
                .is_some_and(|(t, s)| *t == l.time && *s == l.text)
        });
        match pos {
            Some(n) if b.lines.len() >= prev.len => {
                let start = b.lines.len() - n;
                out.appended = start..b.lines.len();
                // The line before may have been the end of a membership run that now continues.
                let foldable =
                    |i: usize| b.lines.get(i).is_some_and(murk_client::fold::is_foldable);
                if start > 0 && foldable(start - 1) && foldable(start) {
                    out.changed.push(start - 1);
                }
            }
            _ => out.reset = true,
        }
    } else if prev.len != shown.len {
        out.reset = true;
    }
    if !out.reset {
        for id in dirty {
            out.changed
                .extend(b.lines.iter().rposition(|l| l.msgid.as_deref() == Some(id)));
        }
    }
    (shown, out)
}
