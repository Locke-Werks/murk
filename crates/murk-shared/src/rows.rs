//! The lines of a conversation as rows: grouping, day breaks, the unread divider,
//! folded joins and parts, replies and reactions are decided here, so that a front
//! end only draws.

use crate::text::{self, Piece, Run};
use murk_client::{App, Buffer};
use murk_core::{Line, LineKind};
use serde::Serialize;
use std::collections::HashSet;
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

/// Text for event lines, which carry no message body of their own. Empty for others.
pub fn event_text(l: &Line) -> String {
    describe(&l.kind, l.sender.as_deref(), &l.text)
}

/// `event_text` from the parts of a line.
pub(crate) fn describe(kind: &LineKind, sender: Option<&str>, text: &str) -> String {
    let who = sender.unwrap_or("");
    let opt = |r: &Option<String>| {
        r.as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| format!(" ({})", murk_proto::format::strip(r)))
            .unwrap_or_default()
    };
    match kind {
        LineKind::Join => format!("{who} joined"),
        LineKind::Part { reason } => format!("{who} left{}", opt(reason)),
        LineKind::Quit { reason } => format!("{who} quit{}", opt(reason)),
        LineKind::Kick { target, reason } => format!("{target} was kicked by {who}{}", opt(reason)),
        LineKind::Nick { new } => format!("{who} is now known as {new}"),
        LineKind::Topic => format!("{who} changed the topic"),
        LineKind::Mode => format!("{who} set mode {text}"),
        _ => String::new(),
    }
}

/// The start of a message, without formatting and spoilers, to show where it is
/// answered.
pub fn snippet(text: &str) -> String {
    text::truncate(&text::conceal(text), 140)
}

/// The index of the line with this msgid, if it is loaded.
pub fn position_of(b: &Buffer, msgid: &str) -> Option<usize> {
    b.lines
        .iter()
        .rposition(|l| l.msgid.as_deref() == Some(msgid))
}

/// How many messages from others stand below the line numbered `serial` (see
/// `Buffer::serials`), for a button that jumps to them. When that line is gone, which
/// happens at the top or by clearing, every line left came after it.
pub fn new_since(b: &Buffer, serial: u64) -> usize {
    let Some(mut serials) = b.serials() else {
        return 0;
    };
    let from = serials.position(|s| s == serial).map_or(0, |i| i + 1);
    b.lines
        .range(from..)
        .filter(|l| !l.own && is_chat(&l.kind))
        .count()
}

/// Whether a message that just arrived calls for confetti. Never for replayed ones.
pub fn celebrates(row: &Row) -> bool {
    let text = row.plain.to_ascii_lowercase();
    let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let has = |what: &str, whole: bool| {
        text.match_indices(what).any(|(i, _)| {
            let before = i.checked_sub(1).and_then(|p| text.as_bytes().get(p));
            let after = text.as_bytes().get(i + what.len());
            !word(before) && !(whole && word(after))
        })
    };
    !row.history && (text.contains(['🎉', '🎊']) || has("party", true) || has("congrat", false))
}

/// The lines at `indexes` as text for the clipboard. Several messages keep when they
/// were sent and by whom, one alone is only its text. Joins and other lines without a
/// text of their own are left out.
pub fn copy_text(b: &Buffer, indexes: impl IntoIterator<Item = usize>) -> String {
    let indexes: Vec<usize> = indexes.into_iter().filter(|i| *i < b.lines.len()).collect();
    let several = indexes.len() > 1;
    let mut out = Vec::new();
    for i in indexes {
        let r = row(b, i, "");
        if r.folded && !r.new_day && !r.unread {
            continue;
        }
        let shown: String = r
            .body
            .iter()
            .flat_map(|run| &run.pieces)
            .map(|p| match p {
                Piece::Text(t) | Piece::Link(t) | Piece::Code(t) => t.as_str(),
            })
            .collect();
        let text = match r.kind {
            "server" if r.log && !r.sender.is_empty() => {
                format!("{}  {}  {shown}", r.time, r.sender)
            }
            "server" | "error" => format!("{}  {shown}", r.time),
            "action" => format!("\u{2022} {} {shown}", r.sender),
            "msg" | "notice" => shown,
            _ => r.plain,
        };
        if several && matches!(r.kind, "msg" | "action" | "notice") {
            out.push(format!("[{}] <{}> {text}", r.time, r.sender));
        } else if !text.is_empty() {
            out.push(text);
        }
    }
    out.join("\n")
}

/// Whether the unread divider goes above `b.lines[i]`: the first message from someone
/// else after the read marker. Local notes and joins after the marker do not count.
fn is_first_missed(b: &Buffer, i: usize) -> bool {
    let Some(m) = b.read_marker else { return false };
    let missed = |x: &Line| {
        x.time > m && !x.own && is_chat(&x.kind) && !murk_client::app::is_wrong_clock(x.time)
    };
    // All the way up: a slow clock among the missed ones does not start them anew.
    i > 0 && missed(&b.lines[i]) && !b.lines.range(..i).rev().any(missed)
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
            text: snippet(&r.text),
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
    /// The rows, by the numbers of their lines, and which of them have the divider.
    rows: Vec<u64>,
    divided: Vec<u64>,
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

/// Like `Changes`, for a view that can also take rows out and put them in between,
/// and so keeps its place when older lines arrive. In this order: remove `dropped`,
/// insert `inserted`, add `appended`, replace `changed`. All indexes are of the
/// lines as they are now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Updates {
    /// Replace every row.
    pub reset: bool,
    /// How many rows to remove at the top.
    pub dropped: usize,
    /// Rows to insert, from the top down.
    pub inserted: Vec<Range<usize>>,
    pub appended: Range<usize>,
    pub changed: Vec<usize>,
}

/// How to get from `prev` to conversation `idx` as it is now. `dirty` holds msgids
/// whose reactions changed. Older lines are a reset, which loses the reading place,
/// and lines gone from the top are not mentioned; `updates` does better.
pub fn changes(app: &App, idx: usize, prev: &Shown, dirty: &[String]) -> (Shown, Changes) {
    let (shown, u) = updates(app, idx, prev, dirty);
    if u.reset || !u.inserted.is_empty() {
        let out = Changes {
            reset: true,
            ..Default::default()
        };
        return (shown, out);
    }
    let out = Changes {
        reset: false,
        appended: u.appended,
        changed: u.changed,
    };
    (shown, out)
}

/// `changes` without a reset for lines that came or went anywhere else than at the end.
pub fn updates(app: &App, idx: usize, prev: &Shown, dirty: &[String]) -> (Shown, Updates) {
    let mut out = Updates::default();
    let Some(b) = app.buffers.get(idx) else {
        out.reset = prev.buffer.is_some();
        return (Shown::default(), out);
    };
    let buffer = Some((b.network, b.name.clone()));
    if prev.buffer == buffer && prev.last.is_some() && prev.rev == b.rev {
        return (prev.clone(), out);
    }
    let serials = b.serials().map(|s| s.collect::<Vec<u64>>());
    let known = serials.is_some();
    let rows = serials.unwrap_or_default();
    let shown = Shown {
        buffer,
        rev: b.rev,
        divided: (0..rows.len())
            .filter(|&i| is_first_missed(b, i))
            .map(|i| rows[i])
            .collect(),
        rows,
        last: b.lines.back().map(|l| (l.time, l.text.clone())),
    };
    if !known
        || prev.buffer != shown.buffer
        || prev.last.is_none()
        || !place(&prev.rows, &shown.rows, &mut out)
    {
        out = Updates {
            reset: true,
            ..Default::default()
        };
        return (shown, out);
    }

    let foldable = |i: usize| b.lines.get(i).is_some_and(murk_client::fold::is_foldable);
    // The line before may have been the end of a membership run that now continues.
    let start = out.appended.start;
    if !out.appended.is_empty() && start > 0 && foldable(start - 1) && foldable(start) {
        out.changed.push(start - 1);
    }
    let end_of_run = |mut i: usize| {
        while foldable(i) && foldable(i + 1) {
            i += 1;
        }
        i
    };
    for r in &out.inserted {
        // The neighbours may be grouped, folded or dated differently now.
        out.changed.extend(r.start.checked_sub(1));
        out.changed.push(r.end);
        // A run is summed up in its last line, and may be longer or shorter now.
        out.changed.push(end_of_run(r.end));
        // Answers can quote the message they answer once it is here.
        for i in 0..b.lines.len() {
            let id = b.lines[i].reply_to.as_deref();
            if id.is_some()
                && b.lines
                    .range(r.clone())
                    .any(|l| l.msgid.is_some() && l.msgid.as_deref() == id)
            {
                out.changed.push(i);
            }
        }
    }
    if out.dropped > 0 {
        out.changed.extend([0, end_of_run(0)]);
    }
    if out.dropped > 0 || !out.inserted.is_empty() {
        // The divider may have moved, and says how much there is to read.
        for id in prev.divided.iter().chain(&shown.divided) {
            out.changed.extend(shown.rows.iter().position(|r| r == id));
        }
    }
    for id in dirty {
        out.changed
            .extend(b.lines.iter().rposition(|l| l.msgid.as_deref() == Some(id)));
    }
    let new = |i: &usize| out.appended.contains(i) || out.inserted.iter().any(|r| r.contains(i));
    let mut changed: Vec<usize> = Vec::new();
    for i in std::mem::take(&mut out.changed) {
        if i < shown.rows.len() && !new(&i) && !changed.contains(&i) {
            changed.push(i);
        }
    }
    out.changed = changed;
    (shown, out)
}

/// Find where the rows `now` differ from `prev`. False when nothing is left of them,
/// or when they changed in another way than by lines dropped at the top and new ones.
fn place(prev: &[u64], now: &[u64], out: &mut Updates) -> bool {
    // Usually lines were only added at the end.
    if !now.starts_with(prev) {
        let have: HashSet<u64> = now.iter().copied().collect();
        out.dropped = prev.iter().take_while(|s| !have.contains(s)).count();
    }
    let mut left = prev[out.dropped..].iter().peekable();
    if left.peek().is_none() {
        return false;
    }
    let mut end = 0;
    for (i, s) in now.iter().enumerate() {
        if left.peek() == Some(&s) {
            left.next();
            end = i + 1;
        } else if left.peek().is_some() {
            match out.inserted.last_mut() {
                Some(r) if r.end == i => r.end = i + 1,
                _ => out.inserted.push(i..i + 1),
            }
        }
    }
    out.appended = end..now.len();
    left.next().is_none()
}
