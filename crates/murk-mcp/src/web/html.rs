//! The readable part of an HTML page. One pass, no tree, so a page built to be
//! expensive costs no more than its length. A mistake here can only show more or
//! less text, and all of it is labelled as untrusted.

#[derive(Debug, Default)]
pub struct Doc {
    pub title: String,
    pub text: String,
    /// Label and address as written in the page.
    pub links: Vec<(String, String)>,
    pub base: Option<String>,
}

/// Enough text in the main part to leave the rest of the page out.
const ENOUGH: usize = 200;

/// Contents are not markup. Dropped, but for the title.
const RAW: &[&str] = &[
    "script",
    "style",
    "title",
    "textarea",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
];
/// Dropped with everything inside.
const DROP: &[&str] = &[
    "template", "noscript", "svg", "math", "object", "canvas", "audio", "video", "select",
    "datalist",
];
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tr",
    "ul",
];
/// Around the content rather than part of it.
const CHROME: &[&str] = &["nav", "footer", "aside"];
/// Class names the web uses for text only a screen reader gets.
const HIDDEN_CLASSES: &[&str] = &["sr-only", "visually-hidden", "screen-reader-text"];

#[derive(Default)]
struct Out {
    text: String,
    links: Vec<(String, String)>,
}

impl Out {
    fn push(&mut self, s: &str, pre: bool) {
        if pre {
            self.text.push_str(s);
            return;
        }
        for c in s.chars() {
            if !c.is_whitespace() {
                self.text.push(c);
            } else if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                self.text.push(' ');
            }
        }
    }

    fn new_line(&mut self) {
        while self.text.ends_with(' ') {
            self.text.pop();
        }
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            self.text.push('\n');
        }
    }
}

struct Tag<'a> {
    name: String,
    attrs: Vec<(String, &'a str)>,
    closed: bool,
}

impl Tag<'_> {
    fn attr(&self, name: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| decode(v))
    }

    fn hidden(&self) -> bool {
        self.attrs.iter().any(|(k, _)| k == "hidden")
            || self.attr("class").is_some_and(|c| {
                c.split_whitespace()
                    .any(|c| HIDDEN_CLASSES.contains(&c.to_ascii_lowercase().as_str()))
            })
            || self.attr("style").is_some_and(|s| hides(&s))
    }
}

/// Whether an inline style keeps text away from a reader.
fn hides(style: &str) -> bool {
    // Escapes and comments in an inline style have no honest use.
    if style.contains('\\') || style.contains("/*") {
        return true;
    }
    let flat: String = style
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
        .replace("!important", "");
    flat.split(';')
        .filter_map(|d| d.split_once(':'))
        .any(|(k, v)| {
            let zero = || {
                let n = v.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                n.parse::<f32>().is_ok_and(|n| n < 0.05)
            };
            let far = || v.starts_with('-') && v.trim_start_matches('-').len() >= 5;
            match k {
                "display" => v == "none",
                "visibility" => v == "hidden" || v == "collapse",
                "opacity" | "font-size" | "max-height" | "max-width" => zero(),
                "color" | "-webkit-text-fill-color" => {
                    v == "transparent" || (v.starts_with("rgba(") && v.ends_with(",0)"))
                }
                "text-indent" | "left" | "top" | "right" | "bottom" | "margin-left"
                | "margin-top" => far(),
                "clip" => v.starts_with("rect(0") || v.starts_with("rect(1px"),
                "clip-path" => v.starts_with("inset(50%") || v.starts_with("inset(100%"),
                "transform" => v.starts_with("scale(0)"),
                _ => false,
            }
        })
}

/// A tag starting at `<`. Returns where the text goes on, or `None` when it never ends.
fn tag(html: &str, at: usize) -> Option<(Tag<'_>, usize)> {
    let b = html.as_bytes();
    let mut i = at + 1;
    let start = i;
    while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'>' | b'/') {
        i += 1;
    }
    let mut t = Tag {
        name: html[start..i].to_ascii_lowercase(),
        attrs: Vec::new(),
        closed: false,
    };
    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            t.closed = b[i] == b'/';
            i += 1;
        }
        match b.get(i)? {
            b'>' => return Some((t, i + 1)),
            _ => t.closed = false,
        }
        let k = i;
        // A stray "=" at the start counts as part of the name.
        i += 1;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'>' | b'/' | b'=') {
            i += 1;
        }
        // Only ASCII bytes end a name, so these are character boundaries.
        let key = html.get(k..i).unwrap_or("").to_ascii_lowercase();
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut value = "";
        if b.get(j) == Some(&b'=') {
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            match *b.get(j)? {
                q @ (b'"' | b'\'') => {
                    let end = html[j + 1..].find(q as char)? + j + 1;
                    value = &html[j + 1..end];
                    i = end + 1;
                }
                _ => {
                    let v = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    value = &html[v..j];
                    i = j;
                }
            }
        }
        // The first of two attributes with one name wins, as in a browser.
        if t.attrs.len() < 64 && !t.attrs.iter().any(|(x, _)| *x == key) {
            t.attrs.push((key, value));
        }
    }
}

/// Where the closing tag of a raw element starts.
fn raw_end(html: &str, from: usize, name: &str) -> usize {
    let mut at = from;
    while let Some(i) = html[at..].find("</") {
        let start = at + i;
        let rest = &html.as_bytes()[start + 2..];
        if rest.len() >= name.len() && rest[..name.len()].eq_ignore_ascii_case(name.as_bytes()) {
            return start;
        }
        at = start + 2;
    }
    html.len()
}

pub fn read(html: &str) -> Doc {
    let mut doc = Doc::default();
    // Everything visible, without the chrome, and the main part alone.
    let mut outs = [Out::default(), Out::default(), Out::default()];
    let (mut chrome, mut main, mut pre, mut head) = (0usize, 0usize, 0usize, false);
    // The element being left out, and how many of that name are open inside it.
    let mut skip: Option<(String, usize)> = None;
    let mut link: Option<(String, String)> = None;
    let mut at = 0;

    let on = |chrome: usize, main: usize| [true, chrome == 0, chrome == 0 && main > 0];
    while at < html.len() {
        let next = html[at..].find('<').map_or(html.len(), |i| at + i);
        if next > at && skip.is_none() && !head {
            let text = decode(&html[at..next]);
            for (o, on) in outs.iter_mut().zip(on(chrome, main)) {
                if on {
                    o.push(&text, pre > 0);
                }
            }
            if let Some((label, _)) = &mut link
                && label.len() < 400
            {
                label.push_str(&text);
            }
        }
        if next >= html.len() {
            break;
        }
        let rest = &html[next..];
        if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(html.len(), |i| next + i + 3);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            at = rest.find('>').map_or(html.len(), |i| next + i + 1);
            continue;
        }
        let ending = rest.starts_with("</");
        let name_at = next + 1 + usize::from(ending);
        if !html
            .as_bytes()
            .get(name_at)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            // Not markup after all.
            if skip.is_none() && !head {
                for (o, on) in outs.iter_mut().zip(on(chrome, main)) {
                    if on {
                        o.push("<", pre > 0);
                    }
                }
            }
            at = next + 1;
            continue;
        }
        let Some((t, after)) = tag(html, name_at - 1) else {
            break;
        };
        at = after;
        let name = t.name.as_str();
        let block = BLOCK.contains(&name);

        if ending {
            if let Some((what, open)) = &mut skip {
                if what == name {
                    *open -= 1;
                    if *open == 0 {
                        skip = None;
                    }
                }
                continue;
            }
            match name {
                "head" => head = false,
                "main" | "article" => main = main.saturating_sub(1),
                "pre" => pre = pre.saturating_sub(1),
                "a" => finish_link(&mut link, &mut outs, on(chrome, main)),
                _ => {}
            }
            if block {
                outs.iter_mut().for_each(Out::new_line);
            }
            if CHROME.contains(&name) {
                chrome = chrome.saturating_sub(1);
            }
            continue;
        }

        if RAW.contains(&name) {
            let end = raw_end(html, at, name);
            if name == "title" && doc.title.is_empty() && skip.is_none() {
                doc.title = decode(&html[at..end])
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            at = end;
            // The closing tag itself.
            if at < html.len() {
                at = html[at..].find('>').map_or(html.len(), |i| at + i + 1);
            }
            continue;
        }
        if let Some((what, open)) = &mut skip {
            // A paragraph ends where the next block starts.
            if what == "p" && block {
                skip = None;
            } else {
                if what == name {
                    *open += 1;
                }
                continue;
            }
        }
        let void = VOID.contains(&name);
        if name == "body" {
            head = false;
        }
        if DROP.contains(&name) || (t.hidden() && !void) {
            // A page hidden as a whole until its script runs is still a page.
            if name != "body" && name != "html" && !(t.closed && DROP.contains(&name)) {
                skip = Some((name.to_string(), 1));
            }
            continue;
        }
        if CHROME.contains(&name) {
            chrome += 1;
        }
        if block {
            outs.iter_mut().for_each(Out::new_line);
        }
        let mark = match name {
            "li" => "- ",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "# ",
            "td" | "th" => " ",
            _ => "",
        };
        match name {
            "head" => head = true,
            "base" if doc.base.is_none() => doc.base = t.attr("href"),
            "main" | "article" => main += 1,
            "pre" => pre += 1,
            "a" => {
                finish_link(&mut link, &mut outs, on(chrome, main));
                link = t.attr("href").map(|h| (String::new(), h));
            }
            _ => {}
        }
        let alt = (name == "img" && !t.hidden())
            .then(|| t.attr("alt"))
            .flatten()
            .filter(|a| !a.trim().is_empty())
            .map(|a| format!("[picture: {}]", a.trim()));
        for (o, on) in outs.iter_mut().zip(on(chrome, main)) {
            if on {
                o.push(mark, true);
                if let Some(a) = &alt {
                    o.push(a, false);
                }
            }
        }
    }
    finish_link(&mut link, &mut outs, on(chrome, main));

    let pick = (1..3)
        .rev()
        .find(|&i| outs[i].text.len() >= ENOUGH)
        .unwrap_or(0);
    let Out { text, links } = std::mem::take(&mut outs[pick]);
    doc.text = text;
    doc.links = links;
    doc
}

fn finish_link(link: &mut Option<(String, String)>, outs: &mut [Out; 3], on: [bool; 3]) {
    let Some((label, href)) = link.take() else {
        return;
    };
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    for (o, on) in outs.iter_mut().zip(on) {
        // Far more than is ever shown, but not without end.
        if on && o.links.len() < 500 {
            o.links.push((label.clone(), href.clone()));
        }
    }
}

const NAMED: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", " "),
    ("copy", "\u{a9}"),
    ("reg", "\u{ae}"),
    ("trade", "\u{2122}"),
    ("hellip", "\u{2026}"),
    ("mdash", "\u{2014}"),
    ("ndash", "\u{2013}"),
    ("lsquo", "\u{2018}"),
    ("rsquo", "\u{2019}"),
    ("ldquo", "\u{201c}"),
    ("rdquo", "\u{201d}"),
    ("laquo", "\u{ab}"),
    ("raquo", "\u{bb}"),
    ("bull", "\u{2022}"),
    ("middot", "\u{b7}"),
    ("times", "\u{d7}"),
    ("deg", "\u{b0}"),
    ("euro", "\u{20ac}"),
    ("pound", "\u{a3}"),
    ("sect", "\u{a7}"),
    ("larr", "\u{2190}"),
    ("rarr", "\u{2192}"),
    ("auml", "\u{e4}"),
    ("ouml", "\u{f6}"),
    ("uuml", "\u{fc}"),
    ("Auml", "\u{c4}"),
    ("Ouml", "\u{d6}"),
    ("Uuml", "\u{dc}"),
    ("szlig", "\u{df}"),
    ("eacute", "\u{e9}"),
    ("egrave", "\u{e8}"),
    ("agrave", "\u{e0}"),
    ("ccedil", "\u{e7}"),
    ("ntilde", "\u{f1}"),
];

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.bytes().take(10).position(|b| b == b';');
        let known = end.and_then(|e| {
            let name = &rest[..e];
            let text = match name.strip_prefix('#') {
                Some(n) => {
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok(),
                        None => n.parse().ok(),
                    };
                    char::from_u32(code?)?.to_string()
                }
                None => NAMED.iter().find(|(n, _)| *n == name)?.1.to_string(),
            };
            Some((text, e + 1))
        });
        match known {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_reader_sees() {
        let d = read(
            "<!DOCTYPE html><html><head><title>A &amp; B</title><style>p{}</style>\
             <script>if (a</b) document.write('<p>no</p>')</script></head><body>\
             <h1>Hello</h1><p>One\n two <a href='/x?a=1&amp;b=2'>a <b>link</b></a>. 3 < 4\
             <ul><li>first<li>second</ul><pre>a\n  b</pre><img alt='a cat' src=c.png>",
        );
        assert_eq!(d.title, "A & B");
        assert!(
            d.text.contains("# Hello\n\nOne two a link. 3 < 4"),
            "{}",
            d.text
        );
        assert!(d.text.contains("- first\n- second"), "{}", d.text);
        assert!(d.text.contains("a\n  b"), "{}", d.text);
        assert!(d.text.contains("[picture: a cat]"));
        assert!(!d.text.contains("no"));
        assert_eq!(d.links, [("a link".to_string(), "/x?a=1&b=2".to_string())]);
    }

    #[test]
    fn leaves_out_what_a_reader_cannot_see() {
        for hidden in [
            "<div hidden>SECRET</div>",
            "<div hidden=until-found><div>x</div>SECRET</div>",
            "<p style='display : none'>SECRET</p>",
            "<p style='DISPLAY:none !important'>SECRET<p>",
            "<p style='d\\69splay:none'>SECRET</p>",
            "<p style='dis/**/play:none'>SECRET</p>",
            "<p style='display:&#110;one'>SECRET</p>",
            "<span style='visibility:hidden'>SECRET</span>",
            "<span style='opacity:0.0'>SECRET</span>",
            "<span style='font-size:0px'>SECRET</span>",
            "<span style='color:transparent'>SECRET</span>",
            "<span style='color:rgba(0, 0, 0, 0)'>SECRET</span>",
            "<div style='position:absolute;left:-9999px'>SECRET</div>",
            "<div style='text-indent:-9999px'>SECRET</div>",
            "<span class='a sr-only'>SECRET</span>",
            "<!-- SECRET -->",
            "<!-- <p> --><script>'</div>SECRET'</script>",
            "<style>SECRET</style>",
            "<template><p>SECRET</p></template>",
            "<noscript>SECRET</noscript>",
            "<svg><text>SECRET</text></svg>",
            "<textarea>SECRET</textarea>",
            "<iframe>SECRET</iframe>",
            "<select><option>SECRET</select>",
            "<a hidden href='https://x.example/SECRET'>SECRET</a>",
            "<img hidden alt='SECRET'>",
            "<input value='SECRET'>",
            "<p title='SECRET' data-x='SECRET'></p>",
        ] {
            let d = read(&format!("<body><p>before</p>{hidden}<p>after</p>"));
            assert!(!format!("{d:?}").contains("SECRET"), "{hidden}: {d:?}");
            assert!(
                d.text.contains("before") && d.text.contains("after"),
                "{hidden}: {d:?}"
            );
        }
    }

    #[test]
    fn prefers_the_main_part() {
        let long = "word ".repeat(60);
        let d = read(&format!(
            "<nav><a href=/n>menu</a></nav><main>{long}<a href=/m>m</a></main><footer>foot</footer>"
        ));
        assert!(!d.text.contains("menu") && !d.text.contains("foot"));
        assert_eq!(d.links.len(), 1);
        // A page that is only a menu still says something.
        assert!(read("<nav>menu</nav>").text.contains("menu"));
    }

    #[test]
    fn broken_and_hostile_markup_ends() {
        let n = 200_000;
        for bad in [
            "<div>".repeat(n),
            "<p hidden>".repeat(n),
            "<a href=x>".repeat(n),
            "<".repeat(n),
            "<a ".repeat(n),
            "<!--".repeat(n),
            "</".repeat(n),
            "<script></".repeat(n),
            "&#".repeat(n),
            format!("<a {}>", "b=c ".repeat(n)),
            format!("<a {}", "'".repeat(n)),
            "<p \u{e9}\u{e9}=\u{e9}>\u{e9}</p\u{e9}><\u{e9}>&\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9};"
                .into(),
        ] {
            let start = std::time::Instant::now();
            read(&bad);
            assert!(start.elapsed().as_secs() < 5, "{}", &bad[..5]);
        }
    }
}
