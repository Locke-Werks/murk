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
/// A closing tag inside one of these does not close what is around it.
const WALLS: &[&str] = &[
    "table", "template", "object", "marquee", "applet", "svg", "math",
];
const TABLE: &[&str] = &["table", "tbody", "thead", "tfoot"];
/// What a page's head may hold. Anything else ends it.
const IN_HEAD: &[&str] = &[
    "html", "head", "title", "style", "script", "base", "link", "meta", "noscript", "template",
];
/// Longer addresses are neither opened nor joined to others.
const HREF: usize = 2000;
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

/// An element being left out.
struct Skip {
    name: String,
    /// How many of that name are open.
    open: usize,
    /// How many elements are open in it that its closing tag cannot reach out of.
    walls: usize,
}

impl Skip {
    /// Whether it is a span or the like, which a closing block takes along.
    fn inline(&self) -> bool {
        let n = self.name.as_str();
        !BLOCK.contains(&n) && !DROP.contains(&n) && !WALLS.contains(&n) && !self.cell()
    }

    fn cell(&self) -> bool {
        matches!(self.name.as_str(), "td" | "th")
    }

    fn wall(&self, tag: &str) -> bool {
        WALLS.contains(&tag)
            || match self.name.as_str() {
                "li" => matches!(tag, "ul" | "ol"),
                "dt" | "dd" => tag == "dl",
                // Not those whose closing tag is often left out.
                _ if self.inline() => {
                    BLOCK.contains(&tag)
                        && !matches!(tag, "br" | "hr" | "p" | "li" | "dt" | "dd" | "tr")
                }
                _ => false,
            }
    }

    /// Whether the start of this element ends the one left out.
    fn ends_before(&self, tag: &str) -> bool {
        match self.name.as_str() {
            "p" => BLOCK.contains(&tag) && tag != "br",
            "li" => tag == "li",
            "dt" | "dd" => matches!(tag, "dt" | "dd"),
            "tr" => tag == "tr" || TABLE[1..].contains(&tag),
            "td" | "th" => matches!(tag, "td" | "th" | "tr") || TABLE[1..].contains(&tag),
            _ => false,
        }
    }

    /// Whether the end of this element around it ends the one left out.
    fn ends_with(&self, tag: &str) -> bool {
        match self.name.as_str() {
            "p" => BLOCK.contains(&tag) && tag != "br",
            "li" => matches!(tag, "ul" | "ol"),
            "dt" | "dd" => tag == "dl",
            "tr" => TABLE.contains(&tag),
            "td" | "th" => tag == "tr" || TABLE.contains(&tag),
            _ => self.inline() && BLOCK.contains(&tag) && !matches!(tag, "br" | "p"),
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
        let has = |name: &str| self.attrs.iter().any(|(k, _)| k == name);
        // React sends content in such elements and shows it with a script.
        let sent_ahead = || self.attr("id").is_some_and(|id| id.starts_with("S:"));
        (has("hidden") && !sent_ahead())
            || has("popover")
            || (self.name == "dialog" && !has("open"))
            || self.attr("class").is_some_and(|c| {
                !c.contains("not-sr-only")
                    && c.split_whitespace()
                        .any(|c| HIDDEN_CLASSES.contains(&c.to_ascii_lowercase().as_str()))
            })
            || self
                .attr("style")
                .is_some_and(|s| hides(&s, matches!(self.name.as_str(), "td" | "th")))
    }
}

/// Whether an inline style keeps text away from a reader. Table cells get sizes of
/// zero for the layout, with the real size further inside.
fn hides(style: &str, cell: bool) -> bool {
    // Escapes and comments in an inline style have no honest use, but for one that
    // old browsers alone understood.
    let style = style.replace("\\9", "");
    if style.contains('\\') || style.contains("/*") {
        return true;
    }
    let flat: String = style
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
        .replace("!important", "")
        .replace("calc(", "(");
    // Without the first, what does not fit in a box is still shown. With the second,
    // a background shows through the letters.
    let cuts = flat.contains("overflow");
    let painted = flat.contains("background-clip:text");
    flat.split(';')
        .filter_map(|d| d.split_once(':'))
        .any(|(k, v)| {
            // What is left of a calc() around a single value.
            let v = match v.strip_prefix('(') {
                Some(v) => v.trim_start_matches('(').trim_end_matches(')'),
                None => v,
            };
            let clear = || match v.strip_prefix('#') {
                Some(h) => {
                    (h.len() == 4 && h.ends_with('0')) || (h.len() == 8 && h.ends_with("00"))
                }
                None => {
                    v == "transparent"
                        || (v.contains('(')
                            && [",0)", ",0%)", "/0)", "/0%)"]
                                .iter()
                                .any(|e| v.ends_with(e)))
                            && (v.contains("a(") || v.contains('/'))
                }
            };
            let zero = || {
                let n = v.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                n.parse::<f32>().is_ok_and(|n| n < 0.05)
            };
            // Far enough to be off the screen, not a hanging indent.
            let far = || {
                let unit = v.trim_start_matches(|c: char| !c.is_ascii_alphabetic() && c != '%');
                let most = match unit {
                    "em" | "rem" | "ch" | "ex" => -30.0,
                    // A column moved beside another.
                    "%" if k.starts_with("margin") => return false,
                    "%" | "vw" | "vh" => -100.0,
                    _ => -500.0,
                };
                let n = &v[..v.len() - unit.len()];
                n.parse::<f32>().is_ok_and(|n| n <= most)
            };
            // Cut down to nothing, or to one pixel.
            let nothing = || {
                v.starts_with("rect(")
                    && v.chars()
                        .filter(char::is_ascii_digit)
                        .all(|c| matches!(c, '0' | '1'))
            };
            match k {
                "display" => v == "none",
                "visibility" => v == "hidden" || v == "collapse",
                "content-visibility" => v == "hidden",
                "opacity" => zero(),
                "font-size" | "width" | "max-width" if cell => false,
                "font-size" => zero(),
                "height" | "width" | "max-height" | "max-width" => zero() && cuts,
                "font" => v.starts_with("0/") || v.starts_with("0px") || v.starts_with("0em"),
                "color" | "-webkit-text-fill-color" => clear() && !painted,
                "text-indent" | "left" | "top" | "right" | "bottom" | "margin-left"
                | "margin-top" => far(),
                "clip" => nothing(),
                "clip-path" => v.starts_with("inset(50%") || v.starts_with("inset(100%"),
                "scale" => zero(),
                "transform" => ["scale(0", "scale3d(0", "scalex(0", "scaley(0"]
                    .iter()
                    .filter_map(|s| v.strip_prefix(s))
                    .any(|rest| rest.starts_with([')', ','])),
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
        // Another name that only starts the same closes nothing.
        let ends = |b: &u8| b.is_ascii_whitespace() || matches!(b, b'/' | b'>');
        if rest.len() >= name.len()
            && rest[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            && rest.get(name.len()).is_none_or(ends)
        {
            return start;
        }
        at = start + 2;
    }
    html.len()
}

/// The length of a comment that starts here.
fn comment(html: &str) -> usize {
    let mut at = 2;
    while let Some(i) = html[at..].find("--") {
        let rest = &html[at + i + 2..];
        if rest.starts_with('>') {
            return at + i + 3;
        }
        // Another way to end one, by mistake, that browsers accept.
        if rest.starts_with("!>") && at + i > 2 {
            return at + i + 4;
        }
        at += i + 1;
    }
    html.len()
}

/// Everything visible, that without the chrome, the articles, and the main part.
type Outs = [Out; 4];

/// How many elements of each kind are open.
#[derive(Default)]
struct Place {
    chrome: usize,
    article: usize,
    main: usize,
}

impl Place {
    /// Which of the outputs text goes to here.
    fn on(&self) -> [bool; 4] {
        let content = self.chrome == 0;
        [
            true,
            content,
            content && self.article > 0,
            content && self.main > 0,
        ]
    }

    fn count(&mut self, name: &str) -> Option<&mut usize> {
        match name {
            "main" => Some(&mut self.main),
            "article" => Some(&mut self.article),
            // Inside the content, these are notes to it.
            "aside" if self.main + self.article > 0 => None,
            "nav" | "footer" | "aside" => Some(&mut self.chrome),
            _ => None,
        }
    }
}

pub fn read(html: &str) -> Doc {
    let mut doc = Doc::default();
    let mut outs: Outs = Default::default();
    let mut place = Place::default();
    let (mut pre, mut head) = (0usize, false);
    let mut skip: Option<Skip> = None;
    let mut link: Option<(String, String)> = None;
    let mut at = 0;

    while at < html.len() {
        let next = html[at..].find('<').map_or(html.len(), |i| at + i);
        if next > at && skip.is_none() && !head {
            let text = decode(&html[at..next]);
            for (o, on) in outs.iter_mut().zip(place.on()) {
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
            at = next + comment(rest);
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
            if ending {
                // A browser takes this for a comment.
                at = rest.find('>').map_or(html.len(), |i| next + i + 1);
                continue;
            }
            // Not markup after all.
            if skip.is_none() && !head {
                for (o, on) in outs.iter_mut().zip(place.on()) {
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
            if let Some(s) = &mut skip {
                if s.walls == 0 && s.name != name && s.ends_with(name) {
                    skip = None;
                } else {
                    if s.name == name && s.walls == 0 {
                        s.open -= 1;
                        if s.open == 0 {
                            skip = None;
                        }
                    } else if s.name != name && s.wall(name) {
                        s.walls = s.walls.saturating_sub(1);
                    }
                    continue;
                }
            }
            match name {
                "head" => head = false,
                "pre" => pre = pre.saturating_sub(1),
                "a" => finish_link(&mut link, &mut outs, place.on()),
                _ => {}
            }
            if block {
                outs.iter_mut().for_each(Out::new_line);
            }
            if let Some(n) = place.count(name) {
                *n = n.saturating_sub(1);
            }
            continue;
        }

        let drawing = |s: &Skip| s.walls > 0 || s.name == "svg" || s.name == "math";
        if RAW.contains(&name) && t.closed && skip.as_ref().is_some_and(drawing) {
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
        if let Some(s) = &mut skip {
            if s.walls == 0 && s.ends_before(name) {
                skip = None;
            } else {
                if s.name == name {
                    s.open += usize::from(s.walls == 0);
                } else if s.wall(name) {
                    s.walls += 1;
                }
                continue;
            }
        }
        let void = VOID.contains(&name);
        if !IN_HEAD.contains(&name) {
            // Its closing tag may be left out.
            head = false;
        }
        if DROP.contains(&name) || (t.hidden() && !void) {
            // A page hidden as a whole until its script runs is still a page.
            if name != "body" && name != "html" && !(t.closed && matches!(name, "svg" | "math")) {
                skip = Some(Skip {
                    name: name.to_string(),
                    open: 1,
                    walls: 0,
                });
            }
            continue;
        }
        if let Some(n) = place.count(name) {
            *n += 1;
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
            "base" if doc.base.is_none() => doc.base = t.attr("href").filter(|h| h.len() <= HREF),
            "pre" => pre += 1,
            "a" => {
                finish_link(&mut link, &mut outs, place.on());
                link = t
                    .attr("href")
                    .filter(|h| h.len() <= HREF)
                    .map(|h| (String::new(), h));
            }
            _ => {}
        }
        let alt = (name == "img" && !t.hidden())
            .then(|| t.attr("alt"))
            .flatten()
            .filter(|a| !a.trim().is_empty())
            .map(|a| format!("[picture: {}]", a.trim()));
        for (o, on) in outs.iter_mut().zip(place.on()) {
            if on {
                o.push(mark, true);
                if let Some(a) = &alt {
                    o.push(a, false);
                }
            }
        }
    }
    finish_link(&mut link, &mut outs, place.on());

    let long = |i: usize| outs[i].text.len();
    let pick = if long(3) >= ENOUGH {
        3
    } else if long(2) >= ENOUGH && long(2) >= long(1) / 3 {
        // Unless the articles are teasers or comments beside the content.
        2
    } else {
        usize::from(long(1) >= ENOUGH)
    };
    let Out { text, links } = std::mem::take(&mut outs[pick]);
    doc.text = text;
    doc.links = links;
    doc
}

fn finish_link(link: &mut Option<(String, String)>, outs: &mut Outs, on: [bool; 4]) {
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
    ("aacute", "\u{e1}"),
    ("iacute", "\u{ed}"),
    ("oacute", "\u{f3}"),
    ("uacute", "\u{fa}"),
    ("acirc", "\u{e2}"),
    ("ecirc", "\u{ea}"),
    ("icirc", "\u{ee}"),
    ("ocirc", "\u{f4}"),
    ("ucirc", "\u{fb}"),
    ("atilde", "\u{e3}"),
    ("otilde", "\u{f5}"),
    ("aring", "\u{e5}"),
    ("aelig", "\u{e6}"),
    ("oslash", "\u{f8}"),
    ("iquest", "\u{bf}"),
    ("iexcl", "\u{a1}"),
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
            "<script></scriptx>SECRET</script>",
            "<textarea></textareas>SECRET</textarea>",
            "<dialog>SECRET</dialog>",
            "<div popover>SECRET</div>",
            "<div hidden><table><tr><td></div>SECRET</table></div>",
            "<div hidden><template></div></template>SECRET</div>",
            "<template><table></template>SECRET</table></template>",
            "<div style='height:0;overflow:hidden'>SECRET</div>",
            "<div style='content-visibility:hidden'>SECRET</div>",
            "<div style='transform:scale(0, 0)'>SECRET</div>",
            "<div style='position:fixed;left:calc(-9999px)'>SECRET</div>",
            "<div style='font:0/0 a'>SECRET</div>",
            "<div style='color:#0000'>SECRET</div>",
            "<div style='color:rgb(0 0 0 / 0)'>SECRET</div>",
            "<div style='opacity:calc(0)'>SECRET</div>",
            "<p style='display:none'>a<br>SECRET</p>",
            "<template/>SECRET</template>",
            "a</ SECRET>b",
            "<span hidden><div></span>SECRET</div></span>",
            "<div style='text-indent:-999em'>SECRET</div>",
            "<div style='clip:rect(1px, 1px, 1px, 1px)'>SECRET</div>",
            "<ul><li hidden>a<ul><li>SECRET</ul>SECRET</li></ul>",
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
    fn leaves_ordinary_styles_alone() {
        for shown in [
            "<p style='color:#000'>SHOWN</p>",
            "<p style='color:rgb(0,0,0)'>SHOWN</p>",
            "<p style='color:rgba(0,0,0,0.5)'>SHOWN</p>",
            "<div style='left:calc(50% - 10px);height:auto;width:100%'>SHOWN</div>",
            "<div style='transform:scale(0.9)'>SHOWN</div>",
            "<dialog open>SHOWN</dialog>",
            "<div hidden><table></table></div>SHOWN",
            "<p style='text-indent:-1.5em'>SHOWN</p>",
            "<p style='margin-top:-100px'>SHOWN</p>",
            "<p style='margin-left:calc(-50vw + 50%)'>SHOWN</p>",
            "<p style='width:100px\\9'>SHOWN</p>",
            "<p style='clip:rect(0,500px,500px,0)'>SHOWN</p>",
            "<h1 style='-webkit-background-clip:text;color:transparent'>SHOWN</h1>",
            "<table><tr><td style='font-size:0px'><p>SHOWN</p></table>",
            "<span class='sr-only sm:not-sr-only'>SHOWN</span>",
            "<div hidden id='S:0'>SHOWN</div>",
            "<head><title>T</title><h1>SHOWN</h1>",
            "<ul><li hidden>a<li>SHOWN</ul>",
            "<ul><li hidden>a</ul><p>SHOWN",
            "<table><tr style='display:none'><td>a<tr><td>SHOWN</table>",
            "<table><tr><td hidden>a<td>SHOWN</table>",
            "<div><span hidden>x</div><p>SHOWN",
            "<svg><title/><path/></svg><p>SHOWN",
            "<!-- a --!>SHOWN",
            "<main><aside>SHOWN</aside></main>",
        ] {
            assert!(read(shown).text.contains("SHOWN"), "{shown}");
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
        // Teasers beside the content do not take its place.
        let d = read(&format!(
            "<div>POST {}</div>{}",
            long.repeat(9),
            format!("<article>{}</article>", "tease ".repeat(10)).repeat(8)
        ));
        assert!(d.text.contains("POST"));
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
