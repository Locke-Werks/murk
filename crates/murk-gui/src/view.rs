//! What the window shows, computed from the client state without touching Qt.

use crate::{html, model};
use murk_client::App;
use murk_core::{ConnState, Whois};
use serde_json::{Value, json};
use std::time::SystemTime;

/// What the view currently shows, to send appends instead of full resets.
#[derive(Default, PartialEq, Clone, Debug)]
pub struct Shown {
    pub buffer: Option<(u32, Option<String>)>,
    pub rev: u64,
    pub len: usize,
    pub last: Option<(SystemTime, String)>,
}

#[derive(Default)]
pub struct Changes {
    pub reset: Option<Vec<Value>>,
    pub appended: Option<Vec<Value>>,
    pub changed: Vec<(i32, Value)>,
}

/// Header, member list and typing notice of the active conversation.
pub struct Header {
    pub title: String,
    pub network: String,
    pub topic: String,
    pub modes: String,
    pub kind: &'static str,
    pub nicks: Value,
    pub nick: String,
    pub typing: String,
}

/// Chat volume over the last 30 minutes in 12 bins, oldest first, scaled 0..=8.
/// Empty when the buffer has been quiet, so idle rooms draw nothing.
fn pulse(lines: &std::collections::VecDeque<murk_core::Line>) -> Vec<u8> {
    use murk_core::LineKind;
    const BINS: usize = 12;
    const SPAN: u64 = 30 * 60;
    let now = std::time::SystemTime::now();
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

pub fn buffer_list(app: &App) -> Value {
    let mut list = Vec::new();
    let mut last_net = None;
    for (i, b) in app.buffers.iter().enumerate() {
        let net = app.networks.get(&b.network);
        let net_name = net.map(|n| n.name.clone()).unwrap_or_default();
        list.push(json!({
            "index": i,
            "name": b.name.clone().unwrap_or_else(|| net_name.clone()),
            "network": net_name,
            "firstOfNetwork": last_net != Some(b.network),
            "server": b.name.is_none(),
            "channel": b.is_channel_like(),
            "unread": b.unread,
            "highlight": b.highlighted,
            "joined": b.joined || b.name.is_none() || !b.is_channel_like(),
            "state": match net.map(|n| n.state) {
                Some(ConnState::Connected) => "connected",
                Some(ConnState::Connecting) | Some(ConnState::Registering) => "connecting",
                _ => "disconnected",
            },
            "active": i == app.active,
            "typing": !b.typing.is_empty(),
            "muted": app.is_muted(i),
            "notify": app.notify_level(i).name(),
            "pulse": pulse(&b.lines),
        }));
        last_net = Some(b.network);
    }
    Value::Array(list)
}

pub fn header(app: &App) -> Header {
    let mut h = Header {
        title: String::new(),
        network: String::new(),
        topic: String::new(),
        modes: String::new(),
        kind: "none",
        nicks: Value::Array(vec![]),
        nick: String::new(),
        typing: String::new(),
    };
    let Some(b) = app.buffers.get(app.active) else {
        return h;
    };
    let net = app.networks.get(&b.network);
    h.nick = net.map(|n| n.nick.clone()).unwrap_or_default();
    h.network = net.map(|n| n.name.clone()).unwrap_or_default();
    h.kind = if b.name.is_none() {
        "server"
    } else if b.is_channel_like() {
        "channel"
    } else {
        "query"
    };
    h.title = match (&b.name, net) {
        (Some(n), _) => n.clone(),
        (None, Some(net)) => net.name.clone(),
        (None, None) => String::new(),
    };
    if b.name.is_none()
        && let Some(n) = net
        && n.state == ConnState::Disconnected
    {
        h.topic = match &n.detail {
            Some(d) => format!("Disconnected: {}", html::escape(d)),
            None => "Disconnected".into(),
        };
    }
    if let Some(name) = &b.name {
        let st = app.engine.with_state(b.network, |s| {
            let ch = s.channel(name);
            let topic = ch.and_then(|c| c.topic.clone());
            let modes = ch.map(|c| c.modes.clone()).unwrap_or_default();
            let members: Vec<_> = s
                .sorted_members(name)
                .into_iter()
                .map(|m| {
                    json!({
                        "prefix": m.highest_prefix().map(String::from).unwrap_or_default(),
                        "nick": m.nick,
                        "initial": model::initial(&m.nick),
                        "color": html::nick_color(&m.nick),
                        "away": m.away,
                    })
                })
                .collect();
            (topic, modes, members)
        });
        if let Some((t, m, list)) = st {
            h.topic = t.map(|t| html::styled(&t)).unwrap_or_default();
            h.modes = if m.is_empty() { m } else { format!("+{m}") };
            h.nicks = Value::Array(list);
        }
    }
    if !b.typing.is_empty() {
        let mut who: Vec<&str> = b.typing.keys().map(String::as_str).collect();
        who.sort();
        h.typing = match who.len() {
            1 => format!("{} is typing", who[0]),
            2 => format!("{} and {} are typing", who[0], who[1]),
            n => format!("{n} people are typing"),
        };
    }
    h
}

/// How to get from what the view shows to the active conversation as it is now.
/// `dirty` holds msgids whose reactions changed.
pub fn changes(app: &App, prev: &Shown, dirty: &[String]) -> (Shown, Changes) {
    let mut out = Changes::default();
    let Some(b) = app.buffers.get(app.active) else {
        if prev.buffer.is_some() {
            out.reset = Some(vec![]);
        }
        return (Shown::default(), out);
    };
    let shown = Shown {
        buffer: Some((b.network, b.name.clone())),
        rev: b.rev,
        len: b.lines.len(),
        last: b.lines.back().map(|l| (l.time, l.text.clone())),
    };
    let me = app
        .networks
        .get(&b.network)
        .map(|n| n.nick.as_str())
        .unwrap_or_default();
    let all = || {
        (0..b.lines.len())
            .map(|i| model::line(b, i, me))
            .collect::<Vec<_>>()
    };
    if prev.buffer != shown.buffer || prev.last.is_none() {
        out.reset = Some(all());
    } else if prev.rev != shown.rev {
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
                    out.appended = Some(
                        (start..b.lines.len())
                            .map(|i| model::line(b, i, me))
                            .collect::<Vec<_>>(),
                    );
                    // The line before may have been the end of a membership run that now continues.
                    if start > 0
                        && start < b.lines.len()
                        && murk_client::fold::is_foldable(&b.lines[start - 1])
                        && murk_client::fold::is_foldable(&b.lines[start])
                    {
                        out.changed
                            .push(((start - 1) as i32, model::line(b, start - 1, me)));
                    }
                }
                _ => out.reset = Some(all()),
            }
        } else if prev.len != shown.len {
            out.reset = Some(all());
        }
        if out.reset.is_none() {
            for id in dirty {
                if let Some(i) = b.lines.iter().rposition(|l| l.msgid.as_deref() == Some(id)) {
                    out.changed.push((i as i32, model::line(b, i, me)));
                }
            }
        }
    }
    (shown, out)
}

/// Logged lines for the search and mentions views. Matches of `query` words are marked.
pub fn stored(hits: &[murk_store::Stored], query: Option<&str>) -> Value {
    let words: Vec<String> = query
        .map(|q| {
            q.split_whitespace()
                .map(|w| w.trim_matches('"').to_lowercase())
                .filter(|w| w.len() > 1)
                .collect()
        })
        .unwrap_or_default();
    let mark = |text: &str| -> String {
        let plain = murk_proto::format::strip(text);
        if words.is_empty() {
            return html::escape(&plain);
        }
        // Mark case-insensitively on char boundaries of the original text.
        let lower = plain.to_lowercase();
        if lower.len() != plain.len() {
            return html::escape(&plain);
        }
        let mut out = String::new();
        let mut i = 0;
        while i < plain.len() {
            let hit = words.iter().find(|w| {
                lower[i..].starts_with(w.as_str()) && plain.is_char_boundary(i + w.len())
            });
            match hit {
                Some(w) => {
                    out.push_str(&format!(
                        "<b><u>{}</u></b>",
                        html::escape(&plain[i..i + w.len()])
                    ));
                    i += w.len();
                }
                None => {
                    let c = plain[i..].chars().next().unwrap();
                    out.push_str(&html::escape(&c.to_string()));
                    i += c.len_utf8();
                }
            }
        }
        out
    };
    let v: Vec<_> = hits
        .iter()
        .map(|s| {
            let sender = s.sender.clone().unwrap_or_default();
            let ms = s
                .time
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let t = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap_or_default()
                .with_timezone(&chrono::Local);
            json!({
                "network": s.network,
                "buffer": s.buffer,
                "sender": sender,
                "initial": model::initial(&sender),
                "color": html::nick_color(&sender),
                "html": mark(&s.text),
                "when": t.format("%b %-d, %H:%M").to_string(),
            })
        })
        .collect();
    v.into()
}

/// A WHOIS answer for the profile card. `now` is Unix time.
pub fn profile(w: Whois, now: u64) -> Value {
    let since = |secs: u64| {
        let d = secs;
        match d {
            0..60 => format!("{d}s"),
            60..3600 => format!("{}m", d / 60),
            3600..86400 => format!("{}h {}m", d / 3600, (d % 3600) / 60),
            _ => format!("{}d {}h", d / 86400, (d % 86400) / 3600),
        }
    };
    json!({
        "nick": w.nick,
        "initial": model::initial(&w.nick),
        "color": html::nick_color(&w.nick),
        "mask": format!("{}@{}", w.user, w.host),
        "realname": murk_proto::format::strip(&w.realname),
        "server": w.server,
        "account": w.account.unwrap_or_default(),
        "channels": w.channels,
        "idle": w.idle_secs.map(since).unwrap_or_default(),
        "online": w.signon.map(|s| since(now.saturating_sub(s))).unwrap_or_default(),
        "away": w.away.unwrap_or_default(),
        "operator": w.operator,
        "secure": w.secure,
    })
}
