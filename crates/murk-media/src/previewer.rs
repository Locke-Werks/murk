//! Fetching previews with reqwest. What is shown, and what may be fetched, is decided
//! by the parts of the crate that do no networking.

use crate::cache::{self, Cache};
use crate::net::{Allowed, Resolver, install_crypto, is_public, may_fetch};
use crate::page::{self, Card, Content};
use crate::{AGENT, Limits, Preview};
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use reqwest::redirect::Policy;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
#[path = "previewer_address_tests.rs"]
mod address_tests;
#[cfg(test)]
#[path = "previewer_cache_tests.rs"]
mod cache_tests;
#[cfg(test)]
#[path = "previewer_picture_tests.rs"]
mod picture_tests;

/// With a limit, the cache is cut down again after this many bytes of new pictures.
const TRIM_EVERY: u64 = 50 * 1024 * 1024;

/// How much is deleted at a time.
const TRIM_STEP: u64 = 32 * 1024 * 1024;

struct Upkeep {
    max_bytes: u64,
    every: u64,
    /// Bytes stored since the last time.
    fresh: AtomicU64,
}

#[derive(Clone)]
pub struct Previewer {
    upkeep: Option<Arc<Upkeep>>,
    client: reqwest::Client,
    allowed: Allowed,
    cache: Cache,
    limits: Limits,
    memo: Arc<Mutex<HashMap<String, Option<Preview>>>>,
}

impl Previewer {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Result<Self, String> {
        Self::with_limits(cache_dir, Limits::default())
    }

    pub fn with_limits(cache_dir: impl Into<PathBuf>, limits: Limits) -> Result<Self, String> {
        Self::build(cache_dir, is_public, limits)
    }

    #[cfg(test)]
    fn with_filter(cache_dir: impl Into<PathBuf>, allowed: Allowed) -> Result<Self, String> {
        Self::build(cache_dir, allowed, Limits::default())
    }

    fn build(
        cache_dir: impl Into<PathBuf>,
        allowed: Allowed,
        limits: Limits,
    ) -> Result<Self, String> {
        install_crypto();
        let limit = Policy::limited(page::REDIRECTS);
        let redirects = Policy::custom(move |next| {
            if !may_fetch(next.url().as_str(), allowed) {
                return next.error("redirect to an address that is not public");
            }
            limit.redirect(next)
        });
        let client = reqwest::Client::builder()
            .timeout(limits.timeout)
            .redirect(redirects)
            .dns_resolver(Arc::new(Resolver(allowed)))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Previewer {
            upkeep: None,
            client,
            allowed,
            cache: Cache::new(cache_dir),
            limits,
            memo: Arc::default(),
        })
    }

    /// Keep the cache at about `max_bytes`: it is trimmed now, and again whenever some
    /// more pictures have come in, on a thread of its own. Without this the cache only
    /// shrinks when `trim_cache` or `clear_cache` is called.
    pub fn with_cache_limit(self, max_bytes: u64) -> Self {
        self.with_upkeep(max_bytes, TRIM_EVERY)
    }

    fn with_upkeep(mut self, max_bytes: u64, every: u64) -> Self {
        self.upkeep = Some(Arc::new(Upkeep {
            max_bytes,
            every,
            fresh: AtomicU64::new(0),
        }));
        self.trim_aside(max_bytes);
        self
    }

    /// Count a new picture, and trim when there were enough of them.
    fn stored(&self, bytes: u64) {
        if let Some(u) = &self.upkeep
            && u.fresh.fetch_add(bytes, Ordering::Relaxed) + bytes >= u.every
        {
            u.fresh.store(0, Ordering::Relaxed);
            self.trim_aside(u.max_bytes);
        }
    }

    fn trim_aside(&self, max_bytes: u64) {
        let p = self.clone();
        // Without a thread the cache stays as it is until the next time.
        let _ = std::thread::Builder::new()
            .name("murk-media-trim".into())
            .spawn(move || {
                // In steps, as previews wait while one is made, and the first time
                // years of pictures may have to go.
                loop {
                    let size = p.cache_size();
                    let step = max_bytes.max(size.saturating_sub(TRIM_STEP));
                    if size <= max_bytes || p.trim_cache(step).is_err() {
                        break;
                    }
                }
            });
    }

    /// Preview for `url`, or `None` when there is nothing worth showing. Results,
    /// failures included, are remembered for the life of the process, unless
    /// `trim_cache` or `clear_cache` takes the image away.
    pub async fn preview(&self, url: &str) -> Option<Preview> {
        let known = self.memo.lock().unwrap().get(url).cloned();
        if let Some(p) = known {
            let image = p.as_ref().and_then(|p| p.image.as_ref());
            if let Some(image) = image {
                cache::touch(image);
            }
            // Another Murk with the same cache may have deleted it.
            if image.is_none_or(|i| i.exists()) {
                return p;
            }
        }
        let p = self.fetch(url).await.ok().flatten();
        let mut memo = self.memo.lock().unwrap();
        // The cache may have been trimmed since the image was written.
        let image = p.as_ref().and_then(|p| p.image.as_ref());
        if image.is_none_or(|i| i.exists()) {
            memo.insert(url.to_string(), p.clone());
        }
        p
    }

    async fn fetch(&self, url: &str) -> Result<Option<Preview>, String> {
        if !page::is_web(url) {
            return Ok(None);
        }
        if let Some(thumb) = page::youtube_picture(url) {
            return Ok(Some(self.video(url, &thumb).await));
        }
        let resp = self.get(url).await?;
        // `get` parsed the same text.
        let address = reqwest::Url::parse(url).map_err(|e| e.to_string())?;
        match page::content(url, address.as_str(), &content_type(&resp)) {
            Some(Content::Image(mut p)) => {
                p.image = Some(self.store(url, resp).await?);
                Ok(Some(p))
            }
            Some(Content::Media(p)) => Ok(Some(p)),
            Some(Content::Page) => self.page(url, resp).await,
            None => Ok(None),
        }
    }

    async fn video(&self, url: &str, thumb: &str) -> Preview {
        let mut image = self.image(thumb).await.ok();
        let card = match self.get(url).await {
            Ok(resp) => self.card(url, resp).await.ok().flatten(),
            Err(_) => None,
        };
        // The picture of the page only stands in for the video's own.
        if let (None, Some(picture)) = (&image, card.as_ref().and_then(|c| c.picture.as_ref())) {
            image = self.image(picture).await.ok();
        }
        let mut p = page::youtube_preview(url, card.map(|c| c.preview));
        p.image = image;
        p
    }

    async fn card(&self, url: &str, resp: reqwest::Response) -> Result<Option<Card>, String> {
        let address = resp.url().to_string();
        let html = read_capped(resp, self.limits.html, true).await?;
        Ok(page::card_at(url, &address, &html))
    }

    async fn page(&self, url: &str, resp: reqwest::Response) -> Result<Option<Preview>, String> {
        let Some(Card {
            mut preview,
            picture,
        }) = self.card(url, resp).await?
        else {
            return Ok(None);
        };
        if let Some(picture) = picture {
            preview.image = self.image(&picture).await.ok();
        }
        Ok(Some(preview))
    }

    async fn image(&self, url: &str) -> Result<PathBuf, String> {
        if let Some(path) = self.cache.find(url) {
            return Ok(path);
        }
        let resp = self.get(url).await?;
        if !page::is_image(&content_type(&resp)) {
            return Err("not an image".into());
        }
        self.store(url, resp).await
    }

    async fn get(&self, url: &str) -> Result<reqwest::Response, String> {
        // Checked as the parser writes it, which is what gets contacted.
        let url = reqwest::Url::parse(url).map_err(|e| e.to_string())?;
        if !may_fetch(url.as_str(), self.allowed) {
            return Err("not a public address".into());
        }
        let resp = self
            .client
            .get(url)
            .header(USER_AGENT, AGENT)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        Ok(resp)
    }

    async fn store(&self, url: &str, resp: reqwest::Response) -> Result<PathBuf, String> {
        let bytes = read_capped(resp, self.limits.image, false).await?;
        let (path, tmp) = (self.cache.path(url), self.cache.partial(url));
        tokio::fs::write(&tmp, &bytes)
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::rename(&tmp, &path)
            .await
            .map_err(|e| e.to_string())?;
        self.stored(bytes.len() as u64);
        Ok(path)
    }

    pub fn cache_dir(&self) -> &Path {
        self.cache.dir()
    }

    /// How many bytes the cached images take. Reads the folder, so not for every frame.
    pub fn cache_size(&self) -> u64 {
        self.cache.size()
    }

    /// Delete the images that were not used for longest until the cache takes
    /// `max_bytes` or less, and return how many bytes that freed. Downloads under way
    /// are left alone. A file that cannot be deleted is passed over, and is an error
    /// only when the cache stays too large for it.
    pub fn trim_cache(&self, max_bytes: u64) -> io::Result<u64> {
        // Held throughout, so that no preview is remembered with an image that goes.
        let mut memo = self.memo.lock().unwrap();
        let trimmed = self.cache.trim(max_bytes);
        memo.retain(|_, p| {
            let image = p.as_ref().and_then(|p| p.image.as_ref());
            image.is_none_or(|i| !trimmed.gone.contains(i))
        });
        trimmed.result()
    }

    /// Delete every cached image and forget every preview, so that all are fetched
    /// again when asked for. Returns how many bytes that freed.
    pub fn clear_cache(&self) -> io::Result<u64> {
        let mut memo = self.memo.lock().unwrap();
        memo.clear();
        self.cache.clear().result()
    }
}

fn content_type(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// `head` is for HTML, which only needs its start; images over the cap are refused.
async fn read_capped(
    mut resp: reqwest::Response,
    cap: usize,
    head: bool,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err("too large".into());
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&chunk);
        if out.len() > cap {
            if head {
                break;
            }
            return Err("too large".into());
        }
    }
    Ok(out)
}
