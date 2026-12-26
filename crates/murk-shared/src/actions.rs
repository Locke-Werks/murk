//! What a jump list offers besides conversations: themes, layouts, places and commands.

use crate::commands::Command;
use crate::{jump, themes};
use murk_client::App;
use murk_core::ConnState;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Action {
    /// What to do: `theme:<id>`, `layout:cozy`, `layout:compact`, `joins` (turn showing
    /// joins and parts on or off), `mentions`, `explore`, `search`, `settings`,
    /// `add-network`, `update`, or a command such as `/join`.
    pub id: String,
    pub title: String,
    /// Shown small beside the title.
    pub hint: String,
    /// Other words that find it.
    pub keywords: &'static [&'static str],
    /// Whether it would do something now. It is offered either way; a front end may
    /// leave it out or show it dimmed.
    pub applies: bool,
    /// See `jump::Entry`.
    pub weight: f64,
}

impl Action {
    /// To rank it among conversations with `jump::rank`.
    pub fn entry(&self) -> jump::Entry {
        jump::Entry {
            label: self.title.clone(),
            weight: self.weight,
        }
    }
}

/// Every action, with `commands` at the end (see `commands::all`). A front end drops
/// those it has no use for by their ids.
pub fn all(app: &App, commands: &[Command]) -> Vec<Action> {
    let ui = &app.config.ui;
    let action = |id: &str, title: &str, hint: &str, keywords, applies, weight| Action {
        id: id.into(),
        title: title.into(),
        hint: hint.into(),
        keywords,
        applies,
        weight,
    };
    const LOOKS: &str = "appearance";
    let place = jump::PLACE;
    let logged = app.store.is_some();
    let online = app
        .networks
        .values()
        .any(|n| n.state == ConnState::Connected);

    let mut v: Vec<Action> = themes::themes()
        .iter()
        .map(|t| Action {
            id: format!("theme:{}", t.id),
            title: format!("Theme: {}", t.name),
            hint: LOOKS.into(),
            keywords: if t.dark {
                &["colors", "colours", "dark"]
            } else {
                &["colors", "colours", "light"]
            },
            applies: themes::theme(&ui.theme).id != t.id,
            weight: 0.0,
        })
        .collect();
    let joins = if ui.show_joins_parts {
        "Hide joins and parts"
    } else {
        "Show joins and parts"
    };
    let version = concat!("Murk ", env!("CARGO_PKG_VERSION"));
    let compact = ui.layout == "compact";
    v.extend([
        action(
            "layout:cozy",
            "Layout: Cozy",
            LOOKS,
            &["avatars", "density"],
            compact,
            0.0,
        ),
        action(
            "layout:compact",
            "Layout: Compact",
            LOOKS,
            &["dense", "density"],
            !compact,
            0.0,
        ),
        action("joins", joins, LOOKS, &["quits", "leaves"], true, 0.0),
        action(
            "mentions",
            "Mentions",
            "everything that highlighted you",
            &["highlights", "pings"],
            logged,
            place,
        ),
        action(
            "explore",
            "Explore channels",
            "find somewhere to talk",
            &["browse", "list", "rooms"],
            online,
            place,
        ),
        action(
            "search",
            "Search messages",
            "full-text, every network",
            &["find", "log", "history"],
            logged,
            place,
        ),
        action(
            "settings",
            "Settings",
            "preferences",
            &["preferences", "options"],
            true,
            0.0,
        ),
        action(
            "add-network",
            "Add a network",
            "connect",
            &["connect", "server"],
            true,
            0.0,
        ),
        action(
            "update",
            "Check for updates",
            version,
            &["version", "upgrade"],
            true,
            0.0,
        ),
    ]);
    v.extend(commands.iter().map(|c| Action {
        id: format!("/{}", c.name),
        title: format!("/{}", c.name),
        hint: c.usage.clone(),
        keywords: &[],
        applies: true,
        weight: jump::COMMAND,
    }));
    v
}

/// Indexes of the actions that `query` finds, best first. Titles match and rank as in
/// `jump::rank`; those found only by the start of a keyword come after them.
pub fn filter(query: &str, actions: &[Action]) -> Vec<usize> {
    let query = query.trim();
    let entries: Vec<jump::Entry> = actions.iter().map(Action::entry).collect();
    let mut hits = jump::hits(query, &entries);
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut out: Vec<usize> = hits.into_iter().map(|(i, _)| i).collect();
    let typed = query.to_lowercase();
    for (i, a) in actions.iter().enumerate() {
        if !out.contains(&i) && a.keywords.iter().any(|k| k.starts_with(&typed)) {
            out.push(i);
        }
    }
    out
}

/// An entry of a jump list, by its index in the list it is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    Conversation(usize),
    Action(usize),
}

/// What to show for `query` in one list of conversations and actions, best first and
/// no more than fit. Actions found only by a keyword come last, as in `filter`. See
/// `typed_command` for when `query` is a command.
pub fn find(query: &str, conversations: &[jump::Entry], actions: &[Action]) -> Vec<Found> {
    let mut entries = conversations.to_vec();
    entries.extend(actions.iter().map(Action::entry));
    let found = |i: usize| match i.checked_sub(conversations.len()) {
        Some(a) => Found::Action(a),
        None => Found::Conversation(i),
    };
    let ranked = jump::rank(query.trim(), &entries);
    let mut out: Vec<Found> = ranked.into_iter().map(found).collect();
    for a in filter(query, actions).into_iter().map(Found::Action) {
        if out.len() < jump::SHOWN && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// The command line to run when `query` is one: then it is the only thing to offer.
pub fn typed_command(query: &str) -> Option<&str> {
    let query = query.trim();
    query.starts_with('/').then_some(query)
}
