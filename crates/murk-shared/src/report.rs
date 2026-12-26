//! What to pass on about a message somebody wants to report, and what to do about its
//! sender. Nothing here sends anything.

use murk_client::{App, Buffer};
use murk_core::{Line, LineKind, NetworkId};
use murk_store::Position;
use std::fmt::Write;
use std::time::SystemTime;

/// Log lines read at once while looking for one of ours.
const PAGE: u32 = 500;

/// How to name a line of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which<'a> {
    /// Its number in `Buffer::serials`.
    Serial(u64),
    Msgid(&'a str),
}

/// A message near the reported one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quoted {
    pub time: String,
    pub nick: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub network: String,
    /// The server's host name.
    pub server: String,
    /// The channel, or the person in a private conversation.
    pub conversation: String,
    /// Our own nick.
    pub reporter: String,
    /// In UTC, like "2026-03-01 12:00:00 UTC".
    pub time: String,
    pub msgid: Option<String>,
    pub sender: String,
    /// `nick!user@host`. Unknown for messages from the log, which does not keep it:
    /// whoever has the nick now may be somebody else.
    pub mask: Option<String>,
    pub text: String,
    /// Oldest first.
    pub before: Vec<Quoted>,
    pub after: Vec<Quoted>,
}

fn is_message(l: &Line) -> bool {
    l.sender.is_some()
        && matches!(
            l.kind,
            LineKind::Privmsg | LineKind::Action | LineKind::Notice
        )
}

fn utc(t: SystemTime) -> String {
    crate::rows::local(t)
        .to_utc()
        .format("%Y-%m-%d %H:%M:%S UTC")
        .to_string()
}

fn said(l: &Line) -> String {
    let text = murk_proto::format::strip(&l.text);
    match l.kind {
        LineKind::Action => format!("* {} {text}", l.sender.as_deref().unwrap_or_default()),
        _ => text,
    }
}

fn quoted(l: &Line) -> Quoted {
    Quoted {
        time: utc(l.time),
        nick: l.sender.clone().unwrap_or_default(),
        text: said(l),
    }
}

/// Describe a message with up to `context` messages before and after it. Only messages
/// count and are quoted: other lines may be output of our own commands, which is
/// nobody's business. `None` for a line that is no message or is not loaded.
pub fn report(app: &App, idx: usize, which: Which, context: usize) -> Option<Report> {
    let buf = app.buffers.get(idx)?;
    let conversation = buf.name.clone()?;
    let at = match which {
        Which::Serial(n) => buf.serials()?.position(|s| s == n)?,
        Which::Msgid(id) => buf
            .lines
            .iter()
            .rposition(|l| l.msgid.as_deref() == Some(id))?,
    };
    let line = &buf.lines[at];
    if !is_message(line) {
        return None;
    }
    let sender = line.sender.clone()?;
    let network = app.networks.get(&buf.network)?;
    let mut before: Vec<Quoted> = buf
        .lines
        .range(..at)
        .rev()
        .filter(|l| is_message(l))
        .take(context)
        .map(quoted)
        .collect();
    before.reverse();
    Some(Report {
        network: network.name.clone(),
        // A network that is not in the configuration is named after its host.
        server: app
            .config
            .network(&network.name)
            .map_or_else(|| network.name.clone(), |n| n.host.clone()),
        conversation,
        reporter: network.nick.clone(),
        time: utc(line.time),
        msgid: line.msgid.clone(),
        mask: line.sender_host.as_ref().map(|h| format!("{sender}!{h}")),
        sender,
        text: said(line),
        before,
        after: buf
            .lines
            .range(at + 1..)
            .filter(|l| is_message(l))
            .take(context)
            .map(quoted)
            .collect(),
    })
}

/// The report as a plain message. Further lines of a quoted text are indented, so that
/// nobody can write a message that looks like a part of the report.
pub fn text(r: &Report, reason: &str) -> String {
    let inner = |s: &str| s.lines().collect::<Vec<_>>().join("\n    ");
    let mut out = String::new();
    let mut field = |name: &str, value: &str| {
        let _ = writeln!(out, "{name}: {}", inner(value));
    };
    if !reason.trim().is_empty() {
        field("Reason", reason.trim());
    }
    field("Network", &format!("{} ({})", r.network, r.server));
    field("Conversation", &r.conversation);
    field("Reported by", &r.reporter);
    field("Sender", r.mask.as_deref().unwrap_or(&r.sender));
    field("Time", &r.time);
    if let Some(id) = &r.msgid {
        field("Message id", id);
    }
    field("Message", &r.text);
    for (title, lines) in [("Before it", &r.before), ("After it", &r.after)] {
        if !lines.is_empty() {
            let _ = writeln!(out, "\n{title}:");
        }
        for q in lines {
            let _ = writeln!(out, "  [{}] <{}> {}", q.time, q.nick, inner(&q.text));
        }
    }
    out
}

/// Somebody a report can go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub nick: String,
    /// The symbol of their rank, such as `@`.
    pub prefix: char,
    pub away: bool,
    pub bot: bool,
}

/// The operators of a channel who are in it, from half-operators up: people who are
/// here, then people who are away, then bots, each by rank. We are not among them, but
/// the person to report may be.
///
/// Empty for a private conversation. It is a matter for the operators of the network,
/// and a client cannot know who they are: the network's website or its help channel
/// tells.
pub fn recipients(app: &App, idx: usize) -> Vec<Recipient> {
    let Some((network, channel)) = app
        .buffers
        .get(idx)
        .and_then(|b| Some((b.network, b.name.as_deref()?)))
    else {
        return Vec::new();
    };
    app.engine
        .with_state(network, |s| {
            let modes = &s.isupport.prefix_modes;
            let rank_of = |mode| modes.iter().position(|(m, _)| *m == mode);
            let Some(lowest) = rank_of('h').or_else(|| rank_of('o')) else {
                return Vec::new();
            };
            // Sorted by rank already, and sorting again keeps that order.
            let mut v: Vec<Recipient> = s
                .sorted_members(channel)
                .into_iter()
                .filter(|m| !s.is_me(&m.nick))
                .filter_map(|m| {
                    let prefix = m.highest_prefix()?;
                    (s.isupport.prefix_rank(prefix)? <= lowest).then_some(Recipient {
                        nick: m.nick,
                        prefix,
                        away: m.away,
                        bot: m.bot,
                    })
                })
                .collect();
            v.sort_by_key(|r| (r.bot, r.away));
            v
        })
        .unwrap_or_default()
}

/// Ways to ignore somebody: by nick, and by host when it is known, which also holds
/// after a change of nick but may catch others behind the same host. `host` may be
/// `user@host`, as in `Line::sender_host`.
///
/// Neither matches a message that came without a `user@host`; the bare nick, which is
/// a mask too, does.
pub fn masks(nick: &str, host: Option<&str>) -> Vec<String> {
    let host = host
        .map(|h| h.rsplit_once('@').map_or(h, |(_, h)| h))
        .filter(|h| !h.is_empty());
    std::iter::once(format!("{nick}!*@*"))
        .chain(host.map(|h| format!("*!*@{h}")))
        .collect()
}

/// What `ignore` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "keep it to offer taking the ignore back"]
pub struct Undo {
    mask: String,
    /// False when the mask was on the list before.
    added: bool,
}

/// Ignore whoever `mask` matches from now on, and save. What they said stays.
pub fn ignore(app: &mut App, mask: &str) -> Undo {
    let known = app
        .config
        .ignore
        .iter()
        .any(|m| m.eq_ignore_ascii_case(mask));
    if !known {
        app.config.ignore.push(mask.to_string());
        save(app);
    }
    Undo {
        mask: mask.to_string(),
        added: !known,
    }
}

/// Take back what `ignore` did, and save. A mask that was on the list before stays.
/// Messages that came meanwhile are lost: they were not logged.
pub fn undo(app: &mut App, undo: Undo) {
    if undo.added {
        app.config
            .ignore
            .retain(|m| !m.eq_ignore_ascii_case(&undo.mask));
        save(app);
    }
}

fn save(app: &mut App) {
    if let Some(p) = &app.config_path
        && let Err(e) = app.config.save(p)
    {
        app.set_status(format!("Could not save settings: {e}"));
    }
}

/// Whether media from `sender` should be covered until the user asks for it: they are
/// no friend, and we have never written to them in private. `in_channels` applies the
/// same to what is posted in channels.
///
/// This may read the log, so keep the answer rather than asking for every frame.
pub fn covered(app: &App, idx: usize, sender: &str, in_channels: bool) -> bool {
    let Some(buf) = app.buffers.get(idx) else {
        return false;
    };
    let Some(name) = &buf.name else {
        return false;
    };
    let me = app.networks.get(&buf.network).map(|n| n.nick.as_str());
    if me.is_some_and(|me| me.eq_ignore_ascii_case(sender)) {
        return false;
    }
    let person = match buf.is_channel_like() {
        true if !in_channels => return false,
        true => sender,
        false => name,
    };
    let friend = app
        .config
        .ui
        .friends
        .iter()
        .any(|f| f.eq_ignore_ascii_case(sender));
    !friend && !have_written(app, buf.network, person)
}

fn have_written(app: &App, network: NetworkId, person: &str) -> bool {
    let ours = |b: &Buffer| b.lines.iter().any(|l| l.own && is_message(l));
    if app
        .find(network, Some(person))
        .is_some_and(|i| ours(&app.buffers[i]))
    {
        return true;
    }
    let (Some(store), Some(net)) = (&app.store, app.networks.get(&network)) else {
        return false;
    };
    let mut before = None;
    while let Ok(page) = store.page_before(&net.name, person, before, PAGE) {
        let own = page.iter().any(|l| {
            l.own
                && matches!(
                    l.kind,
                    LineKind::Privmsg | LineKind::Action | LineKind::Notice
                )
        });
        if own {
            return true;
        }
        match page.first() {
            Some(oldest) if page.len() == PAGE as usize => {
                before = Some(Position::new(oldest.time, oldest.id));
            }
            _ => break,
        }
    }
    false
}
