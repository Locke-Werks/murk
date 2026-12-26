//! Rules of the message box: formatting a selection, a preview of it, asking before a
//! long paste is sent, and what a spell checker should leave alone.
//!
//! Offsets are in UTF-16 code units, which is what text fields commonly count.

use crate::text::{self, Run, is_space};

/// How `text` will look once it is sent, one entry for each line, as every line is a
/// message of its own. `None` when that is no different from the text itself, and for
/// commands. Spoilers are marked, but it is up to whoever writes one to see it.
pub fn preview(text: &str) -> Option<Vec<Vec<Run>>> {
    let lines = to_send(text).split('\n');
    (!text.starts_with('/') && lines.clone().any(text::has_formatting))
        .then(|| lines.map(|l| text::spoilers(text::runs(l))).collect())
}

/// A message of more lines than this is asked about before it floods a channel.
pub const ASK_ABOVE: usize = 3;

/// Ends all formatting from there on.
pub const RESET: char = '\x0f';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Monospace,
    Reverse,
}

impl Style {
    /// The mIRC code that turns the style on, and off again.
    pub fn code(self) -> char {
        match self {
            Style::Bold => '\x02',
            Style::Italic => '\x1d',
            Style::Underline => '\x1f',
            Style::Strikethrough => '\x1e',
            Style::Monospace => '\x11',
            Style::Reverse => '\x16',
        }
    }

    /// Whether the style is on after `text`, when it was `on` before. Every line is a
    /// message of its own and starts without formatting.
    fn after(self, text: &str, on: bool) -> bool {
        text.chars().fold(on, |on, c| match c {
            c if c == self.code() => !on,
            RESET | '\n' => false,
            _ => on,
        })
    }
}

/// The byte offset of a UTF-16 one. Past the end is the end, and the middle of a
/// character is its start.
fn byte_at(text: &str, units: usize) -> usize {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        n += c.len_utf16();
        if n > units {
            return i;
        }
    }
    text.len()
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Give the selection from `start` to `end` a style, or take it away when all of it
/// has it. Returns the text and where the selection is now, without codes around it.
/// With nothing selected, the cursor ends up between two codes, and doing it again
/// removes them. Offsets are in UTF-16 code units.
pub fn wrap(text: &str, start: usize, end: usize, style: Style) -> (String, usize, usize) {
    let code = style.code();
    let (a, b) = (byte_at(text, start.min(end)), byte_at(text, start.max(end)));
    let (mut before, inner, mut after) = (&text[..a], &text[a..b], &text[b..]);
    let on = style.after(before, false);
    if inner.is_empty() {
        let pair = (before.strip_suffix(code), after.strip_prefix(code));
        if let (true, (Some(x), Some(y))) = (on, pair) {
            let at = units(x);
            return (format!("{x}{y}"), at, at);
        }
        let at = units(before) + 1;
        return (format!("{before}{code}{code}{after}"), at, at);
    }

    let rest = style.after(inner, on);
    let mut now = on;
    let mut all = true;
    for c in inner.chars() {
        now = style.after(c.encode_utf8(&mut [0; 4]), now);
        all &= now || c.is_control();
    }
    let want = !all;

    // Two codes in a row do nothing, so one there already goes instead.
    let mut now = on;
    if now != want
        && let Some(x) = before.strip_suffix(code)
    {
        (before, now) = (x, want);
    }
    let mut middle = String::with_capacity(inner.len() + 2);
    for c in inner.chars().filter(|c| *c != code) {
        if matches!(c, RESET | '\n') {
            now = false;
        } else if now != want {
            middle.push(code);
            now = want;
        }
        middle.push(c);
    }
    let selected = middle.strip_prefix(code).unwrap_or(&middle);
    let from = units(before) + units(&middle) - units(selected);
    let to = from + units(selected);
    let mut close = String::new();
    if now != rest {
        match after.strip_prefix(code) {
            Some(x) => after = x,
            None => close.push(code),
        }
    }
    (format!("{before}{middle}{close}{after}"), from, to)
}

/// The text of the message box as it is sent: without the space at its end. Nothing
/// is sent when it is empty.
pub fn to_send(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

/// How many messages `text` would send, when that is more than `limit` (normally
/// `ASK_ABOVE`) and the user should say yes first. Commands are not asked about.
pub fn ask_first(text: &str, limit: usize) -> Option<usize> {
    let text = to_send(text);
    let lines = text.split('\n').count();
    (lines > limit && !text.is_empty() && !text.starts_with('/')).then_some(lines)
}

/// Spans a spell checker should not judge: commands, URLs, channels, nicks, and
/// anything with digits or inner capitals (handles, code, acronyms). `start` and
/// `len` are in UTF-16 code units.
pub fn ignorable(text: &str, start: usize, len: usize, nicks: &[String]) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = start.saturating_add(len);
    let Some(word) = units.get(start..end).map(String::from_utf16_lossy) else {
        return true;
    };
    let space = |u: &u16| char::from_u32(*u as u32).is_some_and(char::is_whitespace);
    // The whole whitespace-delimited token the word sits in.
    let a = units[..start].iter().rposition(space).map_or(0, |i| i + 1);
    let b = units[end..]
        .iter()
        .position(space)
        .map_or(units.len(), |i| end + i);
    let token = String::from_utf16_lossy(&units[a..b]);
    if a == 0 && token.starts_with('/') {
        return true;
    }
    if token.contains("://")
        || token.starts_with(['#', '@', ':'])
        || token.contains('.') && token.len() > 4
    {
        return true;
    }
    if word.chars().skip(1).any(char::is_uppercase) || token.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let lower = word.to_lowercase();
    nicks.iter().any(|n| n.to_lowercase() == lower)
}
