//! Link previews. Every fetch is bounded in size and time, images are cached on
//! disk by URL hash, and HTML pages are reduced to their OpenGraph card.
//!
//! Fetching a link tells its host your address, so frontends make this opt-in
//! (on by default, with a setting to turn it off).
//!
//! `Previewer` does all of it, with the feature `fetch`, which is on by default.
//! Without that feature the crate has no networking and no TLS, only the rules, for a
//! front end with an HTTP client of its own: `net::may_fetch` for every address that
//! is requested or redirected to, `net::is_public` for what a name resolves to, `page`
//! for what is shown, `cache` for the pictures, `Limits`, and `AGENT`. The rules for
//! uploads are in `murk_proto::filehost`.

use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

pub mod cache;
pub mod net;
pub mod page;
#[cfg(feature = "fetch")]
mod previewer;
#[cfg(feature = "fetch")]
mod resolve;
#[cfg(feature = "fetch")]
pub mod upload;

pub use page::youtube_id;
#[cfg(feature = "fetch")]
pub use previewer::Previewer;

/// The `User-Agent` of every preview request.
pub const AGENT: &str = concat!(
    "Murk/",
    env!("CARGO_PKG_VERSION"),
    " (IRC client link preview)"
);

/// How much one link may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Larger images are refused, in bytes.
    pub image: usize,
    /// How much of a page is read to find its card, in bytes. A page that says it is
    /// larger gets none.
    pub html: usize,
    /// For each request, from connecting to the last byte.
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            image: 12 * 1024 * 1024,
            html: 512 * 1024,
            timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Preview {
    pub url: String,
    /// "image" for a direct image, "card" for a page with OpenGraph data, "video" for
    /// YouTube, "movie" and "audio" for media files.
    pub kind: String,
    pub title: String,
    pub description: String,
    pub site: String,
    /// Local file holding the image or the card's thumbnail, if any.
    pub image: Option<PathBuf>,
}
