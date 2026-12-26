//! Message text as Qt rich text (the HTML 4 subset QML `Text` understands).

use murk_proto::format::{self, Color};
use murk_shared::text::{self, Piece, Run};

pub const FG: &str = "#cdd6f4";
/// Placeholder link color; the view swaps it for the theme accent (see Core.themed).
pub const LINK: &str = "#0a0b0c";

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
            "<code style=\"font-family:monospace;background-color:rgba(140,140,170,0.22);\">&nbsp;{}&nbsp;</code>",
            escape(t)
        ),
    }
}

/// mIRC-formatted text as rich text.
pub fn styled(text: &str) -> String {
    render(&text::runs(text))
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
