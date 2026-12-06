//! Chat-style markdown to mIRC formatting codes, for display.
//!
//! Supports `**bold**`, `*italic*`, `_italic_`, `__underline__` and `~~strike~~`.
//! Backtick code spans and URLs pass through untouched, so `snake_case` inside
//! code or a link never turns italic. Output is still plain text with control
//! codes; escaping happens later in the renderer, so nothing here can inject markup.

const BOLD: char = '\x02';
const ITALIC: char = '\x1d';
const STRIKE: char = '\x1e';
const UNDERLINE: char = '\x1f';

/// Delimiters, longest first so `**` wins over `*`.
const MARKS: [(&str, char); 5] = [
    ("**", BOLD),
    ("__", UNDERLINE),
    ("~~", STRIKE),
    ("*", ITALIC),
    ("_", ITALIC),
];

/// Whether `text` holds at least one complete markdown span.
pub fn has_markup(text: &str) -> bool {
    to_irc(text) != text
}

pub fn to_irc(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    convert(&chars, &mut out);
    out
}

fn convert(c: &[char], out: &mut String) {
    let mut i = 0;
    while i < c.len() {
        // Code spans are rendered by the view; copy them verbatim.
        if c[i] == '`' {
            if let Some(len) = c[i + 1..].iter().position(|&x| x == '`') {
                out.extend(&c[i..i + len + 2]);
                i += len + 2;
                continue;
            }
        }
        // A URL runs to the next whitespace and is never formatted.
        if (i == 0 || c[i - 1].is_whitespace()) && starts_with(&c[i..], "http") {
            let end = c[i..]
                .iter()
                .position(|x| x.is_whitespace())
                .map_or(c.len(), |n| i + n);
            out.extend(&c[i..end]);
            i = end;
            continue;
        }
        if let Some((len, code, close)) = span_at(c, i) {
            out.push(code);
            convert(&c[i + len..close], out);
            out.push(code);
            i = close + len;
            continue;
        }
        out.push(c[i]);
        i += 1;
    }
}

fn starts_with(c: &[char], s: &str) -> bool {
    let mut it = c.iter();
    s.chars().all(|x| it.next() == Some(&x))
}

fn word(c: Option<&char>) -> bool {
    c.is_some_and(|x| x.is_alphanumeric())
}

/// A span opening at `i`: delimiter length, code, and index of the closing delimiter.
fn span_at(c: &[char], i: usize) -> Option<(usize, char, usize)> {
    for (mark, code) in MARKS {
        let m: Vec<char> = mark.chars().collect();
        let n = m.len();
        if !starts_with(&c[i..], mark) {
            continue;
        }
        let ch = m[0];
        // `***` and friends are ambiguous; leave runs longer than the mark alone.
        if c.get(i + n) == Some(&ch) || (i > 0 && c[i - 1] == ch) {
            continue;
        }
        let first = c.get(i + n)?;
        if first.is_whitespace() {
            continue;
        }
        // Underscores only delimit at word edges, so snake_case stays as typed.
        let underscore = ch == '_';
        if underscore && i > 0 && word(c.get(i - 1)) {
            continue;
        }
        let mut j = i + n + 1;
        while j + n <= c.len() {
            if starts_with(&c[j..], mark)
                && !c[j - 1].is_whitespace()
                && c.get(j + n) != Some(&ch)
                && c[j - 1] != ch
                && !(underscore && word(c.get(j + n)))
            {
                return Some((n, code, j));
            }
            // Spans do not cross code.
            if c[j] == '`' {
                break;
            }
            j += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_spans() {
        assert_eq!(to_irc("**hi**"), "\x02hi\x02");
        assert_eq!(to_irc("a *b* c"), "a \x1db\x1d c");
        assert_eq!(to_irc("_b_"), "\x1db\x1d");
        assert_eq!(to_irc("__u__"), "\x1fu\x1f");
        assert_eq!(to_irc("~~s~~"), "\x1es\x1e");
        assert_eq!(to_irc("**bold *it***"), "**bold *it***");
        assert_eq!(to_irc("**bold _it_**"), "\x02bold \x1dit\x1d\x02");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for s in [
            "snake_case_name",
            "2 * 3 * 4",
            "a ** b",
            "* bullet",
            "unclosed **bold",
            "https://x.com/a_b_c/*x*",
            "`*code*` here",
            "***",
            "",
        ] {
            assert_eq!(to_irc(s), s, "{s}");
            assert!(!has_markup(s));
        }
    }

    #[test]
    fn code_is_kept_verbatim_beside_markup() {
        assert_eq!(to_irc("**a** `*b*`"), "\x02a\x02 `*b*`");
    }

    #[test]
    fn markup_cannot_produce_html() {
        assert_eq!(to_irc("**<b>x</b>**"), "\x02<b>x</b>\x02");
    }
}
