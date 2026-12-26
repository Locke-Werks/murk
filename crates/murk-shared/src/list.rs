//! The list of conversations, the header above one, and the profile of a person.

use crate::text::{self, Run};
use murk_client::App;
use murk_core::{ConnState, Line, LineKind, Whois};
use serde::Serialize;
use std::collections::VecDeque;
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub index: usize,
    /// The channel or person, or the network for its own conversation.
    pub name: String,
    pub network: String,
    pub first_of_network: bool,
    pub server: bool,
    pub channel: bool,
    pub unread: u32,
    pub highlight: bool,
    pub joined: bool,
    /// connected, connecting or disconnected.
    pub state: &'static str,
    pub active: bool,
    /// Someone is typing there.
    pub typing: bool,
    pub muted: bool,
    pub notify: &'static str,
    /// Recent activity, see `pulse`.
    pub pulse: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct Header {
    pub title: String,
    pub network: String,
    pub topic: Vec<Run>,
    pub modes: String,
    /// server, channel, query or none.
    pub kind: &'static str,
    pub members: Vec<Member>,
    /// Our nick there.
    pub nick: String,
    pub typing: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub prefix: String,
    pub nick: String,
    pub initial: String,
    pub color: &'static str,
    pub away: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub nick: String,
    pub initial: String,
    pub color: &'static str,
    pub mask: String,
    pub realname: String,
    pub server: String,
    pub account: String,
    pub channels: Vec<String>,
    pub idle: String,
    pub online: String,
    pub away: String,
    pub operator: bool,
    pub secure: bool,
}

/// Chat volume over the last 30 minutes in 12 bins, oldest first, scaled 0..=8.
/// Empty when the buffer has been quiet, so idle rooms draw nothing.
pub fn pulse(lines: &VecDeque<Line>) -> Vec<u8> {
    const BINS: usize = 12;
    const SPAN: u64 = 30 * 60;
    let now = SystemTime::now();
    let mut bins = [0u32; BINS];
    for l in lines.iter().rev() {
        let Ok(age) = now.duration_since(l.time) else {
            continue;
        };
        let age = age.as_secs();
        if age >= SPAN {
            break;
        }
        if matches!(
            l.kind,
            LineKind::Privmsg | LineKind::Action | LineKind::Notice
        ) {
            bins[BINS - 1 - (age * BINS as u64 / SPAN) as usize] += 1;
        }
    }
    let max = *bins.iter().max().unwrap_or(&0);
    if max == 0 {
        return Vec::new();
    }
    // Scale against a floor so a single line does not look like a riot.
    let top = max.max(6);
    bins.iter()
        .map(|&n| ((n * 8).div_ceil(top)) as u8)
        .collect()
}

/// What `pulse` says, in words. Empty for an empty pulse: nothing for half an hour.
///
/// Its bins are two and a half minutes each. Empty ones at the end tell how long it has
/// been quiet, once that is five minutes. Otherwise the last two bins decide: at least
/// half of the full height, which is never less than three messages in one bin, is busy;
/// no more than half of an earlier bin that was busy is slowing down.
pub fn activity(pulse: &[u8]) -> &'static str {
    const BUSY: u8 = 4;
    let Some(last) = pulse.iter().rposition(|&n| n > 0) else {
        return "";
    };
    match pulse.len() - 1 - last {
        0 | 1 => {}
        2 | 3 => return "quiet for five minutes",
        4..=7 => return "quiet for ten minutes",
        _ => return "quiet for twenty minutes",
    }
    let (earlier, recent) = pulse.split_at(pulse.len().saturating_sub(2));
    let top = |bins: &[u8]| bins.iter().copied().max().unwrap_or(0);
    let (earlier, recent) = (top(earlier), top(recent));
    if recent >= BUSY {
        "busy now"
    } else if earlier >= BUSY && recent * 2 <= earlier {
        "slowing down"
    } else {
        "a few messages"
    }
}

/// What waits in all conversations together, for a badge on the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Totals {
    pub unread: u32,
    /// How many of the unread messages mention us.
    pub mentions: u32,
    /// The unread messages that mention us or were written to us alone. With
    /// `Options::count_missed` that includes what came while we were away, also after
    /// a restart, so it can stand on the button that opens the mentions.
    pub for_us: u32,
    /// Conversations that ask for attention.
    pub highlighted: usize,
}

/// Muted conversations count for nothing here, even when somebody mentioned us there.
/// Those on screen have nothing unread, see `App::set_views`.
pub fn totals(app: &App) -> Totals {
    let mut t = Totals::default();
    for (i, b) in app.buffers.iter().enumerate() {
        if app.is_muted(i) {
            continue;
        }
        t.unread += b.unread;
        t.for_us += b.mentions;
        t.highlighted += b.highlighted as usize;
        // The lines that were counted in `unread` are the last ones of their kind.
        t.mentions += b
            .lines
            .iter()
            .rev()
            .filter(|l| {
                !l.own
                    && !l.history
                    && matches!(
                        l.kind,
                        LineKind::Privmsg | LineKind::Action | LineKind::Notice
                    )
            })
            .take(b.unread as usize)
            .filter(|l| l.highlight)
            .count() as u32;
    }
    t
}

/// Every conversation, in the order of `App::buffers`.
pub fn conversations(app: &App) -> Vec<Conversation> {
    let mut last_net = None;
    let one = |(i, b): (usize, &murk_client::Buffer)| {
        let net = app.networks.get(&b.network);
        let network = net.map(|n| n.name.clone()).unwrap_or_default();
        let first_of_network = last_net.replace(b.network) != Some(b.network);
        Conversation {
            index: i,
            name: b.name.clone().unwrap_or_else(|| network.clone()),
            network,
            first_of_network,
            server: b.name.is_none(),
            channel: b.is_channel_like(),
            unread: b.unread,
            highlight: b.highlighted,
            joined: b.joined || b.name.is_none() || !b.is_channel_like(),
            state: match net.map(|n| n.state) {
                Some(ConnState::Connected) => "connected",
                Some(ConnState::Connecting | ConnState::Registering) => "connecting",
                _ => "disconnected",
            },
            active: i == app.active,
            typing: !b.typing.is_empty(),
            muted: app.is_muted(i),
            notify: app.notify_level(i).name(),
            pulse: pulse(&b.lines),
        }
    };
    app.buffers.iter().enumerate().map(one).collect()
}

/// What goes above and beside conversation `idx`.
pub fn header(app: &App, idx: usize) -> Header {
    let Some(b) = app.buffers.get(idx) else {
        return Header {
            kind: "none",
            ..Default::default()
        };
    };
    let net = app.networks.get(&b.network);
    let network = net.map(|n| n.name.clone()).unwrap_or_default();
    let mut h = Header {
        title: b.name.clone().unwrap_or_else(|| network.clone()),
        network,
        kind: if b.name.is_none() {
            "server"
        } else if b.is_channel_like() {
            "channel"
        } else {
            "query"
        },
        nick: net.map(|n| n.nick.clone()).unwrap_or_default(),
        ..Default::default()
    };
    if b.name.is_none()
        && let Some(n) = net
        && n.state == ConnState::Disconnected
    {
        h.topic = text::plain(match &n.detail {
            Some(d) => format!("Disconnected: {d}"),
            None => "Disconnected".into(),
        });
    }
    if let Some(name) = &b.name {
        app.engine.with_state(b.network, |s| {
            let ch = s.channel(name);
            if let Some(t) = ch.and_then(|c| c.topic.as_deref()) {
                h.topic = text::runs(t);
            }
            if let Some(c) = ch.filter(|c| !c.modes.is_empty()) {
                h.modes = format!("+{}", c.modes);
            }
            h.members = s
                .sorted_members(name)
                .into_iter()
                .map(|m| Member {
                    prefix: m.highest_prefix().map(String::from).unwrap_or_default(),
                    initial: text::initial(&m.nick),
                    color: text::nick_color(&m.nick),
                    away: m.away,
                    nick: m.nick,
                })
                .collect();
        });
    }
    let mut who: Vec<&str> = b.typing.keys().map(String::as_str).collect();
    who.sort();
    h.typing = match who[..] {
        [] => String::new(),
        [a] => format!("{a} is typing"),
        [a, b] => format!("{a} and {b} are typing"),
        _ => format!("{} people are typing", who.len()),
    };
    h
}

/// A WHOIS answer. `now` is Unix time.
pub fn profile(w: Whois, now: u64) -> Profile {
    let since = |d: u64| match d {
        0..60 => format!("{d}s"),
        60..3600 => format!("{}m", d / 60),
        3600..86400 => format!("{}h {}m", d / 3600, (d % 3600) / 60),
        _ => format!("{}d {}h", d / 86400, (d % 86400) / 3600),
    };
    Profile {
        initial: text::initial(&w.nick),
        color: text::nick_color(&w.nick),
        mask: format!("{}@{}", w.user, w.host),
        realname: murk_proto::format::strip(&w.realname),
        server: w.server,
        account: w.account.unwrap_or_default(),
        channels: w.channels,
        idle: w.idle_secs.map(since).unwrap_or_default(),
        online: w
            .signon
            .map(|s| since(now.saturating_sub(s)))
            .unwrap_or_default(),
        away: w.away.unwrap_or_default(),
        operator: w.operator,
        secure: w.secure,
        nick: w.nick,
    }
}
