//! Message text as Qt rich text (the HTML 4 subset QML `Text` understands).

use murk_proto::format::{self, Color};
use murk_shared::text::{Piece, Run};

pub const FG: &str = "#cdd6f4";
/// Placeholder link color; the view swaps it for the theme accent (see Core.themed).
pub const LINK: &str = "#0a0b0c";
/// The same for a covered spoiler.
const COVER: &str = "#0a0b0d";
/// Behind code and spoilers that are shown.
const TINT: &str = "rgba(140,140,170,0.22)";

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn css(c: Color) -> Option<String> {
    let (r, g, b) = match c {
        Color::Default => return None,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Palette(n) => format::palette_rgb(n)?,
    };
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// URLs become anchors the view opens externally.
fn piece(p: &Piece) -> String {
    match p {
        Piece::Text(t) => escape(t),
        Piece::Link(url) => {
            let e = escape(url);
            format!("<a href=\"{e}\" style=\"color:{LINK}\">{e}</a>")
        }
        Piece::Code(t) => format!(
            "<code style=\"font-family:monospace;background-color:{TINT};\">&nbsp;{}&nbsp;</code>",
            escape(t)
        ),
    }
}

/// Stands for a character in a covered spoiler that would show in its own colours.
/// From the private use area, so nobody writes it.
pub const MASK: char = '\u{e0ff}';

/// Pictographs, and what is only there to join or colour them.
fn has_own_color(c: char) -> bool {
    matches!(c as u32,
        0xa9 | 0xae | 0x200d | 0x203c | 0x2049 | 0x20e3 | 0x2122 | 0x2139 | 0x2190..=0x2bff
        | 0x3030 | 0x303d | 0x3297 | 0x3299 | 0xfe0f | 0x1f000..=0x1fbff | 0xe0020..=0xe007f)
}

/// `render` with the spoilers covered: text in the colour of its background, in a link
/// to `spoiler:`. Also what the masks in it stand for, in order, so that copying gives
/// what was written. Both have as many UTF-16 units, which is what QML counts.
pub fn cover(runs: &[Run]) -> (String, String) {
    let mut out = String::new();
    let mut masked = String::new();
    for run in runs {
        let texts = run.pieces.iter().map(Piece::text);
        if !run.spoiler {
            masked.extend(texts.flat_map(str::chars).filter(|c| *c == MASK));
            out.push_str(&render(std::slice::from_ref(run)));
            continue;
        }
        let mut hidden = String::new();
        for c in texts.flat_map(str::chars) {
            if c == MASK || has_own_color(c) {
                masked.push(c);
                hidden.extend(std::iter::repeat_n(MASK, c.len_utf16()));
            } else {
                hidden.push(c);
            }
        }
        out.push_str(&format!(
            "<a href=\"spoiler:\" style=\"color:{COVER};background-color:{COVER};\
             text-decoration:none;\">{}</a>",
            escape(&hidden)
        ));
    }
    (out, masked)
}

pub fn render(runs: &[Run]) -> String {
    let mut out = String::new();
    for run in runs {
        let st = run.style;
        let (mut fg, mut bg) = (css(st.fg), css(st.bg));
        if st.reverse {
            std::mem::swap(&mut fg, &mut bg);
            fg.get_or_insert_with(|| "#1e1e2e".into());
            bg.get_or_insert_with(|| FG.into());
        }
        if run.spoiler {
            bg.get_or_insert_with(|| TINT.into());
        }
        let mut style = String::new();
        if let Some(f) = fg {
            style.push_str(&format!("color:{f};"));
        }
        if let Some(b) = bg {
            style.push_str(&format!("background-color:{b};"));
        }
        if st.bold {
            style.push_str("font-weight:bold;");
        }
        if st.italic {
            style.push_str("font-style:italic;");
        }
        match (st.underline, st.strikethrough) {
            (true, true) => style.push_str("text-decoration:underline line-through;"),
            (true, false) => style.push_str("text-decoration:underline;"),
            (false, true) => style.push_str("text-decoration:line-through;"),
            _ => {}
        }
        if st.monospace {
            style.push_str("font-family:monospace;");
        }
        let body: String = run.pieces.iter().map(piece).collect();
        if style.is_empty() {
            out.push_str(&body);
        } else {
            out.push_str(&format!("<span style=\"{style}\">{body}</span>"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use murk_shared::text;

    fn styled(t: &str) -> String {
        render(&text::runs(t))
    }

    #[test]
    fn a_covered_spoiler_has_nothing_to_see() {
        let runs = text::spoilers(text::runs("a ||<b> \u{1f480} **c** http://x.org|| d"));
        let (html, masked) = cover(&runs);
        assert_eq!(masked, "\u{1f480}");
        assert!(html.starts_with("a <a href=\"spoiler:\"") && html.ends_with("</a> d"));
        assert!(html.contains(">&lt;b&gt; \u{e0ff}\u{e0ff} </a>"));
        assert!(!html.contains("x.org\"") && !html.contains(LINK) && !html.contains("bold"));
        let shown = render(&runs);
        assert!(shown.contains(TINT) && shown.contains("href=\"http://x.org\""));
        // A sign that is there already is not taken for one of ours.
        assert_eq!(cover(&text::runs("\u{e0ff}")).1, "\u{e0ff}");
    }

    #[test]
    fn inline_code() {
        let s = styled("run `cargo <build>` now, `` stays, and ` alone");
        assert!(s.contains("&nbsp;cargo &lt;build&gt;&nbsp;</code>"));
        assert!(s.ends_with("now, `` stays, and ` alone"));
    }

    #[test]
    fn escapes_and_links() {
        let s = styled("see <https://example.com/a?b=1&c=2>, ok");
        assert_eq!(
            s,
            "see &lt;<a href=\"https://example.com/a?b=1&amp;c=2\" style=\"color:#0a0b0c\">https://example.com/a?b=1&amp;c=2</a>&gt;, ok"
        );
    }

    #[test]
    fn trailing_punctuation_stays_out() {
        assert!(styled("go to http://x.org.").ends_with("</a>."));
    }

    #[test]
    fn colors_become_spans() {
        let s = styled("\x0304red\x03 plain");
        assert!(s.starts_with("<span style=\"color:#"));
        assert!(s.ends_with(" plain"));
    }
}
