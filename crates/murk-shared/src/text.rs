//! Nick colours, initials, links and formatted message text.

use crate::themes::{Color, Theme, contrast};
use murk_proto::runs::{TRAILING, next_link};
use std::ops::Range;

pub use murk_proto::runs::{Piece, Run, conceal, plain, runs, spoilers};

/// The colour of our own nick.
pub const OWN: &str = "#89b4fa";

const NICK_PALETTE: [&str; 12] = [
    "#f5e0dc", "#f2cdcd", "#f5c2e7", "#cba6f7", "#f38ba8", "#eba0ac", "#fab387", "#a6e3a1",
    "#94e2d5", "#89dceb", "#74c7ec", "#b4befe",
];

/// FNV-1a, so that what is picked by it survives restarts.
fn nick_hash(nick: &str) -> usize {
    nick.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    }) as usize
}

/// Stable per-nick color.
pub fn nick_color(nick: &str) -> &'static str {
    NICK_PALETTE[nick_hash(nick) % NICK_PALETTE.len()]
}

/// The least contrast between a nick and the background of its theme.
pub const NICK_CONTRAST: f64 = 5.0;

/// Like `nick_color`, with three tones of each colour, so that fewer people share
/// one, and readable on the background of `theme`.
pub fn nick_tone(nick: &str, theme: &Theme) -> Color {
    let hash = nick_hash(nick);
    let n = NICK_PALETTE.len();
    let base = Color::parse(NICK_PALETTE[hash % n]).unwrap_or(theme.text);
    let (h, s, l) = base.hsl();
    let toned = match hash / n % 3 {
        0 => base,
        1 => Color::from_hsl(h, s * 0.7, l - 0.12),
        _ => Color::from_hsl(h + 14.0, s * 0.62, l - 0.2),
    };
    readable(toned, theme.bg, NICK_CONTRAST)
}

/// `color`, made lighter or darker until its contrast with `bg` is at least `least`,
/// or as far as that goes.
pub fn readable(color: Color, bg: Color, least: f64) -> Color {
    let (white, black) = (Color(0xff_ffff), Color(0));
    let step = if contrast(white, bg) >= contrast(black, bg) {
        0.01
    } else {
        -0.01
    };
    let (h, s, mut l) = color.hsl();
    let mut out = color;
    while contrast(out, bg) < least && (0.0..=1.0).contains(&l) {
        l += step;
        out = Color::from_hsl(h, s, l);
    }
    out
}

/// Two letters for a nick: the first and the last one of its letters, "Ty" for Tony.
/// One when it has no more; without letters the same of its digits, and "?" when it
/// is all symbols.
pub fn initials(nick: &str) -> String {
    // Some letters become two in the other case, which would be one too many here.
    fn one(c: char, mut cased: impl Iterator<Item = char>) -> char {
        match (cased.next(), cased.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    }
    let mut of: Vec<char> = nick.chars().filter(|c| c.is_alphabetic()).collect();
    if of.is_empty() {
        of = nick.chars().filter(|c| c.is_alphanumeric()).collect();
    }
    match of[..] {
        [] => "?".into(),
        [a] => one(a, a.to_uppercase()).into(),
        [a, .., b] => [one(a, a.to_uppercase()), one(b, b.to_lowercase())]
            .iter()
            .collect(),
    }
}

/// First letter-like character of a nick, skipping decoration like `_` and `[`.
pub fn initial(nick: &str) -> String {
    nick.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into())
}

/// Whether `runs` would make more of a message being typed than plain text.
pub fn has_formatting(text: &str) -> bool {
    let mirc = text.chars().any(|c| {
        matches!(
            c,
            '\x02' | '\x03' | '\x04' | '\x11' | '\x16' | '\x1d' | '\x1e' | '\x1f'
        )
    });
    mirc || murk_proto::markdown::has_markup(text) || spoilers(runs(text)).iter().any(|r| r.spoiler)
}

/// The whitespace of the regular expressions some rules were first written with.
pub(crate) fn is_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Where `text` has one of `words` standing on its own, by the rule that makes a
/// message a mention: byte ranges in order, without overlaps. `text` is expected
/// without formatting codes, such as `Row::plain`. For the words see `mention_words`.
pub fn marks(text: &str, words: &[String]) -> Vec<Range<usize>> {
    let lower = |c: char| c.to_lowercase();
    // Lower case can take another number of bytes, so each one knows its character.
    let mut hay = String::with_capacity(text.len());
    let mut from: Vec<Range<usize>> = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        hay.extend(lower(c));
        from.resize(hay.len(), i..i + c.len_utf8());
    }
    let mut found: Vec<Range<usize>> = Vec::new();
    for word in words.iter().filter(|w| !w.is_empty()) {
        let word: String = word.chars().flat_map(lower).collect();
        for (i, _) in hay.match_indices(&word) {
            let end = i + word.len();
            // With its neighbours, which decide whether it stands on its own.
            let a = hay[..i].chars().next_back().map_or(0, char::len_utf8);
            let b = hay[end..].chars().next().map_or(0, char::len_utf8);
            if murk_core::session::contains_word(&hay[i - a..end + b], &word) {
                found.push(from[i].start..from[end - 1].end);
            }
        }
    }
    found.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in found {
        match out.last_mut() {
            Some(last) if r.start < last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The words that make a message in conversation `idx` a mention: our nick there and
/// the highlight words of the settings.
pub fn mention_words(app: &murk_client::App, idx: usize) -> Vec<String> {
    let nick = app
        .buffers
        .get(idx)
        .and_then(|b| app.networks.get(&b.network))
        .map(|n| n.nick.clone());
    nick.into_iter()
        .chain(app.config.ui.highlights.iter().cloned())
        .filter(|w| !w.is_empty())
        .collect()
}

/// The first two different links in a message, for preview cards.
pub fn links(text: &str) -> Vec<String> {
    let space = is_space;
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

/// Where a link opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    /// In a view for pictures.
    Image,
    /// In a view that plays videos.
    Movie,
    /// With whatever the system has for it.
    Outside,
}

/// Where a link opens when it is activated. `kind` is that of its `Preview`, once
/// there is one; until then the ending of the address has to do.
pub fn opens(url: &str, kind: Option<&str>) -> Opens {
    const IMAGES: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp"];
    const MOVIES: [&str; 5] = ["mp4", "m4v", "webm", "mov", "mkv"];
    if let Some(kind) = kind {
        return match kind {
            "image" => Opens::Image,
            "movie" => Opens::Movie,
            _ => Opens::Outside,
        };
    }
    let path = &url[..url.find(['?', '#']).unwrap_or(url.len())];
    let path = path.split_once("://").map_or(path, |(_, p)| p);
    let Some((_, ending)) = path.rsplit_once('/').and_then(|(_, f)| f.rsplit_once('.')) else {
        return Opens::Outside;
    };
    let one_of = |list: &[&str]| list.iter().any(|e| ending.eq_ignore_ascii_case(e));
    match () {
        _ if one_of(&IMAGES) => Opens::Image,
        _ if one_of(&MOVIES) => Opens::Movie,
        _ => Opens::Outside,
    }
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
        assert!(has_formatting("*a*") && has_formatting("||a||"));
        assert!(!has_formatting("a") && !has_formatting("a || b"));
    }

    #[test]
    fn long_text_is_cut() {
        assert_eq!(truncate("éab", 3), "éab");
        assert_eq!(truncate("éabc", 3), "éab\u{2026}");
    }

    #[test]
    fn links_open_where_they_can_be_seen() {
        let u = "https://x.org/a.PNG?w=1#z";
        assert_eq!(opens(u, None), Opens::Image);
        assert_eq!(opens(u, Some("card")), Opens::Outside);
        assert_eq!(opens("https://x.org/a", Some("movie")), Opens::Movie);
        assert_eq!(opens("https://x.org/b.webm", None), Opens::Movie);
        for u in [
            "https://x.mov",
            "https://x.org/a.png/",
            "https://x.org/?f=a.png",
        ] {
            assert_eq!(opens(u, None), Opens::Outside, "{u}");
        }
    }

    #[test]
    fn spoilers_are_marked_and_everything_else_stays() {
        // Spoilers in brackets, links in angle brackets.
        let show = |text: &str| -> String {
            let one = |p: &Piece| match p {
                Piece::Text(t) => t.clone(),
                Piece::Link(t) => format!("<{t}>"),
                Piece::Code(t) => format!("`{t}`"),
            };
            spoilers(runs(text))
                .iter()
                .map(|r| {
                    let t: String = r.pieces.iter().map(one).collect();
                    if r.spoiler { format!("[{t}]") } else { t }
                })
                .collect()
        };
        for (text, want) in [
            ("a ||b c|| d", "a [b c] d"),
            ("||a|| ||b||", "[a] [b]"),
            ("||https://x.org/a|| b", "[<https://x.org/a>] b"),
            ("https://x.org/?a||b||c", "<https://x.org/?a||b||c>"),
            ("a || b", "a || b"),
            ("||||", "||||"),
            ("a ||b|| c || d", "a [b] c || d"),
            ("`a || b` || c", "`a || b` || c"),
            ("||a `b` c||", "[a `b` c]"),
        ] {
            assert_eq!(show(text), want, "{text}");
        }
        let styled = spoilers(runs("||a **b**|| c"));
        let bold: Vec<_> = styled.iter().map(|r| (r.style.bold, r.spoiler)).collect();
        assert_eq!(bold, [(false, true), (true, true), (false, false)]);
        assert_eq!(spoilers(runs("plain")), runs("plain"));
        assert!(runs("||a||").iter().all(|r| !r.spoiler));
    }
}
