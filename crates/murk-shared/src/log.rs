//! Logged lines for the search and mentions lists.

use crate::text;
use murk_store::{Position, Store, Stored};
use serde::Serialize;

/// Text, and whether it matched the search.
pub type Marked = (String, bool);

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub network: String,
    pub buffer: String,
    pub sender: String,
    pub initial: String,
    pub color: &'static str,
    pub when: String,
    #[serde(skip)]
    pub text: Vec<Marked>,
}

/// Entries for `hits`. With the `query` that found them, its words are marked.
pub fn entries(hits: &[Stored], query: Option<&str>) -> Vec<Entry> {
    let words: Vec<String> = query
        .map(|q| {
            q.split_whitespace()
                .map(|w| w.trim_matches('"').to_lowercase())
                .filter(|w| w.len() > 1)
                .collect()
        })
        .unwrap_or_default();
    hits.iter()
        .map(|s| {
            let sender = s.sender.clone().unwrap_or_default();
            Entry {
                network: s.network.clone(),
                buffer: s.buffer.clone(),
                initial: text::initial(&sender),
                color: text::nick_color(&sender),
                sender,
                when: crate::rows::local(s.time)
                    .format("%b %-d, %H:%M")
                    .to_string(),
                text: mark(&s.text, &words),
            }
        })
        .collect()
}

/// What happened, for a logged join, topic or other event. Empty for messages.
pub fn event_text(s: &Stored) -> String {
    crate::rows::describe(&s.kind, s.sender.as_deref(), &s.text)
}

/// The log around the line at `at`, to open a search result in its place: up to
/// `before` lines, the line itself if it is there, and up to `after` lines, oldest
/// first. For a line found by a search, `at` is `Position::new(s.time, s.id)`; with a
/// time and id 0 the lines on both sides of that moment are returned.
pub fn around(
    store: &Store,
    network: &str,
    buffer: &str,
    at: Position,
    before: u32,
    after: u32,
) -> murk_store::Result<Vec<Stored>> {
    let mut out = store.page_before(network, buffer, Some(at), before)?;
    let next = Position {
        id: at.id.saturating_add(1),
        ..at
    };
    let place = |s: &Stored| Position::new(s.time, s.id);
    let here = store.page_before(network, buffer, Some(next), 1)?;
    out.extend(here.into_iter().filter(|s| place(s) == at));

    // The log pages backwards only, so look for the end of the lines wanted: a place
    // that has exactly `after` lines between it and `at`, or the end of the log.
    let later = |end: Option<Position>| -> murk_store::Result<Vec<Stored>> {
        let mut page = store.page_before(network, buffer, end, after.saturating_add(1))?;
        page.retain(|s| place(s) > at);
        Ok(page)
    };
    let key = |p: Position| (p.time_ms.max(0) as u128) << 64 | p.id.max(0) as u128;
    let mut page = later(None)?;
    if page.len() > after as usize {
        // Too few lines end at `low`, and enough at `high`. Once they are next to each
        // other, `high` has exactly enough.
        let mut low = key(at);
        let mut high = page.last().map_or(low, |s| key(place(s)));
        while page.len() != after as usize {
            let middle = low + (high - low) / 2;
            let probe = if middle == low { high } else { middle };
            page = later(Some(Position {
                time_ms: (probe >> 64) as i64,
                id: (probe as u64).min(i64::MAX as u64) as i64,
            }))?;
            if page.len() < after as usize {
                low = probe;
            } else {
                high = probe;
            }
        }
    }
    out.extend(page);
    Ok(out)
}

fn mark(text: &str, words: &[String]) -> Vec<Marked> {
    let plain = murk_proto::format::strip(text);
    // Mark case-insensitively on char boundaries of the original text.
    let lower = plain.to_lowercase();
    if words.is_empty() || lower.len() != plain.len() {
        return vec![(plain, false)];
    }
    let mut out: Vec<Marked> = Vec::new();
    let mut i = 0;
    while i < plain.len() {
        let hit = words.iter().find(|w| {
            lower.is_char_boundary(i)
                && lower[i..].starts_with(w.as_str())
                && plain.is_char_boundary(i + w.len())
        });
        if let Some(w) = hit {
            out.push((plain[i..i + w.len()].to_string(), true));
            i += w.len();
            continue;
        }
        let c = plain[i..].chars().next().unwrap();
        match out.last_mut() {
            Some((s, false)) => s.push(c),
            _ => out.push((c.to_string(), false)),
        }
        i += c.len_utf8();
    }
    out
}
