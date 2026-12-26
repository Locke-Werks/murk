//! What the window shows, as the JSON and rich text QML takes. What to show is
//! decided in murk-shared.

use crate::html;
use murk_client::{App, Buffer};
use murk_shared::actions::{self, Found};
use murk_shared::commands::Command;
use murk_shared::rows::{self, Shown};
use murk_shared::text::{self, Piece};
use murk_shared::{compose, jump, list, log};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Changes {
    pub reset: Option<Vec<Value>>,
    /// Rows to remove at the top, before anything else.
    pub dropped: usize,
    /// Rows to insert and where, from the top down.
    pub inserted: Vec<(usize, Vec<Value>)>,
    pub appended: Option<Vec<Value>>,
    pub changed: Vec<(i32, Value)>,
}

/// The view object for `b.lines[i]`.
pub fn line(b: &Buffer, i: usize, me: &str) -> Value {
    let row = rows::row(b, i, me);
    let whole = |body: String| match row.log && !row.sender.is_empty() {
        true => format!("<b>{}</b>&nbsp; {body}", html::escape(&row.sender)),
        false => body,
    };
    let mut v = json!(row);
    if rows::celebrates(&row) {
        v["celebrate"] = true.into();
    }
    let runs = text::spoilers(row.body.clone());
    if runs.iter().any(|r| r.spoiler) {
        let (covered, masked) = html::cover(&runs);
        v["body"] = whole(covered).into();
        v["spoiler"] = json!({
            // For when it was clicked.
            "body": whole(html::render(&runs)),
            "plain": runs.iter().flat_map(|r| &r.pieces).map(Piece::text).collect::<String>(),
            // To quote it, and to look for links.
            "concealed": text::conceal(&b.lines[i].text),
            "masked": masked,
        });
    } else {
        v["body"] = whole(html::render(&row.body)).into();
    }
    v
}

/// The message being written as it will look, or nothing if that is no different.
pub fn preview(text: &str) -> String {
    let lines = compose::preview(text).unwrap_or_default();
    let lines: Vec<String> = lines.iter().map(|l| html::render(l)).collect();
    lines.join("<br>")
}

/// What the palette offers for what was typed: `[{id, title, hint, kind}]`.
pub fn palette(app: &App, commands: &[Command], query: &str) -> Value {
    if let Some(command) = actions::typed_command(query) {
        let title = format!("Run {command}");
        return json!([{ "id": command, "title": title, "hint": "command", "kind": "run" }]);
    }
    let talks = list::conversations(app);
    let entries: Vec<jump::Entry> = talks
        .iter()
        .map(|c| jump::Entry {
            label: c.name.clone(),
            weight: jump::weight(&app.buffers[c.index]),
        })
        .collect();
    let actions = actions::all(app, commands);
    actions::find(query, &entries, &actions)
        .into_iter()
        .map(|f| match f {
            Found::Action(i) => {
                let a = &actions[i];
                json!({ "id": a.id, "title": a.title, "hint": a.hint, "kind": "action" })
            }
            Found::Conversation(i) => {
                let c = &talks[i];
                let (kind, hint) = match (c.server, c.channel) {
                    (true, _) => ("server", "network"),
                    (_, true) => ("channel", c.network.as_str()),
                    _ => ("query", c.network.as_str()),
                };
                json!({ "id": format!("buffer:{}", c.index), "title": c.name, "hint": hint, "kind": kind })
            }
        })
        .collect()
}

pub fn changes(app: &App, prev: &Shown, dirty: &[String]) -> (Shown, Changes) {
    let (shown, c) = rows::updates(app, app.active, prev, dirty);
    let mut out = Changes::default();
    let Some(b) = app.buffers.get(app.active) else {
        out.reset = c.reset.then(Vec::new);
        return (shown, out);
    };
    let me = app
        .networks
        .get(&b.network)
        .map(|n| n.nick.as_str())
        .unwrap_or_default();
    if c.reset {
        out.reset = Some((0..b.lines.len()).map(|i| line(b, i, me)).collect());
    } else {
        out.dropped = c.dropped;
        out.inserted = c
            .inserted
            .into_iter()
            .map(|r| (r.start, r.map(|i| line(b, i, me)).collect()))
            .collect();
        out.appended = Some(c.appended.map(|i| line(b, i, me)).collect());
        out.changed = c
            .changed
            .into_iter()
            .map(|i| (i as i32, line(b, i, me)))
            .collect();
    }
    (shown, out)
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

pub fn header(app: &App) -> Header {
    let h = list::header(app, app.active);
    Header {
        title: h.title,
        network: h.network,
        topic: html::render(&h.topic),
        modes: h.modes,
        kind: h.kind,
        nicks: json!(h.members),
        nick: h.nick,
        typing: h.typing,
    }
}

/// A WHOIS answer for the profile card. `now` is Unix time.
pub fn profile(w: murk_core::Whois, now: u64) -> Value {
    json!(list::profile(w, now))
}

pub fn buffer_list(app: &App) -> Value {
    json!(list::conversations(app))
}

/// Logged lines for the search and mentions views.
pub fn stored(hits: &[murk_store::Stored], query: Option<&str>) -> Value {
    log::entries(hits, query)
        .into_iter()
        .map(|e| {
            let mut v = json!(e);
            v["html"] = e
                .text
                .iter()
                .map(|(t, hit)| match (html::escape(t), hit) {
                    (t, true) => format!("<b><u>{t}</u></b>"),
                    (t, false) => t,
                })
                .collect::<String>()
                .into();
            v
        })
        .collect()
}
