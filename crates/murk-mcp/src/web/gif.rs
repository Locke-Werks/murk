//! GIF search on GIPHY. Their rules shape this: the media address is posted
//! exactly as returned, results are kept in memory only and briefly, and the
//! posted line says "Powered by GIPHY".

use super::fetch::{self, Reader};
use super::text;
use crate::config::GifRating;
use reqwest::{StatusCode, Url};
use serde_json::Value;

const MAX_JSON: usize = 2 * 1024 * 1024;
const RESULTS: usize = 6;
pub(super) const QUERY: usize = 50;
/// Larger than this is slow for everyone in the channel.
const MAX_GIF: u64 = 5 * 1024 * 1024;
/// Smaller than this looks poor in a preview.
const MIN_SIDE: u64 = 200;
/// Animated renditions that are GIF files.
const RENDITIONS: &[&str] = &[
    "fixed_width",
    "fixed_height",
    "downsized",
    "downsized_medium",
    "downsized_large",
    "original",
];

pub(super) const API: &str = "https://api.giphy.com";

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Gif {
    pub id: String,
    pub description: String,
    /// As returned, never changed.
    pub url: String,
    pub by: Option<String>,
}

impl Gif {
    /// The line to post.
    pub fn line(&self, words: &str) -> String {
        let credit = match &self.by {
            Some(by) => format!("({by}, Powered by GIPHY)"),
            None => "(Powered by GIPHY)".into(),
        };
        let gap = if words.is_empty() { "" } else { " " };
        format!("{words}{gap}{} {credit}", self.url)
    }
}

pub(super) async fn search(
    reader: &Reader,
    api: &str,
    key: &str,
    query: &str,
    rating: GifRating,
) -> Result<Vec<Gif>, String> {
    let limit = RESULTS.to_string();
    let url = Url::parse_with_params(
        &format!("{api}/v1/gifs/search"),
        [
            ("api_key", key),
            ("q", query),
            ("limit", &limit),
            ("rating", rating.name()),
        ],
    )
    .map_err(|_| "the search could not be built")?;
    let resp = reader.get_fixed(&url).await?;
    match resp.status() {
        s if s.is_success() => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err("GIPHY does not accept the stored key".into());
        }
        StatusCode::TOO_MANY_REQUESTS => {
            return Err("the GIF searches allowed per hour are used up; try again later".into());
        }
        s => return Err(format!("GIPHY answered with an error ({})", s.as_u16())),
    }
    let body = fetch::read(resp, MAX_JSON).await?;
    let v: Value =
        serde_json::from_slice(&body.bytes).map_err(|_| "GIPHY's answer cannot be read")?;
    let list = v["data"]
        .as_array()
        .ok_or("GIPHY's answer cannot be read")?;
    Ok(list
        .iter()
        .filter_map(|g| gif(g, key, rating))
        .take(RESULTS)
        .collect())
}

fn gif(v: &Value, key: &str, rating: GifRating) -> Option<Gif> {
    let id = v["id"].as_str().filter(|i| valid_id(i))?;
    if !rating.allows(v["rating"].as_str()?) {
        return None;
    }
    let number = |v: &Value| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    };
    let url = RENDITIONS
        .iter()
        .filter_map(|r| {
            let r = &v["images"][*r];
            let url = r["url"].as_str().filter(|u| is_media(u, key))?;
            let side = number(&r["width"])?.max(number(&r["height"])?);
            let size = number(&r["size"])?;
            (side >= MIN_SIDE && size > 0 && size <= MAX_GIF).then_some((size, url))
        })
        .min()?
        .1;
    let said = |k: &str| v[k].as_str().map(|t| text::line(t, 120));
    let description = said("alt_text")
        .filter(|t| !t.is_empty())
        .or_else(|| said("title"))
        .unwrap_or_default();
    let by = v["user"]["display_name"]
        .as_str()
        .or_else(|| v["username"].as_str())
        .and_then(uploader);
    Some(Gif {
        id: id.into(),
        description,
        url: url.into(),
        by,
    })
}

pub(super) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Whether an address is a GIF on GIPHY's own media hosts and safe to post as is.
fn is_media(s: &str, key: &str) -> bool {
    let Ok(u) = Url::parse(s) else { return false };
    let host = u.host_str().unwrap_or("");
    let ours = host.strip_suffix(".giphy.com").is_some_and(|h| {
        h == "i"
            || h.strip_prefix("media")
                .is_some_and(|n| n.len() < 3 && n.bytes().all(|b| b.is_ascii_digit()))
    });
    ours && u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.path().ends_with(".gif")
        && !s.contains(key)
        // Nothing the parser had to repair, so what is posted is what was checked.
        && u.as_str() == s
}

/// The uploader's name if it is harmless in a chat line: no address, nothing a
/// bot could take for a command. A dot is enough to be left out.
fn uploader(name: &str) -> Option<String> {
    let name = text::line(name, 100);
    let plain = |c: char| c.is_alphanumeric() || " _-&'".contains(c);
    (name.chars().count() <= 30
        && name.starts_with(char::is_alphanumeric)
        && name.chars().all(plain))
    .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "abcdef0123456789";

    #[test]
    fn only_giphy_media_is_posted() {
        for good in [
            "https://media.giphy.com/media/abc/giphy.gif",
            "https://media4.giphy.com/media/v1.Y2lk/abc/200.gif?cid=1&ep=v1_gifs_search&rid=200.gif&ct=g",
            "https://i.giphy.com/abc.gif",
        ] {
            assert!(is_media(good, KEY), "{good}");
        }
        for bad in [
            "http://media.giphy.com/media/abc/giphy.gif",
            "https://media.giphy.com.evil.example/a.gif",
            "https://evil.example/media.giphy.com/a.gif",
            "https://evilgiphy.com/a.gif",
            "https://media4x.giphy.com/a.gif",
            "https://user@media.giphy.com/a.gif",
            "https://media.giphy.com:8443/a.gif",
            "https://media.giphy.com/a.mp4",
            "https://media.giphy.com/a.gif?k=abcdef0123456789",
            "https://media.giphy.com/a b.gif",
            "https://media.giphy.com/a.gif\r\nQUIT",
            "https:\\\\media.giphy.com/a.gif",
        ] {
            assert!(!is_media(bad, KEY), "{bad}");
        }
    }

    #[test]
    fn uploader_names_are_plain_or_absent() {
        assert_eq!(
            uploader("Studio  Caf\u{e9} 9").unwrap(),
            "Studio Caf\u{e9} 9"
        );
        for bad in [
            "",
            "evil.example",
            "https://evil",
            "/quit",
            "!op me",
            ".x",
            "a\u{202e}(b)",
            &"x".repeat(31),
        ] {
            assert_eq!(uploader(bad), None, "{bad}");
        }
    }

    #[test]
    fn picks_the_smallest_that_looks_good() {
        let r = |n: &str, side: u32, size: &str| {
            json!({ "url": format!("https://media.giphy.com/media/x/{n}.gif"),
                    "width": side.to_string(), "height": "100", "size": size })
        };
        let mut v = json!({
            "id": "x", "title": "a cat GIF", "rating": "g", "username": "cats",
            "images": {
                "fixed_width": r("200w", 200, "300000"),
                "fixed_height": r("200", 180, "1000"),
                "original": r("giphy", 480, "9000000")
            }
        });
        let g = gif(&v, KEY, GifRating::G).unwrap();
        assert_eq!(g.url, "https://media.giphy.com/media/x/200w.gif");
        assert_eq!(
            g.line("ha"),
            "ha https://media.giphy.com/media/x/200w.gif (cats, Powered by GIPHY)"
        );
        v["rating"] = json!("pg");
        assert!(gif(&v, KEY, GifRating::G).is_none());
        assert!(gif(&v, KEY, GifRating::Pg).is_some());
        v["rating"] = json!("r");
        assert!(gif(&v, KEY, GifRating::Pg).is_none());
        v["id"] = json!("../x");
        assert!(gif(&v, KEY, GifRating::Pg).is_none());
    }
}
