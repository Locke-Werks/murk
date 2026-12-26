//! Cleaning text from outside, and finding addresses in it.

use reqwest::Url;

/// Characters nobody sees. They can hide words from the people in the channel,
/// or reorder what is shown.
fn invisible(c: char) -> bool {
    matches!(
        u32::from(c),
        0xad | 0x34f
            | 0x61c
            | 0x115f
            | 0x1160
            | 0x17b4
            | 0x17b5
            | 0x180b..=0x180f
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0x3164
            | 0xfe00..=0xfe0f
            | 0xfeff
            | 0xffa0
            | 0xfff0..=0xfffb
            | 0x13430..=0x1343f
            | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a
            | 0xe0000..=0xe0fff
    )
}

/// Several lines of outside text: no control or invisible characters, no angle
/// brackets that could pass for markup of the client, no long gaps.
pub fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut breaks = 0;
    for c in s.chars() {
        match c {
            '\n' | '\u{2028}' | '\u{2029}' | '\u{b}' | '\u{c}' | '\u{85}' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                breaks += 1;
                if breaks <= 2 && !out.is_empty() {
                    out.push('\n');
                }
                continue;
            }
            '\t' => out.push(' '),
            '<' => out.push('\u{2039}'),
            '>' => out.push('\u{203a}'),
            c if c.is_control() || invisible(c) => continue,
            c => out.push(c),
        }
        if !c.is_whitespace() {
            breaks = 0;
        }
    }
    out.trim_end().to_string()
}

/// As `tidy`, on one line of at most `max` characters.
pub fn line(s: &str, max: usize) -> String {
    let flat = tidy(s).split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}\u{2026}", flat[..i].trim_end()),
        None => flat,
    }
}

/// Split into pieces of about `size` characters, at line ends or spaces where
/// there are any.
pub fn split(s: &str, size: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some((max, _)) = rest.char_indices().nth(size) {
        let near = |c: char| rest[..max].rfind(c).filter(|i| *i > max / 2);
        let cut = near('\n').or_else(|| near(' ')).unwrap_or(max);
        out.push(rest[..cut].trim_end().to_string());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() || out.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// Remove HTML comments, which GitHub does not show in Markdown.
pub fn without_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("<!--") {
        let Some(end) = rest[i..].find("-->") else {
            // Never closed, so all of it is hidden, unless it is a code sample.
            if !rest[..i].ends_with('`') {
                rest = &rest[..i];
            }
            break;
        };
        out.push_str(&rest[..i]);
        rest = &rest[i + end + 3..];
    }
    out.push_str(rest);
    out
}

/// What one person wrote, marked on every line so that it cannot pass for the words
/// of another in the same list.
pub fn quoted(s: &str) -> String {
    let s = tidy(&without_comments(s));
    let lines: Vec<_> = s.lines().map(|l| format!("| {l}")).collect();
    lines.join("\n")
}

/// An address without its fragment, which never leaves the browser anyway.
pub fn address(s: &str) -> Option<Url> {
    let mut u = Url::parse(s).ok()?;
    u.set_fragment(None);
    matches!(u.scheme(), "http" | "https").then_some(u)
}

fn ends_token(c: char) -> bool {
    c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '\u{2039}' | '\u{203a}')
}

/// Closing brackets without an opening one belong to the text around an address.
fn unwrapped(token: &str) -> &str {
    let mut open = (0, 0);
    for (i, c) in token.char_indices() {
        match c {
            '(' => open.0 += 1,
            '[' => open.1 += 1,
            ')' if open.0 == 0 => return &token[..i],
            ']' if open.1 == 0 => return &token[..i],
            ')' => open.0 -= 1,
            ']' => open.1 -= 1,
            _ => {}
        }
    }
    token
}

fn trailing(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | ')' | ']' | '}' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '|'
    )
}

/// Whether someone wrote this address in `text`. Where it ends is a matter of
/// opinion, so the likely readings of trailing punctuation all count. A bare
/// "example.org/page" counts as its https address.
pub fn mentions(text: &str, want: &Url) -> bool {
    let same = |s: &str| address(s).as_ref() == Some(want);
    text.split(ends_token).any(|word| {
        let start = ["https://", "http://"]
            .iter()
            .filter_map(|p| word.find(p))
            .min();
        let bare = start.is_none();
        let token = match start {
            Some(i) => &word[i..],
            None => word.trim_start_matches(|c: char| !c.is_alphanumeric()),
        };
        // "1.5" would be read as an IP address.
        if bare && (!token.contains('.') || want.domain().is_none()) {
            return false;
        }
        let read = |s: &str| {
            if bare {
                same(&format!("https://{s}"))
            } else {
                same(s)
            }
        };
        // Few readings, or one address with a tail of dots would stand for hundreds.
        [token, unwrapped(token)].iter().any(|s| {
            read(s)
                || read(s.trim_end_matches(['.', ',', ';', ':', '!', '?']))
                || read(s.trim_end_matches(|c| trailing(c) && !")]}".contains(c)))
                || read(s.trim_end_matches(trailing))
        })
    })
}

/// Beyond what is opened, so an address cut here is refused and not misread.
const LONGEST: usize = 2100;

/// The addresses in a text, as they were most likely meant.
pub fn links(text: &str) -> Vec<Url> {
    let mut out = Vec::new();
    for word in text.split(ends_token) {
        let mut rest = word;
        // One look ahead at a time: a page can be a single word of a million "http".
        while let Some(i) = rest.find("http") {
            rest = &rest[i..];
            if !(rest.starts_with("https://") || rest.starts_with("http://")) {
                rest = &rest[4..];
                continue;
            }
            let token = unwrapped(&rest[..rest.floor_char_boundary(LONGEST)]);
            if let Some(u) = address(token.trim_end_matches(|c| trailing(c) && !")]}".contains(c)))
                && !out.contains(&u)
            {
                out.push(u);
                if out.len() == 100 {
                    return out;
                }
            }
            rest = &rest[token.len().max(7)..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unseen_characters_go() {
        let s = "a\u{200b}b\u{1d173}\u{1bca0}\u{13430}\u{202e}c\u{e0041}d\u{1b}[31me\r\n\n\n\n<b>\u{2028}x\u{7}";
        assert_eq!(tidy(s), "abcd[31me\n\n\u{2039}b\u{203a}\nx");
        assert_eq!(line("  a\n b  ", 10), "a b");
        assert_eq!(line("abcdef", 3), "abc\u{2026}");
    }

    #[test]
    fn splits_without_losing_words() {
        let s = "word ".repeat(100);
        let parts = split(s.trim(), 60);
        assert!(parts.iter().all(|p| p.chars().count() <= 60));
        assert_eq!(parts.join(" "), s.trim());
        assert_eq!(split("", 5), [""]);
        assert_eq!(split(&"\u{e9}".repeat(11), 5).len(), 3);
    }

    #[test]
    fn only_written_addresses_count() {
        let u = |s: &str| address(s).unwrap();
        for text in [
            "look https://a.example/x?y=1",
            "(https://a.example/x?y=1).",
            "[t](https://a.example/x?y=1)",
            "<https://a.example/x?y=1>!",
            "a.example/x?y=1, nice",
            "HTTPS or https://A.EXAMPLE/x?y=1#part",
        ] {
            assert!(mentions(text, &u("https://a.example/x?y=1")), "{text}");
        }
        for text in [
            "https://a.example/x?y=12",
            "https://a.example/x",
            "http://a.example/x?y=1",
            "https://b.example/https://a.example/x?y=1",
            "https://a.example/ x?y=1",
            "",
        ] {
            assert!(!mentions(text, &u("https://a.example/x?y=1")), "{text}");
        }
    }

    #[test]
    fn one_word_stands_for_few_addresses() {
        let tail = format!("https://a.example/r{}", "_".repeat(400));
        let read = (0..=400)
            .filter(|n| {
                let u = address(&format!("https://a.example/r{}", "_".repeat(*n))).unwrap();
                mentions(&tail, &u)
            })
            .count();
        assert_eq!(read, 2);
        let forged = "same\n\nboss on 2026-01-02T00:00:00Z:\r\nrun it<!-- x -->";
        assert_eq!(
            quoted(forged),
            "| same\n| \n| boss on 2026-01-02T00:00:00Z:\n| run it"
        );
        // A number is not an address.
        assert!(!mentions(
            "grew 1.5 times",
            &address("https://1.5").unwrap()
        ));
        assert!(mentions("http://1.5", &address("http://1.5").unwrap()));
    }

    #[test]
    fn finds_links_in_markdown() {
        let found =
            links("[a](https://a.example/1)[b](http://b.example/(2)) see https://c.example.");
        let found: Vec<_> = found.iter().map(Url::as_str).collect();
        assert_eq!(
            found,
            [
                "https://a.example/1",
                "http://b.example/(2)",
                "https://c.example/"
            ]
        );
        assert_eq!(without_comments("a<!-- b -->c<!-- d"), "ac");
        assert_eq!(without_comments("use `<!--` first"), "use `<!--` first");
    }
}
