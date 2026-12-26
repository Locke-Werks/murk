//! Logged lines for the search and mentions lists.

use crate::text;
use murk_store::Stored;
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
