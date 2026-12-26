//! murk-push: turns the web push of an IRC server into Apple's push.
//!
//! An iPhone app cannot stay connected while it is closed, and Apple takes a push only
//! from the app's developer. So the app registers its device token here and gets an
//! address nobody can guess. It gives that address to its IRC server (`WEBPUSH
//! REGISTER`), and what the server posts to it goes on to Apple.
//!
//! The message arrives encrypted for the app (RFC 8291) and leaves the same way. The
//! relay has no key for it, and it knows no account, no network and no password.
//!
//! Nothing is ever sent anywhere but to Apple: no request names an address to call.
//! `docs/PUSH.md` describes the interface.

pub mod apns;
pub mod config;
mod limits;
pub mod store;
pub mod vapid;

use apns::{Apns, Environment, Notice, Outcome};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use limits::{Flows, Pass, Sources};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use store::{Registration, Registrations, Store, digest};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The largest push that still fits into the 4096 bytes Apple takes, as base64 and
/// with the rest of the payload. Ergo and soju always send 2048.
pub const MAX_PUSH: usize = 2900;
/// Salt, record size, key and the smallest record: nothing shorter is a web push.
const MIN_PUSH: usize = 86 + 17;

pub struct Settings {
    /// What clients and servers call us, `https://host`.
    pub public_url: String,
    /// The VAPID keys of the servers that may push, or `None` for all of them.
    pub senders: Option<Vec<String>>,
    pub max_registrations: usize,
    /// Addresses one device may have. One more drops its oldest.
    pub per_device: usize,
    /// Registration requests from one source in an hour.
    pub per_source: u32,
    pub burst: u32,
    pub per_minute: u32,
    /// How long an address lives without the app renewing it.
    pub lifetime: Duration,
    /// Pushes waiting for Apple at once.
    pub waiting: usize,
    /// The first pause before trying Apple again. It doubles each time.
    pub retry: Duration,
    /// How long to go on trying.
    pub patience: Duration,
}

impl Settings {
    pub fn new(public_url: String, senders: Option<Vec<String>>) -> Self {
        Self {
            public_url,
            senders,
            max_registrations: 2000,
            per_device: 16,
            per_source: 60,
            burst: 30,
            per_minute: 30,
            lifetime: Duration::from_secs(30 * 24 * 3600),
            waiting: 1000,
            retry: Duration::from_secs(2),
            patience: Duration::from_secs(3600),
        }
    }
}

pub struct Relay {
    settings: Settings,
    store: Arc<Store>,
    apns: Apns,
    sources: Sources,
    flows: Flows,
    waiting: Arc<Semaphore>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 24 random bytes: as unguessable as a key, and short enough for an IRC line.
fn secret() -> String {
    let mut raw = [0u8; 24];
    getrandom::fill(&mut raw).expect("system randomness");
    B64.encode(raw)
}

fn refuse(status: StatusCode, why: &str) -> Response {
    (status, Json(serde_json::json!({ "error": why }))).into_response()
}

fn text(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

/// The proxy adds the address it was called from at the end; what stands before it
/// came from the caller.
fn source(headers: &HeaderMap) -> &str {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok()?.rsplit(',').next())
        .map_or("", str::trim)
}

/// A device token in the form it is kept: hex, of a length Apple does not promise.
fn device_token(given: &str) -> Option<String> {
    let fits = (64..=200).contains(&given.len())
        && given.len().is_multiple_of(2)
        && given.bytes().all(|b| b.is_ascii_hexdigit());
    fits.then(|| given.to_ascii_lowercase())
}

#[derive(Deserialize)]
struct Device {
    token: String,
    environment: Environment,
}

#[derive(Deserialize)]
struct NewRegistration {
    #[serde(flatten)]
    device: Device,
    sender: String,
}

/// What Apple gets. The words are for the case that the app's extension cannot open
/// the message; `m` is the message as it came, `e` says which address it came to.
fn payload(body: &[u8], address: &str, alert: bool) -> String {
    let aps = if alert {
        serde_json::json!({
            "alert": { "title": "Murk", "body": "New message" },
            "sound": "default",
            "mutable-content": 1,
        })
    } else {
        serde_json::json!({ "content-available": 1 })
    };
    serde_json::json!({ "aps": aps, "e": &address[..16], "m": B64.encode(body) }).to_string()
}

impl Relay {
    pub fn new(settings: Settings, store: Arc<Store>, apns: Apns) -> Arc<Self> {
        Arc::new(Self {
            sources: Sources::new(settings.per_source),
            flows: Flows::new(settings.burst, settings.per_minute),
            waiting: Arc::new(Semaphore::new(settings.waiting)),
            settings,
            store,
            apns,
        })
    }

    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/health", get(|| async { "ok" }))
            .route(
                "/v1/registrations",
                post(register).put(renew).delete(unregister),
            )
            .route("/p/{address}", post(push))
            .layer(DefaultBodyLimit::max(MAX_PUSH))
            .with_state(self.clone())
    }

    fn alive(&self, r: &Registration) -> bool {
        now() < r.renewed + self.settings.lifetime.as_secs()
    }

    /// Forget addresses the app has stopped renewing.
    pub async fn sweep(&self) {
        let lifetime = self.settings.lifetime.as_secs();
        if self.store.read(|all| all.values().any(|r| !self.alive(r))) {
            let swept = self.store.change(move |all| {
                all.retain(|_, r| now() < r.renewed + lifetime);
            });
            if swept.await.is_err() {
                eprintln!("murk-push: cannot write the registrations");
            }
        }
        let known: std::collections::HashSet<String> =
            self.store.read(|all| all.keys().cloned().collect());
        self.flows.keep(|address| known.contains(address));
    }

    /// Give pushes that are on their way a moment before the program ends.
    pub async fn settle(&self, most: Duration) {
        let all = self.settings.waiting as u32;
        let _ = tokio::time::timeout(most, self.waiting.acquire_many(all)).await;
    }

    fn checked(&self, device: &Device) -> Result<String, Box<Response>> {
        let token = device_token(&device.token).ok_or_else(|| {
            Box::new(refuse(
                StatusCode::BAD_REQUEST,
                "that is not a device token",
            ))
        })?;
        if !self.apns.serves(device.environment) {
            return Err(refuse(
                StatusCode::BAD_REQUEST,
                "this relay has no key for that environment",
            )
            .into());
        }
        Ok(token)
    }

    async fn drop_address(&self, address: &str) {
        let address = address.to_string();
        let dropped = self.store.change(move |all| all.remove(&address));
        if dropped.await.is_err() {
            eprintln!("murk-push: cannot write the registrations");
        }
    }

    /// Apple says a token is gone. Addresses the app renewed after that stay.
    async fn drop_token(&self, token: String, since: Option<u64>) {
        let dropped = self.store.change(move |all| {
            all.retain(|_, r| r.token != token || since.is_some_and(|ms| r.renewed * 1000 > ms));
        });
        if dropped.await.is_err() {
            eprintln!("murk-push: cannot write the registrations");
        }
    }

    async fn attempt(
        &self,
        address: &str,
        r: &Registration,
        body: &[u8],
        alert: bool,
        expires: u64,
    ) -> Outcome {
        let notice = Notice {
            token: &r.token,
            payload: payload(body, address, alert),
            alert,
            expires,
        };
        self.apns.send(r.environment, notice, now()).await
    }

    /// The first push to an address is the server's own test of it. Nobody has to see
    /// it, and the server waits for the answer, so a token that does not work shows
    /// at once, while the app is still open.
    async fn first(&self, address: &str, r: Registration, body: &[u8], expires: u64) -> Response {
        // Ergo gives up after ten seconds.
        let sent = self.attempt(address, &r, body, false, expires);
        let outcome = tokio::time::timeout(Duration::from_secs(7), sent)
            .await
            .unwrap_or(Outcome::Later(None));
        if outcome != Outcome::Delivered {
            self.flows.forget(address, body);
        }
        match outcome {
            Outcome::Delivered => {
                let known = address.to_string();
                let marked = self.store.change(move |all| {
                    if let Some(r) = all.get_mut(&known) {
                        r.fresh = false;
                    }
                });
                if marked.await.is_err() {
                    eprintln!("murk-push: cannot write the registrations");
                }
                StatusCode::CREATED.into_response()
            }
            Outcome::Gone(_) | Outcome::BadToken => {
                self.drop_address(address).await;
                refuse(StatusCode::NOT_FOUND, "the device is gone")
            }
            Outcome::Later(_) => busy("Apple cannot be reached"),
            Outcome::Refused(why) => {
                eprintln!("murk-push: Apple refused a push: {why}");
                refuse(StatusCode::BAD_GATEWAY, "Apple refused the push")
            }
        }
    }

    /// Servers do not try again, so this does, for as long as the push is wanted.
    async fn deliver(
        self: Arc<Self>,
        address: String,
        body: Bytes,
        alert: bool,
        ttl: u64,
        _place: OwnedSemaphorePermit,
    ) {
        let expires = if ttl == 0 { 0 } else { now() + ttl };
        let until =
            tokio::time::Instant::now() + self.settings.patience.min(Duration::from_secs(ttl));
        let mut pause = self.settings.retry;
        loop {
            // Looked up again each time: the app may have a new token by now.
            let Some(r) = self.store.read(|all| all.get(&address).cloned()) else {
                return;
            };
            match self.attempt(&address, &r, &body, alert, expires).await {
                Outcome::Delivered => return,
                Outcome::Gone(since) => return self.drop_token(r.token, since).await,
                // It has worked before, so the fault may be ours. Keep the address.
                Outcome::BadToken => {
                    return eprintln!("murk-push: Apple refused a token that worked before");
                }
                Outcome::Refused(why) => {
                    return eprintln!("murk-push: Apple refused a push: {why}");
                }
                Outcome::Later(wait) => {
                    let next = tokio::time::Instant::now() + pause.max(wait.unwrap_or_default());
                    if next > until {
                        return eprintln!("murk-push: gave a push up, Apple cannot be reached");
                    }
                    tokio::time::sleep_until(next).await;
                    pause = (pause * 2).min(Duration::from_secs(300));
                }
            }
        }
    }
}

fn busy(why: &str) -> Response {
    let mut response = refuse(StatusCode::SERVICE_UNAVAILABLE, why);
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
    response
}

fn too_many() -> Response {
    let mut response = refuse(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
    response
}

fn unsaved() -> Response {
    eprintln!("murk-push: cannot write the registrations");
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "cannot save that")
}

async fn register(State(relay): State<Arc<Relay>>, headers: HeaderMap, body: Bytes) -> Response {
    if !relay.sources.allow(source(&headers)) {
        return too_many();
    }
    let Ok(new) = serde_json::from_slice::<NewRegistration>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "that is not a registration");
    };
    let token = match relay.checked(&new.device) {
        Ok(token) => token,
        Err(refused) => return *refused,
    };
    let Some(sender) = vapid::sender_key(&new.sender) else {
        return refuse(StatusCode::BAD_REQUEST, "that is not a VAPID public key");
    };
    if let Some(known) = &relay.settings.senders
        && !known.contains(&sender)
    {
        return refuse(
            StatusCode::FORBIDDEN,
            "this relay does not serve that IRC server",
        );
    }
    let (address, manage) = (secret(), secret());
    let (key, renewed) = (digest(&address), now());
    let registration = Registration {
        secret: digest(&manage),
        token,
        environment: new.device.environment,
        sender,
        renewed,
        fresh: true,
    };
    let (most, per_device) = (
        relay.settings.max_registrations,
        relay.settings.per_device.max(1),
    );
    let saved = relay
        .store
        .change(move |all| {
            make_room(all, &registration.token, per_device);
            let fits = all.len() < most;
            if fits {
                all.insert(key, registration);
            }
            fits
        })
        .await;
    match saved {
        Ok(true) => (
            StatusCode::CREATED,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "endpoint": format!("{}/p/{address}", relay.settings.public_url),
                "secret": manage,
                "expires": renewed + relay.settings.lifetime.as_secs(),
            })),
        )
            .into_response(),
        Ok(false) => busy("this relay is full"),
        Err(_) => unsaved(),
    }
}

/// An app that lost its secrets registers again, so the oldest address goes first.
fn make_room(all: &mut Registrations, token: &str, most: usize) {
    let mut own: Vec<(u64, String)> = all
        .iter()
        .filter(|(_, r)| r.token == token)
        .map(|(address, r)| (r.renewed, address.clone()))
        .collect();
    own.sort();
    let excess = (own.len() + 1).saturating_sub(most);
    for (_, address) in own.drain(..excess) {
        all.remove(&address);
    }
}

/// The address whose secret the request carries.
fn managed(relay: &Relay, headers: &HeaderMap) -> Result<String, Box<Response>> {
    if !relay.sources.allow(source(headers)) {
        return Err(too_many().into());
    }
    let given = text(headers, header::AUTHORIZATION)
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|v| digest(v.trim()))
        .ok_or_else(|| {
            Box::new(refuse(
                StatusCode::UNAUTHORIZED,
                "send the registration's secret",
            ))
        })?;
    relay
        .store
        .read(|all| {
            all.iter()
                .find(|(_, r)| r.secret == given && relay.alive(r))
                .map(|(address, _)| address.clone())
        })
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no such registration").into())
}

async fn renew(State(relay): State<Arc<Relay>>, headers: HeaderMap, body: Bytes) -> Response {
    let address = match managed(&relay, &headers) {
        Ok(address) => address,
        Err(refused) => return *refused,
    };
    let Ok(device) = serde_json::from_slice::<Device>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "that is not a device");
    };
    let token = match relay.checked(&device) {
        Ok(token) => token,
        Err(refused) => return *refused,
    };
    let renewed = now();
    let saved = relay
        .store
        .change(move |all| {
            all.get_mut(&address)
                .map(|r| {
                    r.token = token;
                    r.environment = device.environment;
                    r.renewed = renewed;
                })
                .is_some()
        })
        .await;
    match saved {
        Ok(true) => Json(serde_json::json!({
            "expires": renewed + relay.settings.lifetime.as_secs(),
        }))
        .into_response(),
        Ok(false) => refuse(StatusCode::NOT_FOUND, "no such registration"),
        Err(_) => unsaved(),
    }
}

async fn unregister(State(relay): State<Arc<Relay>>, headers: HeaderMap) -> Response {
    let address = match managed(&relay, &headers) {
        Ok(address) => address,
        Err(refused) => return *refused,
    };
    match relay.store.change(move |all| all.remove(&address)).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => unsaved(),
    }
}

/// A push from an IRC server. Only 404 makes Ergo and soju drop a subscription, so it
/// is said for addresses that are gone and never for a fault of ours or of Apple's.
async fn push(
    State(relay): State<Arc<Relay>>,
    Path(address): Path<String>,
    request: Request,
) -> Response {
    let address = digest(&address);
    let registration = relay
        .store
        .read(|all| all.get(&address).filter(|r| relay.alive(r)).cloned());
    let Some(registration) = registration else {
        return refuse(StatusCode::NOT_FOUND, "no such address");
    };
    let (head, body) = request.into_parts();
    let headers = &head.headers;
    let signature = text(headers, header::AUTHORIZATION).unwrap_or_default();
    match vapid::verify(
        signature,
        &registration.sender,
        &relay.settings.public_url,
        now(),
    ) {
        Ok(()) => {}
        Err(vapid::Refusal::Missing) => {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "vapid")],
            )
                .into_response();
        }
        Err(vapid::Refusal::Invalid) => {
            return refuse(StatusCode::FORBIDDEN, "the signature does not hold");
        }
    }
    let Some(ttl) = text(headers, "ttl").and_then(|v| v.trim().parse::<u32>().ok()) else {
        return refuse(StatusCode::BAD_REQUEST, "a push needs a TTL");
    };
    if text(headers, header::CONTENT_ENCODING) != Some("aes128gcm") {
        return refuse(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "only aes128gcm is understood",
        );
    }
    // soju marks what nobody has to see, such as a read marker. Ergo calls everything
    // high.
    let alert = !matches!(
        text(headers, "urgency"),
        Some("very-low" | "low" | "normal")
    );
    let read = axum::body::to_bytes(body, MAX_PUSH);
    let body = match tokio::time::timeout(Duration::from_secs(10), read).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "the push is too large"),
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT, "the push did not arrive"),
    };
    if body.len() < MIN_PUSH {
        return refuse(StatusCode::BAD_REQUEST, "that is not an encrypted push");
    }

    match relay.flows.pass(&address, &body) {
        Pass::Yes => {}
        Pass::Repeated => return StatusCode::CREATED.into_response(),
        Pass::TooMany => return too_many(),
    }
    let ttl = u64::from(ttl);
    if registration.fresh {
        return relay
            .first(&address, registration, &body, now() + ttl)
            .await;
    }
    let Ok(place) = relay.waiting.clone().try_acquire_owned() else {
        relay.flows.forget(&address, &body);
        return busy("too many pushes are waiting");
    };
    tokio::spawn(relay.clone().deliver(address, body, alert, ttl, place));
    StatusCode::CREATED.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_push_fits_what_apple_takes() {
        let body = vec![0xff; MAX_PUSH];
        assert!(payload(&body, &digest("x"), true).len() <= 4096);
        assert!(payload(&body, &digest("x"), false).len() <= 4096);
    }

    #[test]
    fn only_hex_is_a_device_token() {
        assert_eq!(device_token(&"AB".repeat(32)), Some("ab".repeat(32)));
        assert_eq!(device_token(&"ab".repeat(31)), None);
        assert_eq!(device_token(&"ab".repeat(101)), None);
        assert_eq!(device_token(&format!("{}/../x", "ab".repeat(32))), None);
    }

    #[test]
    fn the_source_is_what_the_proxy_added() {
        let mut headers = HeaderMap::new();
        assert_eq!(source(&headers), "");
        headers.append("x-forwarded-for", "10.0.0.1, 192.0.2.7".parse().unwrap());
        assert_eq!(source(&headers), "192.0.2.7");
        headers.append("x-forwarded-for", "192.0.2.8".parse().unwrap());
        assert_eq!(source(&headers), "192.0.2.8");
    }
}
