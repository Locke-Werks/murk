//! The HTTP request that takes a file to a `draft/FILEHOST`, and what the answer means.
//!
//! The file is the raw body of a POST with `Content-Type` and `Content-Disposition`,
//! answered by `201 Created` and a `Location` header. Nothing here does I/O: the
//! caller sends the request with whatever HTTP client it has.

use std::fmt;
use std::path::Path;

/// Larger files are refused before any bytes are sent, unless the caller has
/// another limit.
pub const MAX_BYTES: u64 = 500 * 1024 * 1024;

const UNUSABLE: &str = "the host gave an unusable file URL";

/// How to authenticate to the host.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    Bearer(String),
    Basic { user: String, pass: String },
    None,
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Auth::Bearer(_) => f.write_str("Bearer(..)"),
            Auth::Basic { user, .. } => write!(f, "Basic {{ user: {user:?}, .. }}"),
            Auth::None => f.write_str("None"),
        }
    }
}

/// What to send, with the bytes of the file as the body.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    /// Values are UTF-8 and not only ASCII: a file name goes out as it is.
    pub headers: Vec<(String, String)>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, v)| match k.as_str() {
                "Authorization" => (k.as_str(), ".."),
                _ => (k.as_str(), v.as_str()),
            })
            .collect();
        let url = Parts::of(&self.url).map(|p| format!("{}{}", p.origin(), p.rest));
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &url)
            .field("headers", &headers)
            .finish()
    }
}

/// A best guess at the type, from the extension. The host decides for itself
/// from the bytes; this only has to be close enough to send.
pub fn mime_for(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

/// Whether a file of this size may be sent at all.
pub fn check_size(size: u64, max: u64) -> Result<(), String> {
    if size == 0 {
        return Err("the file is empty".into());
    }
    if size > max {
        return Err(format!(
            "the file is {} MB; the limit is {} MB",
            size / 1_000_000,
            max / 1_000_000
        ));
    }
    Ok(())
}

/// The request that uploads a file of `length` bytes.
///
/// `endpoint` may be plain http, which people use for a host in their own network.
/// Only an address that a server advertises has to be https, and whoever reads it
/// from the server checks that.
pub fn prepare(
    endpoint: &str,
    auth: &Auth,
    file_name: &str,
    mime: &str,
    length: u64,
    max: u64,
) -> Result<Request, String> {
    check_size(length, max)?;
    let url = endpoint.trim();
    if Parts::of(url).is_none() || url.contains(char::is_control) {
        return Err("upload failed: the file host's address is not an http or https URL".into());
    }
    let safe_name: String = file_name
        .chars()
        .map(|c| {
            if c == '"' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut headers = vec![
        ("Content-Type".to_string(), mime.to_string()),
        ("Content-Length".to_string(), length.to_string()),
        (
            "Content-Disposition".to_string(),
            format!("attachment; filename=\"{safe_name}\""),
        ),
    ];
    match auth {
        Auth::Bearer(t) => headers.push(("Authorization".into(), format!("Bearer {t}"))),
        Auth::Basic { user, pass } => headers.push((
            "Authorization".into(),
            format!("Basic {}", base64(format!("{user}:{pass}").as_bytes())),
        )),
        Auth::None => {}
    }
    // A line break in a token would start a header of its own.
    if let Some((name, _)) = headers.iter().find(|(_, v)| v.contains(char::is_control)) {
        return Err(format!(
            "upload failed: {name} has a character that cannot be sent"
        ));
    }
    Ok(Request {
        method: "POST",
        url: url.to_string(),
        headers,
    })
}

/// The public URL of the file, or why there is none, from the host's answer.
/// `location` is the `Location` header.
pub fn finish(
    endpoint: &str,
    status: u16,
    location: Option<&str>,
    body: &str,
) -> Result<String, String> {
    if !(200..300).contains(&status) {
        let why = body.trim();
        return Err(match status {
            401 | 403 => "the file host refused the upload token".into(),
            413 => "the file is too large for the host".into(),
            415 => "the host only takes images, video and audio".into(),
            _ if !why.is_empty() && why.len() < 200 => format!("upload failed: {why}"),
            _ => format!("upload failed: HTTP {status}"),
        });
    }
    // Location is the standard answer; murk-files also returns it in JSON.
    let url = location
        .map(str::to_string)
        .or_else(|| json_url(body))
        .ok_or("the host did not say where the file went")?;
    resolve(endpoint.trim(), url.trim()).ok_or_else(|| UNUSABLE.into())
}

/// An http or https URL in pieces.
struct Parts<'a> {
    scheme: &'static str,
    /// Host and port, without a login.
    authority: &'a str,
    /// Path, query and fragment; may be empty.
    rest: &'a str,
}

impl<'a> Parts<'a> {
    fn of(url: &'a str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let scheme = ["http", "https"]
            .into_iter()
            .find(|s| s.eq_ignore_ascii_case(scheme))?;
        let (authority, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let authority = authority.rsplit('@').next()?;
        (!authority.is_empty()).then_some(Parts {
            scheme,
            authority,
            rest,
        })
    }

    fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.authority)
    }
}

/// `link` as an absolute http(s) URL. This goes into a conversation, so a login in
/// `base` is left out and nothing that could break a line gets through.
fn resolve(base: &str, link: &str) -> Option<String> {
    if link.contains(|c: char| c.is_control() || c == '\\') {
        return None;
    }
    if Parts::of(link).is_some() {
        return Some(link.replace(' ', "%20"));
    }
    let end = link.find(['/', '?', '#']).unwrap_or(link.len());
    if link[..end].contains(':') {
        return None;
    }
    let base = Parts::of(base)?;
    if link.starts_with("//") {
        let url = format!("{}:{link}", base.scheme);
        return Parts::of(&url).map(|_| escape(&url));
    }
    let base_rest = base.rest.split('#').next().unwrap_or("");
    let base_path = base_rest.split('?').next().unwrap_or("");
    let (path, tail) = link.split_at(link.find(['?', '#']).unwrap_or(link.len()));
    let (path, tail) = if path.is_empty() {
        let keep = if tail.starts_with('?') {
            base_path
        } else {
            base_rest
        };
        let (p, query) = keep.split_at(base_path.len());
        (p.to_string(), format!("{query}{tail}"))
    } else if path.starts_with('/') {
        (path.to_string(), tail.to_string())
    } else {
        let dir = &base_path[..base_path.rfind('/').map_or(0, |i| i + 1)];
        (format!("{dir}{path}"), tail.to_string())
    };
    let url = format!("{}{}{tail}", base.origin(), without_dots(&path));
    Some(escape(&url))
}

/// The path with `.` and `..` worked out, always starting with a slash.
fn without_dots(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut segments = path.strip_prefix('/').unwrap_or(path).split('/').peekable();
    while let Some(s) = segments.next() {
        let last = segments.peek().is_none();
        match s {
            "." | ".." => {
                if s == ".." {
                    out.pop();
                }
                if last {
                    out.push("");
                }
            }
            _ => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

/// Percent-encode what may not stand in a URL.
fn escape(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for b in url.bytes() {
        if b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The string `url` at the top level of a JSON object.
fn json_url(body: &str) -> Option<String> {
    let mut rest = body.trim().strip_prefix('{')?;
    let mut url = None;
    loop {
        let (key, r) = json_string(rest.trim_start())?;
        let value = r.trim_start().strip_prefix(':')?.trim_start();
        if value.starts_with('"') {
            let (text, r) = json_string(value)?;
            if key == "url" {
                url = Some(text);
            }
            rest = r;
        } else {
            rest = skip_json(value)?;
        }
        rest = rest.trim_start();
        match rest.strip_prefix(',') {
            Some(r) => rest = r,
            None => return url.filter(|_| rest == "}"),
        }
    }
}

/// What follows a JSON value that is not a string.
fn skip_json(s: &str) -> Option<&str> {
    let mut depth = 0u32;
    let mut rest = s;
    loop {
        let c = rest.chars().next()?;
        match c {
            '"' => {
                rest = json_string(rest)?.1;
                continue;
            }
            ',' | '}' if depth == 0 => return Some(rest),
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
}

/// The JSON string at the start of `s`, and what follows it.
fn json_string(s: &str) -> Option<(String, &str)> {
    let mut chars = s.strip_prefix('"')?.chars();
    let mut out: Vec<u16> = Vec::new();
    loop {
        let c = match chars.next()? {
            '"' => return Some((String::from_utf16(&out).ok()?, chars.as_str())),
            '\\' => match chars.next()? {
                'u' => {
                    let hex = chars.as_str().get(..4)?;
                    out.push(u16::from_str_radix(hex, 16).ok()?);
                    chars = chars.as_str()[4..].chars();
                    continue;
                }
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                c @ ('"' | '\\' | '/') => c,
                _ => return None,
            },
            c => c,
        };
        out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let at = |i: usize| c.get(i).copied().unwrap_or(0) as u32;
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            if i <= c.len() {
                out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "https://files.example/api/upload?x=1";

    fn header<'a>(r: &'a Request, name: &str) -> Option<&'a str> {
        let mut h = r.headers.iter().filter(|(k, _)| k == name);
        let found = h.next().map(|(_, v)| v.as_str());
        assert!(h.next().is_none());
        found
    }

    #[test]
    fn base64_vectors() {
        // RFC 4648, section 10, and the two characters that differ between alphabets.
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
    }

    #[test]
    fn mime_guesses() {
        assert_eq!(mime_for("a/B.JPG"), "image/jpeg");
        assert_eq!(mime_for("noext"), "application/octet-stream");
        assert_eq!(mime_for(".png"), "application/octet-stream");
    }

    #[test]
    fn the_request_names_the_file_and_logs_in() {
        let auth = Auth::Basic {
            user: "Aladdin".into(),
            pass: "open sesame".into(),
        };
        let r = prepare(
            HOST,
            &auth,
            "a \"b\"\\\r\n\u{e9}.png",
            "image/png",
            5,
            MAX_BYTES,
        )
        .unwrap();
        assert_eq!((r.method, r.url.as_str()), ("POST", HOST));
        assert_eq!(header(&r, "Content-Type"), Some("image/png"));
        assert_eq!(header(&r, "Content-Length"), Some("5"));
        assert_eq!(
            header(&r, "Content-Disposition"),
            Some("attachment; filename=\"a _b____\u{e9}.png\"")
        );
        assert_eq!(
            header(&r, "Authorization"),
            Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
        );
        let r = prepare(HOST, &Auth::None, "a", "x/y", 5, 5).unwrap();
        assert_eq!(header(&r, "Authorization"), None);
        assert!(prepare(HOST, &Auth::Bearer("t\r\nX: y".into()), "a", "x/y", 5, 5).is_err());
    }

    #[test]
    fn debug_output_has_no_secrets() {
        let basic = Auth::Basic {
            user: "me".into(),
            pass: "hunter2".into(),
        };
        let bearer = Auth::Bearer("hunter2".into());
        let r = prepare("https://me:hunter2@h/up", &bearer, "a", "x/y", 1, 1).unwrap();
        assert_eq!(header(&r, "Authorization"), Some("Bearer hunter2"));
        let shown = format!("{basic:?} {bearer:?} {r:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("https://h/up"), "{shown}");
    }

    #[test]
    fn sizes_and_addresses_that_are_refused() {
        let go = |endpoint: &str, len, max| {
            prepare(endpoint, &Auth::None, "a", "x/y", len, max).map(|r| r.url)
        };
        assert_eq!(go(HOST, 0, 10).unwrap_err(), "the file is empty");
        assert_eq!(
            go(HOST, 3_000_000, 2_000_000).unwrap_err(),
            "the file is 3 MB; the limit is 2 MB"
        );
        assert!(go(HOST, 10, 10).is_ok());
        assert!(go("http://192.168.1.5:8080/up", 1, 1).is_ok());
        for bad in ["", "files.example/up", "ftp://h/up", "https:///up"] {
            assert!(go(bad, 1, 1).is_err(), "{bad}");
        }
    }

    #[test]
    fn where_the_file_went() {
        let at = |l: &str| finish(HOST, 201, Some(l), "");
        for (location, url) in [
            ("https://cdn.example/f/1.png", "https://cdn.example/f/1.png"),
            ("http://cdn.example", "http://cdn.example"),
            ("/f/1.png", "https://files.example/f/1.png"),
            ("f/1.png?a#b", "https://files.example/api/f/1.png?a#b"),
            ("../f/./1.png", "https://files.example/f/1.png"),
            ("../../../f/..", "https://files.example/"),
            ("?id=1", "https://files.example/api/upload?id=1"),
            ("#1", "https://files.example/api/upload?x=1#1"),
            ("//cdn.example/1", "https://cdn.example/1"),
            (
                "/f/my \u{e9}.png",
                "https://files.example/f/my%20%C3%A9.png",
            ),
            ("/f/a:b", "https://files.example/f/a:b"),
        ] {
            assert_eq!(at(location).as_deref(), Ok(url), "{location}");
        }
        for bad in [
            "ftp://h/1",
            "javascript:alert(1)",
            "https:///1",
            "/a\r\nQUIT",
            "/\\h/1",
        ] {
            assert_eq!(at(bad).unwrap_err(), UNUSABLE, "{bad:?}");
        }
        assert_eq!(
            finish("https://me:pw@h:8443", 200, Some("1.png"), "").as_deref(),
            Ok("https://h:8443/1.png")
        );
    }

    #[test]
    fn the_url_can_be_in_the_body() {
        let from = |body: &str| finish(HOST, 200, None, body);
        for body in [
            r#"{"url":"https://h/1"}"#,
            r#" { "a" : {"url":"no","b":["}",1]}, "n":null, "url" : "https:\/\/h\/\u0031" , "z":-1.5 } "#,
        ] {
            assert_eq!(from(body).as_deref(), Ok("https://h/1"), "{body}");
        }
        assert_eq!(
            from(r#"{"url":"/f/1"}"#).as_deref(),
            Ok("https://files.example/f/1")
        );
        for body in [
            "",
            "ok",
            "{}",
            r#"{"url":1}"#,
            r#"{"a":{"url":"/1"}}"#,
            r#"{"url":"/1""#,
        ] {
            assert_eq!(
                from(body).unwrap_err(),
                "the host did not say where the file went",
                "{body}"
            );
        }
        assert_eq!(
            finish(HOST, 201, Some("/h"), r#"{"url":"/b"}"#).as_deref(),
            Ok("https://files.example/h")
        );
    }

    #[test]
    fn why_the_host_refused() {
        let why = |status, body: &str| finish(HOST, status, Some("/1"), body).unwrap_err();
        assert_eq!(why(401, "x"), "the file host refused the upload token");
        assert_eq!(why(403, ""), "the file host refused the upload token");
        assert_eq!(why(413, ""), "the file is too large for the host");
        assert_eq!(why(415, ""), "the host only takes images, video and audio");
        assert_eq!(why(507, " disk full\n"), "upload failed: disk full");
        assert_eq!(why(500, &"x".repeat(200)), "upload failed: HTTP 500");
        assert_eq!(why(302, ""), "upload failed: HTTP 302");
    }
}
