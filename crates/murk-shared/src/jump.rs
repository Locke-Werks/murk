//! Ranking for a jump list: conversations, places and commands found by typing.

use murk_client::Buffer;
use serde::{Deserialize, Serialize};

/// How much a kind of entry is preferred, added to its match score.
pub const UNREAD: f64 = 3.0;
pub const PLACE: f64 = 1.0;
pub const COMMAND: f64 = -1.0;

/// Entries shown at once.
pub const SHOWN: usize = 9;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub label: String,
    pub weight: f64,
}

pub fn weight(b: &Buffer) -> f64 {
    if b.unread > 0 { UNREAD } else { 0.0 }
}

/// Subsequence match with a bonus for word starts and runs; below 0 when `query`
/// does not match, or only so weakly that it should not count.
pub fn fuzzy(query: &str, label: &str) -> f64 {
    // UTF-16, so that a label counts as long as it did when this ran in the UI.
    let q: Vec<u16> = query.to_lowercase().encode_utf16().collect();
    let s: Vec<u16> = label.to_lowercase().encode_utf16().collect();
    if q.is_empty() {
        return 0.0;
    }
    let (mut score, mut found, mut run) = (0, 0, 0);
    for (i, c) in s.iter().enumerate() {
        if q.get(found) != Some(c) {
            if found == q.len() {
                break;
            }
            run = 0;
            continue;
        }
        run += 1;
        let starts = i == 0 || "#_- ".encode_utf16().any(|b| b == s[i - 1]);
        score += 1 + run * 2 + if starts { 6 } else { 0 };
        found += 1;
    }
    if found == q.len() {
        score as f64 - s.len() as f64 * 0.1
    } else {
        -1.0
    }
}

/// The entries that match `query`, in the order given: index and score.
pub fn hits(query: &str, entries: &[Entry]) -> Vec<(usize, f64)> {
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| (i, fuzzy(query, &e.label)))
        .filter(|(_, s)| *s >= 0.0)
        .map(|(i, s)| (i, s + entries[i].weight))
        .collect()
}

/// Indexes of the entries to show for `query`, best first; equal scores keep the
/// order given.
pub fn rank(query: &str, entries: &[Entry]) -> Vec<usize> {
    let mut hits = hits(query, entries);
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    hits.into_iter().take(SHOWN).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The results of the QML function this replaces.
    #[test]
    fn scores() {
        for (q, s, want) in [
            ("", "#murk", 0.0),
            ("mur", "#murk", 20.5),
            ("mur", "#my-rust", -1.0),
            ("RUST", "#rust-offtopic", 28.6),
            ("xyz", "#murk", -1.0),
            ("th", "Theme: Mocha", 12.8),
            (
                "e",
                "a label so long that it never matches",
                -0.7000000000000002,
            ),
            ("\u{e9}", "\u{c9}lan", 8.6),
            ("\u{1f980}", "x \u{1f980}", 13.6),
            ("ab", "aab", 11.7),
        ] {
            assert_eq!(fuzzy(q, s), want, "{q} in {s}");
        }
    }

    #[test]
    fn ranking() {
        let entry = |label: &str, weight| Entry {
            label: label.into(),
            weight,
        };
        let mut all = vec![
            entry("/theme", COMMAND),
            entry("#rust", 0.0),
            entry("#rust-help", UNREAD),
            entry("Mentions", PLACE),
        ];
        // Nothing typed: by weight, then in the order given.
        assert_eq!(rank("", &all), [2, 3, 1, 0]);
        assert_eq!(rank("rust", &all), [2, 1]);
        let unsorted: Vec<usize> = hits("rust", &all).into_iter().map(|(i, _)| i).collect();
        assert_eq!(unsorted, [1, 2]);
        all.extend((0..20).map(|_| entry("x", 0.0)));
        assert_eq!(rank("", &all).len(), 9);
    }
}
