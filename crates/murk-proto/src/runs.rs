//! Message text as runs of one style, split into text, links and code, with spoilers
//! marked. Every front end shows messages from these.

use crate::format::{self, Color, Style};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// A web address, to be opened when activated.
    Link(String),
    /// Inline code, without its backticks.
    Code(String),
}

impl Piece {
    pub fn text(&self) -> &str {
        match self {
            Piece::Text(t) | Piece::Link(t) | Piece::Code(t) => t,
        }
    }
}

/// A stretch of message text in one style.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub style: Style,
    /// To be hidden until the reader asks for it. Only `spoilers` sets it.
    pub spoiler: bool,
    pub pieces: Vec<Piece>,
}

/// Unformatted text, in which nothing is a link or code.
pub fn plain(text: impl Into<String>) -> Vec<Run> {
    vec![Run {
        style: Style::default(),
        spoiler: false,
        pieces: vec![Piece::Text(text.into())],
    }]
}

/// Message text with mIRC formatting and the markdown Murk understands.
pub fn runs(text: &str) -> Vec<Run> {
    format::parse(&crate::markdown::to_irc(text))
        .into_iter()
        .map(|s| Run {
            style: s.style,
            spoiler: false,
            pieces: pieces(&s.text.replace('\t', "    ")),
        })
        .collect()
}

const SPOILER: &str = "||";

/// Mark what stands between `||` and `||` as spoilers and take these signs away, for
/// front ends that can hide it. Signs without a partner stay, and so do those in code.
///
/// Text in the colour of its own background is the older way to write a spoiler on
/// IRC. It is marked as well, and loses these colours, so that it can be read once it
/// is shown. Doing it twice changes nothing.
pub fn spoilers(mut runs: Vec<Run>) -> Vec<Run> {
    for r in &mut runs {
        if in_its_background(r) {
            r.spoiler = true;
            (r.style.fg, r.style.bg) = (Color::Default, Color::Default);
        }
    }
    // What a sign splits. A web address ends at one that closes a spoiler, as in
    // `||https://example.org||`, although it could be a part of the address.
    let mut parts: Vec<(usize, Option<Piece>)> = Vec::new();
    let mut open = false;
    for (i, r) in runs.iter().enumerate() {
        for p in &r.pieces {
            let (text, link) = match p {
                Piece::Text(t) => (t.as_str(), false),
                Piece::Link(t) if open && t.contains(SPOILER) => (t.as_str(), true),
                _ => {
                    parts.push((i, Some(p.clone())));
                    continue;
                }
            };
            for (n, t) in text.split(SPOILER).enumerate() {
                if n > 0 {
                    parts.push((i, None));
                    open = !open;
                }
                let t = t.to_string();
                match link && n == 0 {
                    _ if t.is_empty() => {}
                    true => parts.push((i, Some(Piece::Link(t)))),
                    false => parts.push((i, Some(Piece::Text(t)))),
                }
            }
        }
    }
    let mut out: Vec<(usize, Run)> = Vec::new();
    let mut push = |i: usize, spoiler: bool, piece: Piece| {
        let spoiler = spoiler || runs[i].spoiler;
        match out.last_mut() {
            Some((n, r)) if *n == i && r.spoiler == spoiler => match (r.pieces.last_mut(), piece) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(&b),
                (_, p) => r.pieces.push(p),
            },
            _ => out.push((
                i,
                Run {
                    style: runs[i].style,
                    spoiler,
                    pieces: vec![piece],
                },
            )),
        }
    };
    let mut at = 0;
    while at < parts.len() {
        let (i, piece) = &parts[at];
        at += 1;
        if let Some(p) = piece {
            push(*i, false, p.clone());
            continue;
        }
        match parts[at..].iter().position(|(_, p)| p.is_none()) {
            Some(n) if n > 0 => {
                for (i, p) in &parts[at..at + n] {
                    push(*i, true, p.clone().unwrap());
                }
                at += n + 1;
            }
            _ => push(*i, false, Piece::Text(SPOILER.into())),
        }
    }
    out.into_iter().map(|(_, r)| r).collect()
}

/// Coloured blocks without a letter in them are pictures, not spoilers.
fn in_its_background(r: &Run) -> bool {
    let rgb = |c: Color| match c {
        Color::Default => None,
        Color::Palette(n) => format::palette_rgb(n),
        Color::Rgb(r, g, b) => Some((r, g, b)),
    };
    let fg = rgb(r.style.fg);
    let said = |p: &Piece| p.text().chars().any(|c| !c.is_whitespace());
    fg.is_some() && fg == rgb(r.style.bg) && r.pieces.iter().any(said)
}

/// What stands for a spoiler where it cannot be shown on demand.
pub const CONCEALED: &str = "[spoiler]";

/// A message without formatting and with `CONCEALED` in place of each spoiler, for
/// notifications, quotes and other places that show it unasked.
pub fn conceal(text: &str) -> String {
    let all = spoilers(runs(text));
    if !all.iter().any(|r| r.spoiler) {
        return format::strip(text);
    }
    let mut out = String::new();
    let mut hidden = false;
    for r in &all {
        if !r.spoiler {
            for p in &r.pieces {
                match p {
                    Piece::Code(t) => out.extend(["`", t, "`"]),
                    p => out.push_str(p.text()),
                }
            }
        } else if !hidden {
            out.push_str(CONCEALED);
        }
        hidden = r.spoiler;
    }
    out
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

/// Trailing punctuation usually belongs to the sentence, not the URL.
pub const TRAILING: [char; 8] = ['.', ',', ')', ';', ':', '!', '?', '\''];

/// Where the next web address starts and ends, with any punctuation behind it.
pub fn next_link(text: &str, space: fn(char) -> bool) -> Option<(usize, usize)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_in_its_background_is_a_spoiler() {
        let got = spoilers(runs(
            "it was \x0301,01the \x02butler\x02\x03, or \x0304,12not",
        ));
        let all: Vec<_> = got
            .iter()
            .map(|r| (r.pieces[0].text(), r.spoiler))
            .collect();
        let want = [
            ("it was ", false),
            ("the ", true),
            ("butler", true),
            (", or ", false),
            ("not", false),
        ];
        assert_eq!(all, want);
        assert_eq!(got[1].style, Style::default());
        assert!(got[2].style.bold);
        // The same colour from the palette and as a number.
        assert!(spoilers(runs("\x04ffffff\x0399,00x\x04ffffff,ffffffy"))[1].spoiler);
        // A drawing.
        let block = spoilers(runs("\x0304,04   \x03"));
        assert!(!block[0].spoiler && block[0].style.bg == Color::Palette(4));
    }

    #[test]
    fn marking_twice_changes_nothing() {
        for t in ["a ||b *c*|| d", "\x0301,01x\x03 ||y||", "a || b", "`||a||`"] {
            let once = spoilers(runs(t));
            assert_eq!(spoilers(once.clone()), once, "{t}");
        }
    }

    #[test]
    fn concealed_text_does_not_tell() {
        for (text, want) in [
            ("he ||did *it*|| then", "he [spoiler] then"),
            ("||a|| ||b||", "[spoiler] [spoiler]"),
            ("\x0301,01dead\x03 `x`", "[spoiler] `x`"),
            ("||https://x.org/dead||", "[spoiler]"),
            // As it always was.
            ("**a** || \x02b\x02", "**a** || b"),
        ] {
            assert_eq!(conceal(text), want, "{text}");
        }
    }
}
