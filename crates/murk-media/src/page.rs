//! What a link is and what is shown of it. The text of a page comes from strangers and
//! may be cut off anywhere.

use crate::Preview;
use crate::net::host_name;
use std::collections::HashMap;

/// How many redirects one request may follow.
pub const REDIRECTS: usize = 5;

/// What a link leads to, by the content type of the answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// A picture. The preview is complete once its `image` is the downloaded file.
    Image(Preview),
    /// Video ("movie") or sound ("audio"), played from the link itself. The rest of
    /// the answer is not needed.
    Media(Preview),
    /// A page: `card` makes its preview from its first bytes, `Limits::html` at most.
    Page,
}

/// The preview of a page, and the picture it still lacks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub preview: Preview,
    /// Absolute address of the picture for `Preview::image`. The page chose it, so it
    /// needs the same checks as any link. The card is shown without it if it fails.
    pub picture: Option<String>,
}

/// Whether a link is one that gets previews at all.
pub fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

pub fn is_image(content_type: &str) -> bool {
    kind(content_type, "image/")
}

fn kind(content_type: &str, start: &str) -> bool {
    content_type
        .as_bytes()
        .get(..start.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(start.as_bytes()))
}

/// What to make of an answer, or `None` when there is nothing to show. `address` is
/// `url` as the HTTP client writes it, with the host in ASCII; the site is named from it.
/// YouTube links are known before any request, see `youtube_picture`.
pub fn content(url: &str, address: &str, content_type: &str) -> Option<Content> {
    if is_image(content_type) {
        return Some(Content::Image(Preview {
            url: url.into(),
            kind: "image".into(),
            ..Default::default()
        }));
    }
    let movie = kind(content_type, "video/");
    if movie || kind(content_type, "audio/") {
        let name = url.rsplit('/').next().unwrap_or_default();
        return Some(Content::Media(Preview {
            url: url.into(),
            kind: if movie { "movie" } else { "audio" }.into(),
            title: name
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .to_string(),
            site: host_name(address).unwrap_or_default(),
            ..Default::default()
        }));
    }
    (kind(content_type, "text/html") || kind(content_type, "application/xhtml"))
        .then_some(Content::Page)
}

pub fn youtube_id(url: &str) -> Option<&str> {
    let rest = url
        .split_once("youtube.com/watch?v=")
        .or_else(|| url.split_once("youtu.be/"))
        .or_else(|| url.split_once("youtube.com/shorts/"))?
        .1;
    let id = &rest[..rest.find(['&', '?', '#', '/']).unwrap_or(rest.len())];
    (id.len() == 11).then_some(id)
}

/// The address of a YouTube video's picture, or `None` for any other link.
pub fn youtube_picture(url: &str) -> Option<String> {
    youtube_id(url).map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"))
}

/// The preview of a YouTube link. `page` is the preview of its page, if that could be
/// had; the video is shown without it too.
pub fn youtube_preview(url: &str, page: Option<Preview>) -> Preview {
    Preview {
        url: url.into(),
        kind: "video".into(),
        site: "YouTube".into(),
        image: None,
        ..page.unwrap_or_default()
    }
}

/// The card of the page at `url` from its first bytes, or `None` if it says nothing
/// about itself. When redirects led elsewhere, `card_at` finds its picture.
pub fn card(url: &str, html: &[u8]) -> Option<Card> {
    card_at(url, url, html)
}

/// The card for the link `url`, whose page was in the end found at `address`.
pub fn card_at(url: &str, address: &str, html: &[u8]) -> Option<Card> {
    let html = &String::from_utf8_lossy(html);
    let meta = parse_meta(html);
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| meta.get(*k).filter(|v| !v.is_empty()).cloned())
            .unwrap_or_default()
    };
    let mut title = get(&["og:title", "twitter:title"]);
    if title.is_empty() {
        title = html_title(html).unwrap_or_default();
    }
    let description = get(&["og:description", "twitter:description", "description"]);
    if title.is_empty() && description.is_empty() {
        return None;
    }
    let mut site = get(&["og:site_name"]);
    if site.is_empty() {
        site = host(url).to_string();
    }
    let picture = get(&["og:image", "og:image:url", "twitter:image"]);
    Some(Card {
        preview: Preview {
            url: url.into(),
            kind: "card".into(),
            title: truncate(&title, 200),
            description: truncate(&description, 400),
            site,
            image: None,
        },
        picture: (!picture.is_empty()).then(|| absolute(address, &picture)),
    })
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let h = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    h.strip_prefix("www.").unwrap_or(h)
}

fn absolute(base: &str, link: &str) -> String {
    if is_web(link) {
        return link.into();
    }
    let scheme = if base.starts_with("http://") {
        "http"
    } else {
        "https"
    };
    if let Some(rest) = link.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    let rest = base.split_once("://").map(|(_, r)| r).unwrap_or(base);
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let (authority, page) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (path, query) = link.split_at(link.find(['?', '#']).unwrap_or(link.len()));
    let folder = &page[..page.rfind('/').unwrap_or(0)];
    let path = if path.is_empty() {
        page.to_string()
    } else if path.starts_with('/') {
        without_dots(path)
    } else {
        without_dots(&format!("{folder}/{path}"))
    };
    format!("{scheme}://{authority}{path}{query}")
}

/// A path that starts with a slash, its `.` and `..` worked out.
fn without_dots(path: &str) -> String {
    let mut out = Vec::new();
    let mut parts = path.split('/').skip(1).peekable();
    while let Some(part) = parts.next() {
        let dots = matches!(part, "." | "..");
        if part == ".." {
            out.pop();
        }
        if !dots {
            out.push(part);
        } else if parts.peek().is_none() {
            out.push("");
        }
    }
    format!("/{}", out.join("/"))
}

/// `<meta property|name=... content=...>` pairs, keys lowercased, entities decoded.
fn parse_meta(html: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<meta") {
        let start = pos + i;
        let end = lower[start..]
            .find('>')
            .map(|e| start + e)
            .unwrap_or(lower.len());
        let tag = &html[start..end];
        let key = attr(tag, "property").or_else(|| attr(tag, "name"));
        if let (Some(k), Some(v)) = (key, attr(tag, "content")) {
            out.entry(k.to_ascii_lowercase())
                .or_insert_with(|| decode(&v));
        }
        pos = end;
        if lower[pos..].starts_with("</head") || pos >= lower.len() {
            break;
        }
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        // Must be a whole attribute name.
        if at > 0 && !lower.as_bytes()[at - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = lower[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let offset = tag.len() - rest.len();
        let value = tag[offset..].trim_start();
        let q = value.chars().next()?;
        if q == '"' || q == '\'' {
            let v = &value[1..];
            return v.find(q).map(|e| v[..e].to_string());
        }
        let e = value
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(value.len());
        return Some(value[..e].to_string());
    }
    None
}

fn html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let s = lower.find("<title")?;
    let s = s + lower[s..].find('>')? + 1;
    let e = s + lower[s..].find("</title")?;
    Some(decode(html[s..e].trim()))
}

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // In bytes: the tenth may be inside a character.
        let Some(end) = rest.bytes().take(10).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16)
                .ok()
                .and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn truncate(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        return s;
    }
    let mut t: String = s.chars().take(n).collect();
    t.push('\u{2026}');
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn opengraph() {
        let html = r#"<html><head><title>Fallback</title>
            <meta property="og:title" content="Murk &amp; friends">
            <meta name='description' content='An IRC client'>
            <meta property=og:image content="/img/card.png">
            </head><body>"#;
        let m = parse_meta(html);
        assert_eq!(m["og:title"], "Murk & friends");
        assert_eq!(m["description"], "An IRC client");
        assert_eq!(m["og:image"], "/img/card.png");
        assert_eq!(html_title(html).as_deref(), Some("Fallback"));
        assert_eq!(
            absolute("https://ex.com/a/b", "/img/card.png"),
            "https://ex.com/img/card.png"
        );
        assert_eq!(
            absolute("https://ex.com/a", "//cdn.ex/x.png"),
            "https://cdn.ex/x.png"
        );

        let card = card("https://www.ex.com/a/b", html.as_bytes()).unwrap();
        assert_eq!(
            card.picture.as_deref(),
            Some("https://www.ex.com/img/card.png")
        );
        assert_eq!(
            card.preview,
            Preview {
                url: "https://www.ex.com/a/b".into(),
                kind: "card".into(),
                title: "Murk & friends".into(),
                description: "An IRC client".into(),
                site: "ex.com".into(),
                image: None,
            }
        );
    }

    #[test]
    fn a_picture_named_relative_to_its_page() {
        for (page, link, want) in [
            ("https://ex.com/a/b", "c.png", "https://ex.com/a/c.png"),
            ("https://ex.com/a/b/", "c.png", "https://ex.com/a/b/c.png"),
            ("https://ex.com/a/b/c", "../d.png", "https://ex.com/a/d.png"),
            (
                "https://ex.com/a/",
                "./d.png?v=../1",
                "https://ex.com/a/d.png?v=../1",
            ),
            ("https://ex.com/a", "../../d.png", "https://ex.com/d.png"),
            ("https://ex.com/a/b", "/x/../d.png", "https://ex.com/d.png"),
            (
                "https://ex.com/a/b?p=/x/y#/z/",
                "c.png",
                "https://ex.com/a/c.png",
            ),
            (
                "https://ex.com/a/b?x=1#t",
                "?pic=1",
                "https://ex.com/a/b?pic=1",
            ),
            ("http://ex.com:8080", "c.png", "http://ex.com:8080/c.png"),
            ("http://ex.com/a/b", "//cdn.ex", "http://cdn.ex"),
        ] {
            assert_eq!(absolute(page, link), want, "{link} on {page}");
        }
    }

    #[test]
    fn a_query_right_after_the_host_stays_out_of_the_picture_address() {
        for page in [
            "https://ex.com?x=1",
            "https://ex.com?x=/a/b",
            "https://ex.com#t",
            "https://ex.com#/a/b",
        ] {
            for link in ["/c.png", "c.png"] {
                assert_eq!(absolute(page, link), "https://ex.com/c.png", "{page}");
            }
        }
    }

    #[test]
    fn youtube() {
        assert_eq!(
            youtube_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1"),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            youtube_id("https://youtu.be/dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(youtube_id("https://example.com/"), None);

        let url = "https://youtu.be/dQw4w9WgXcQ";
        assert_eq!(
            youtube_picture(url).as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
        let page = card("https://other.example/", b"<title>A song</title>").unwrap();
        for (page, title) in [(None, ""), (Some(page.preview), "A song")] {
            let p = youtube_preview(url, page);
            assert_eq!(
                [&p.url, &p.kind, &p.site, &p.title],
                [url, "video", "YouTube", title]
            );
        }
    }

    #[test]
    fn content_types() {
        let url = "https://\u{fc}.example:8080/a/Clip%201.mp4?x=1#t";
        let address = "https://xn--tda.example:8080/a/Clip%201.mp4?x=1#t";
        let of = |t| content(url, address, t);
        for (content_type, kind) in [("Video/MP4", "movie"), ("audio/ogg; codecs=opus", "audio")] {
            let Some(Content::Media(p)) = of(content_type) else {
                panic!("{content_type}");
            };
            assert_eq!(
                [&p.url, &p.kind, &p.title, &p.site],
                [url, kind, "Clip%201.mp4", "xn--tda.example"]
            );
        }
        let Some(Content::Image(p)) = of("IMAGE/png") else {
            panic!("not an image");
        };
        assert_eq!([&p.url, &p.kind, &p.title, &p.site], [url, "image", "", ""]);
        for page in ["text/html", "Text/HTML; charset=x", "application/xhtml+xml"] {
            assert_eq!(of(page), Some(Content::Page));
        }
        for other in ["", "ima", "text/plain", "application/pdf", "imag\u{e9}/x"] {
            assert_eq!(of(other), None);
        }
    }

    #[test]
    fn an_ampersand_before_other_letters() {
        // The tenth byte after each ampersand is inside a character.
        for s in [
            "& caf\u{e9}\u{e9}\u{e9}\u{e9}",
            "Q&\u{1f600}\u{1f600}\u{1f600}",
        ] {
            assert_eq!(decode(s), s);
        }
        // Not an entity either, though it ends like one.
        for s in ["&\u{e9};", "&#\u{e9};", "&#x\u{e9};", "&;", "&#;", "&#x;"] {
            assert_eq!(decode(s), s);
        }
    }

    #[test]
    fn hosts_and_entities() {
        assert_eq!(host("https://www.example.com:443/x"), "example.com:443");
        assert_eq!(decode("a &#x41; &#66; &bogus; &"), "a A B &bogus; &");
    }

    #[test]
    fn a_page_cut_off_anywhere() {
        let page = "<TITLE a=\u{e9}>\u{130}&\u{1f600}\u{1f600}&#xe9;\u{e9}</TITLE><meta \
            name=description content='&\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}'><meta content=\u{2003}\u{1f600}\
            /x property\u{a0}=\u{2003}\"og:image\"/><meta property=og:site_name content=\"\u{e9}>\
            <meta =\u{e9} name= content=>";
        for end in 0..=page.len() {
            // Both cut inside characters, which leaves text that is not UTF-8.
            card("https://ex.com", &page.as_bytes()[..end]);
            card("https://ex.com", &page.as_bytes()[end..]);
        }
    }

    #[test]
    fn broken_pages_in_every_order() {
        let parts: [&[u8]; 16] = [
            b"<meta",
            b" property",
            b" name",
            b" content",
            b"=",
            b"\"",
            b"'",
            b">",
            b"<title",
            b"</title",
            b"og:title",
            b"&",
            b"#x",
            b";",
            "\u{1f600}".as_bytes(),
            b"\xff\xe9",
        ];
        // A fixed sequence, so that a failure can be repeated.
        let mut n = 1u32;
        for _ in 0..20_000 {
            let mut page = Vec::new();
            for _ in 0..24 {
                n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                page.extend_from_slice(parts[(n >> 28) as usize]);
            }
            card("https://ex.com/", &page);
            card(&String::from_utf8_lossy(&page), &page);
        }
    }

    #[test]
    fn hostile_pages_take_no_longer_than_others() {
        let wrap = |start: &str, unit: &str, end: &str| {
            let n = (512 * 1024 - start.len() - end.len()) / unit.len();
            format!("{start}{}{end}", unit.repeat(n)).into_bytes()
        };
        let mut pages = vec![vec![0xff; 512 * 1024]];
        for unit in [
            "<meta",
            "<meta ",
            "<meta>",
            "<meta name=a content=&",
            "<title",
        ] {
            pages.push(wrap("", unit, ""));
            pages.push(wrap("", unit, ">"));
        }
        for unit in [
            " ", "=", "&", "&#", "&;", "\u{e9}", " name", " name ", " name=", " content",
            "property", "\"", "'",
        ] {
            pages.push(wrap("<meta ", unit, ">"));
            pages.push(wrap("<meta name=description content=\"", unit, "\">"));
            pages.push(wrap("<title>", unit, "</title>"));
            pages.push(wrap("<title>", unit, ""));
        }
        for page in pages {
            let start = Instant::now();
            card("https://ex.com/", &page);
            // A few milliseconds each; the square of 512 KB would take minutes.
            let took = start.elapsed();
            let head = String::from_utf8_lossy(&page[..40]).into_owned();
            assert!(took < Duration::from_secs(5), "{took:?} for {head}");
        }
    }
}
