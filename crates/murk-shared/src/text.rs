//! Nick colours, initials, links and formatted message text.

use murk_proto::format::{self, Style};

/// The colour of our own nick.
pub const OWN: &str = "#89b4fa";

const NICK_PALETTE: [&str; 12] = [
    "#f5e0dc", "#f2cdcd", "#f5c2e7", "#cba6f7", "#f38ba8", "#eba0ac", "#fab387", "#a6e3a1",
    "#94e2d5", "#89dceb", "#74c7ec", "#b4befe",
];

/// Stable per-nick color, FNV-1a so it survives restarts.
pub fn nick_color(nick: &str) -> &'static str {
    let h = nick.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    });
    NICK_PALETTE[h as usize % NICK_PALETTE.len()]
}

/// First letter-like character of a nick, skipping decoration like `_` and `[`.
pub fn initial(nick: &str) -> String {
    nick.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// A web address, to be opened when activated.
    Link(String),
    /// Inline code, without its backticks.
    Code(String),
}

/// A stretch of message text in one style.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub style: Style,
    pub pieces: Vec<Piece>,
}

/// Unformatted text, in which nothing is a link or code.
pub fn plain(text: impl Into<String>) -> Vec<Run> {
    vec![Run {
        style: Style::default(),
        pieces: vec![Piece::Text(text.into())],
    }]
}

/// Message text with mIRC formatting and the markdown Murk understands.
pub fn runs(text: &str) -> Vec<Run> {
    format::parse(&murk_proto::markdown::to_irc(text))
        .into_iter()
        .map(|s| Run {
            style: s.style,
            pieces: pieces(&s.text.replace('\t', "    ")),
        })
        .collect()
}

/// Whether `runs` would make more of a message being typed than plain text.
pub fn has_formatting(text: &str) -> bool {
    let mirc = text.chars().any(|c| {
        matches!(
            c,
            '\x02' | '\x03' | '\x04' | '\x11' | '\x16' | '\x1d' | '\x1e' | '\x1f'
        )
    });
    mirc || murk_proto::markdown::has_markup(text)
}

/// `backtick spans` become code. An unpaired backtick stays literal.
fn pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        if close == 0 {
            // `` is not a code span.
            split_links(&rest[..open + 2], &mut out);
            rest = &after[1..];
            continue;
        }
        split_links(&rest[..open], &mut out);
        out.push(Piece::Code(after[..close].to_string()));
        rest = &after[close + 1..];
    }
    split_links(rest, &mut out);
    out
}

// Trailing punctuation usually belongs to the sentence, not the URL.
const TRAILING: [char; 8] = ['.', ',', ')', ';', ':', '!', '?', '\''];

/// Where the next web address starts and ends.
fn next_link(text: &str, space: fn(char) -> bool) -> Option<(usize, usize)> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|p| text.find(p))
        .min()?;
    let end = text[start..]
        .find(|c: char| space(c) || matches!(c, '<' | '>' | '"'))
        .map_or(text.len(), |n| start + n);
    Some((start, end))
}

fn split_links(text: &str, out: &mut Vec<Piece>) {
    let mut rest = text;
    while let Some((start, end)) = next_link(rest, char::is_whitespace) {
        let url = rest[start..end].trim_end_matches(TRAILING);
        if start > 0 {
            out.push(Piece::Text(rest[..start].to_string()));
        }
        out.push(Piece::Link(url.to_string()));
        rest = &rest[start + url.len()..];
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest.to_string()));
    }
}

/// The first two different links in a message, for preview cards.
pub fn links(text: &str) -> Vec<String> {
    // The whitespace of the regular expression this rule was first written with.
    let space = |c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}';
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while out.len() < 2
        && let Some((start, end)) = next_link(rest, space)
    {
        let found = &rest[start..end];
        rest = &rest[end..];
        // A scheme with nothing after it.
        if matches!(found, "http://" | "https://") {
            continue;
        }
        let url = found.trim_end_matches(TRAILING).to_string();
        if !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

pub(crate) fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n).collect();
    t.push('\u{2026}');
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_skip_decoration() {
        assert_eq!(initial("_[bob]_"), "B");
        assert_eq!(initial("élan"), "É");
        assert_eq!(initial("__"), "?");
    }

    /// The results of the QML function this replaces.
    #[test]
    fn links_for_preview_cards() {
        let cases: [(&str, &[&str]); 9] = [
            ("none", &[]),
            (
                "see http://x.org/a, and (https://y.org/b).",
                &["http://x.org/a", "https://y.org/b"],
            ),
            (
                "http://a http://a http://b http://c",
                &["http://a", "http://b"],
            ),
            ("http:// https://...", &["https://"]),
            ("xhttps://z\"q", &["https://z"]),
            ("HTTP://no", &[]),
            (
                "a\u{a0}http://x\u{a0}y http://e\u{feff}f",
                &["http://x", "http://e"],
            ),
            ("http://g\u{85}h", &["http://g\u{85}h"]),
            ("<https://q.org>", &["https://q.org"]),
        ];
        for (text, want) in cases {
            assert_eq!(links(text), want, "{text}");
        }
    }

    #[test]
    fn text_is_split_into_pieces() {
        let r = runs("a \x02b\x02 `c d` http://x.org.");
        let all: Vec<_> = r.iter().map(|r| (r.style.bold, &r.pieces[..])).collect();
        let text = |s: &str| Piece::Text(s.into());
        assert_eq!(all[0], (false, &[text("a ")][..]));
        assert_eq!(all[1], (true, &[text("b")][..]));
        let rest = [
            text(" "),
            Piece::Code("c d".into()),
            text(" "),
            Piece::Link("http://x.org".into()),
            text("."),
        ];
        assert_eq!(all[2], (false, &rest[..]));
        assert!(has_formatting("*a*") && !has_formatting("a"));
    }

    #[test]
    fn long_text_is_cut() {
        assert_eq!(truncate("éab", 3), "éab");
        assert_eq!(truncate("éabc", 3), "éab\u{2026}");
    }
}
