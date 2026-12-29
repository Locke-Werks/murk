//! A Ghost Protocol relay: a browser on another machine. This is a client for four of
//! its tools: `ghost_fetch` reads one page in a session of its own; `ghost_open`,
//! `ghost_act` and `ghost_close` use a site in a session that stays. The agent's session
//! knows nothing of the relay, neither its address nor its tools nor its session ids.

mod envelope;
mod login;
mod safe;
#[cfg(test)]
pub(crate) mod tests;

pub use envelope::{Miss, Relayed, Visit};

use crate::config::Config;
use envelope::Refusal;
use murk_media::net;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use safe::{Credential, Safe};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const PROTOCOL: &str = "2025-11-25";
const CONNECT: Duration = Duration::from_secs(8);
/// Everything but the page: sign-in, tokens, the handshake.
const SHORT: Duration = Duration::from_secs(20);
/// One page. The relay gives a site 45 seconds to answer and some more to settle.
pub const PAGE: Duration = Duration::from_secs(90);
/// A few steps in an open session. Waiting is part of them.
const ACT: Duration = Duration::from_secs(150);
/// Waiting for the lock and one request.
const SETTLE: Duration = Duration::from_secs(55);
const MAX_ANSWER: usize = 4 * 1024 * 1024;
const MAX_SMALL: usize = 64 * 1024;
/// A token about to run out is not used any more.
const MARGIN: Duration = Duration::from_secs(30);

pub const SIGN_IN: &str = "murk-mcp relay-login";

/// Why there is no page.
#[derive(Debug, PartialEq)]
pub enum Trouble {
    /// Nobody is signed in, so it is as if there were no relay.
    SignedOut,
    /// Words for the agent.
    Failed(&'static str),
}

const DOWN: Trouble = Trouble::Failed("the relay does not answer properly; do not retry now");

struct Access {
    token: String,
    /// What the keyring held when this was issued.
    refresh: String,
    until: Instant,
}

pub struct Relay {
    url: Url,
    http: Client,
    safe: Safe,
    /// Appears when the relay ends the sign-in, for the launcher to read.
    marker: PathBuf,
    /// Held while the token is looked at or renewed.
    access: Arc<Mutex<Option<Access>>>,
}

fn marker(config_path: &Path) -> PathBuf {
    config_path.with_file_name("relay-signed-out")
}

/// The relay's address, as `Config::validate` accepts it.
pub fn address(s: &str) -> Result<Url, String> {
    let bad = || "web.relay must be an https address such as \"https://relay.example.net/mcp\"";
    let u = Url::parse(s).map_err(|_| bad())?;
    let plain = u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none();
    if u.scheme() != "https" || !plain || u.host_str().is_none_or(str::is_empty) {
        return Err(bad().into());
    }
    Ok(u)
}

fn client() -> Result<Client, String> {
    net::install_crypto();
    Client::builder()
        // A redirect could carry a token to another place.
        .redirect(Policy::none())
        .no_proxy()
        .referer(false)
        .connect_timeout(CONNECT)
        .timeout(SHORT)
        .build()
        .map_err(|e| e.to_string())
}

impl Relay {
    /// `None` when the config names no relay.
    pub fn new(cfg: &Config, config_path: &Path) -> Result<Option<Relay>, String> {
        let Some(url) = &cfg.web.relay else {
            return Ok(None);
        };
        let url = address(url)?;
        let safe = Safe::new(&url, config_path);
        Relay::with(url, safe, marker(config_path)).map(Some)
    }

    fn with(url: Url, safe: Safe, marker: PathBuf) -> Result<Relay, String> {
        Ok(Relay {
            url,
            http: client()?,
            safe,
            marker,
            access: Arc::default(),
        })
    }

    /// Read one page. The address must have passed every check before.
    pub async fn fetch(&self, page: &Url) -> Result<Relayed, Trouble> {
        let args = json!({ "url": page.as_str(), "screenshot": "none", "format": "html" });
        let result = self.tool("ghost_fetch", args, PAGE).await?;
        envelope::read(&result).map_err(trouble)
    }

    /// Open a site in a session that stays. The address must have passed every check.
    pub async fn open(&self, page: &Url) -> Result<Visit, Trouble> {
        let args = json!({ "url": page.as_str(), "screenshot": "viewport", "format": "html", "include_links": true });
        let result = self.tool("ghost_open", args, PAGE).await?;
        envelope::visit(&result).map_err(trouble)
    }

    /// Steps in an open session, and the page after them. `None` when the relay no
    /// longer knows the session. `list`: with a new list of controls, which ends the one
    /// before. A relay that makes no lists ignores that.
    pub async fn act(
        &self,
        session: &str,
        steps: &[Value],
        list: bool,
        picture: bool,
    ) -> Result<Option<Visit>, Trouble> {
        let args = json!({
            "session_id": session,
            "actions": steps,
            "screenshot": if picture { "viewport" } else { "none" },
            "format": "html",
            "include_links": true,
            "include_controls": list
        });
        let result = self.tool("ghost_act", args, ACT).await?;
        match envelope::visit(&result) {
            Ok(v) => Ok(Some(v)),
            Err(Refusal::Gone) => Ok(None),
            Err(e) => Err(trouble(e)),
        }
    }

    pub async fn close(&self, session: &str) -> Result<(), Trouble> {
        let args = json!({ "session_id": session });
        self.tool("ghost_close", args, SHORT).await.map(|_| ())
    }

    /// What this holds that must not be typed anywhere.
    pub async fn secrets(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(a) = self.access.lock().await.as_ref() {
            v.push(a.token.clone());
        }
        if let Ok(Some(c)) = self.safe.load().await {
            v.push(c.refresh_token);
        }
        v
    }

    /// One tool call, with a new token if the old one is turned down.
    async fn tool(&self, name: &str, args: Value, time: Duration) -> Result<Value, Trouble> {
        let token = self.token(None).await?;
        let r = match self.ask(&token, name, &args, time).await {
            Err(Asked::Unauthorized) => {
                let token = self.token(Some(token)).await?;
                match self.ask(&token, name, &args, time).await {
                    // A new token is no good either, and the next would not be.
                    Err(Asked::Unauthorized) => {
                        self.give_up(&token).await;
                        return Err(Trouble::SignedOut);
                    }
                    r => r,
                }
            }
            r => r,
        };
        r.map_err(|e| match e {
            Asked::Late => Trouble::Failed("the relay took too long"),
            Asked::Unauthorized | Asked::Broken => DOWN,
        })
    }

    /// Wait for a renewal that is under way: its result would be lost with the
    /// process, and the sign-in with it.
    pub async fn settle(&self) {
        let _ = tokio::time::timeout(SETTLE, self.access.lock()).await;
    }

    /// The relay turns down even new tokens: the account is gone, or the address is
    /// no longer its own.
    async fn give_up(&self, token: &str) {
        let mut access = self.access.lock().await;
        let Some(a) = access.take_if(|a| a.token == token) else {
            return;
        };
        let Ok(locked) = self.safe.lock().await else {
            return;
        };
        // Someone may have signed in again meanwhile.
        if let Ok(Some(c)) = self.safe.load().await
            && c.refresh_token == a.refresh
        {
            lost(&self.safe, &locked, &self.marker).await;
        }
    }

    /// An access token, other than `stale`.
    async fn token(&self, stale: Option<String>) -> Result<String, Trouble> {
        let job = Renewal {
            http: self.http.clone(),
            safe: self.safe.clone(),
            marker: self.marker.clone(),
            access: self.access.clone(),
        };
        // On its own, because a call can be dropped at any moment, and between the
        // relay's answer and the keyring that would lose the sign-in.
        tokio::spawn(job.run(stale)).await.map_err(|_| DOWN)?
    }

    /// The handshake and the one call. The relay keeps no session, but others may.
    async fn ask(
        &self,
        token: &str,
        tool: &str,
        args: &Value,
        time: Duration,
    ) -> Result<Value, Asked> {
        let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "murk-mcp", "version": env!("CARGO_PKG_VERSION") }
        }});
        let post = |body: &Value, time| {
            self.http
                .post(self.url.clone())
                .timeout(time)
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json, text/event-stream")
                .body(body.to_string())
        };
        let resp = open(post(&hello, SHORT)).await?;
        let session = resp.headers().get("mcp-session-id").cloned();
        let hello = answer(resp, 1).await?;
        let version = hello["protocolVersion"]
            .as_str()
            .filter(|v| v.len() == 10 && v.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            .ok_or(Asked::Broken)?;
        let next = |body: &Value, time| {
            let r = post(body, time).header("mcp-protocol-version", version);
            match &session {
                Some(s) => r.header("mcp-session-id", s),
                None => r,
            }
        };
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        open(next(&ready, SHORT)).await?;
        let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": tool,
            "arguments": args
        }});
        answer(open(next(&call, time)).await?, 2).await
    }
}

fn trouble(e: Refusal) -> Trouble {
    match e {
        Refusal::Address => Trouble::Failed("the relay refuses that address"),
        Refusal::Large => Trouble::Failed("the file is too large for the relay"),
        Refusal::Full => Trouble::Failed("the relay is busy; do not retry now"),
        Refusal::Failed | Refusal::Gone => Trouble::Failed("the relay could not open it"),
        Refusal::Unknown => DOWN,
    }
}

enum Asked {
    Unauthorized,
    Late,
    Broken,
}

impl From<reqwest::Error> for Asked {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            Asked::Late
        } else {
            Asked::Broken
        }
    }
}

async fn open(r: RequestBuilder) -> Result<Response, Asked> {
    let resp = r.send().await?;
    match resp.status() {
        s if s.is_success() => Ok(resp),
        StatusCode::UNAUTHORIZED => Err(Asked::Unauthorized),
        _ => Err(Asked::Broken),
    }
}

/// The result of request `id`, from a JSON body or an event stream.
async fn answer(mut resp: Response, id: u64) -> Result<Value, Asked> {
    let stream = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
    let mine = |data: &[u8]| {
        let v: Value = serde_json::from_slice(data).ok()?;
        (v["id"] == id).then_some(v)
    };
    let done = |mut v: Value| match v["result"].take() {
        Value::Null => Err(Asked::Broken),
        r => Ok(r),
    };
    let (mut line, mut data, mut size) = (Vec::new(), Vec::new(), 0);
    while let Some(chunk) = resp.chunk().await? {
        size += chunk.len();
        if size > MAX_ANSWER {
            return Err(Asked::Broken);
        }
        if !stream {
            data.extend_from_slice(&chunk);
            continue;
        }
        for &b in chunk.iter().filter(|b| **b != b'\r') {
            if b != b'\n' {
                line.push(b);
                continue;
            }
            if line.is_empty() {
                // An empty line ends an event. The stream may stay open after it.
                if let Some(v) = mine(&data) {
                    return done(v);
                }
                data.clear();
            } else if let Some(d) = line.strip_prefix(b"data:") {
                data.extend_from_slice(d);
                data.push(b'\n');
            }
            line.clear();
        }
    }
    done(mine(&data).ok_or(Asked::Broken)?)
}

/// A JSON body of modest size.
async fn small(mut resp: Response) -> Option<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_SMALL {
            return None;
        }
    }
    serde_json::from_slice(&bytes).ok()
}

/// A form as the token endpoint wants it.
fn form(fields: &[(&str, &str)]) -> String {
    let mut u = Url::parse("form:").expect("constant");
    u.query_pairs_mut().extend_pairs(fields);
    u.query().unwrap_or("").to_string()
}

fn post_form(http: &Client, to: &str, fields: &[(&str, &str)]) -> RequestBuilder {
    http.post(to)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json")
        .body(form(fields))
}

async fn lost(safe: &Safe, locked: &safe::Locked, marker: &Path) {
    let _ = safe.forget(locked).await;
    let _ = std::fs::write(marker, "");
    log(&format!("the sign-in has ended; run {SIGN_IN}"));
}

struct Renewal {
    http: Client,
    safe: Safe,
    marker: PathBuf,
    access: Arc<Mutex<Option<Access>>>,
}

fn log(e: &str) {
    eprintln!("murk-mcp: relay: {e}");
}

impl Renewal {
    async fn run(self, stale: Option<String>) -> Result<String, Trouble> {
        let mut access = self.access.lock().await;
        // After a relay-logout, the token still in memory is not used either.
        let known = self.safe.load().await.map_err(|e| {
            log(&e);
            DOWN
        })?;
        if known.is_none() {
            *access = None;
            return Err(Trouble::SignedOut);
        }
        if let Some(a) = access.as_ref()
            && Some(&a.token) != stale.as_ref()
            && Instant::now() < a.until
        {
            return Ok(a.token.clone());
        }
        *access = None;
        let locked = self.safe.lock().await.map_err(|e| {
            log(&e);
            DOWN
        })?;
        // Another process may have renewed it while this one waited.
        let c = match self.safe.load().await {
            Ok(Some(c)) => c,
            Ok(None) => return Err(Trouble::SignedOut),
            Err(e) => {
                log(&e);
                return Err(DOWN);
            }
        };
        let resp = post_form(
            &self.http,
            &c.token_endpoint,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &c.refresh_token),
                ("client_id", &c.client_id),
                ("resource", &c.resource),
            ],
        )
        .send()
        .await
        .map_err(|e| {
            log(&e.without_url().to_string());
            DOWN
        })?;
        let status = resp.status();
        let body = small(resp).await.unwrap_or_default();
        if !status.is_success() {
            let gone = matches!(
                body["error"].as_str(),
                Some("invalid_grant" | "invalid_client" | "unauthorized_client")
            );
            if !gone {
                log(&format!("the token request failed ({status})"));
                return Err(DOWN);
            }
            lost(&self.safe, &locked, &self.marker).await;
            return Err(Trouble::SignedOut);
        }
        let (mut a, next) = tokens(&body).ok_or_else(|| {
            log("the answer to the token request cannot be read");
            DOWN
        })?;
        a.refresh = next.clone().unwrap_or_else(|| c.refresh_token.clone());
        // Saved before anything else happens: the old one is spent.
        if let Some(refresh_token) = next {
            let c = Credential { refresh_token, ..c };
            if let Err(e) = self.safe.save(&locked, &c).await {
                log(&format!(
                    "the renewed sign-in cannot be stored, so it is lost: {e}"
                ));
                lost(&self.safe, &locked, &self.marker).await;
                return Err(Trouble::SignedOut);
            }
        }
        let token = a.token.clone();
        *access = Some(a);
        Ok(token)
    }
}

/// The access token of a token response, and the refresh token if there is one.
fn tokens(v: &Value) -> Option<(Access, Option<String>)> {
    let token = v["access_token"].as_str()?;
    let bearer = v["token_type"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("bearer"));
    if !bearer || token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let life = Duration::from_secs(v["expires_in"].as_u64().unwrap_or(300).min(86_400));
    let access = Access {
        token: token.into(),
        refresh: String::new(),
        until: Instant::now() + life.saturating_sub(MARGIN),
    };
    Some((access, v["refresh_token"].as_str().map(String::from)))
}

/// Sign in through the browser. For the person at the terminal.
pub async fn sign_in(cfg: &Config, config_path: &Path) -> Result<(), String> {
    let relay = Relay::new(cfg, config_path)?.ok_or("no web.relay is set in the config")?;
    login::run(&relay, login::browser).await
}

/// Forget the sign-in. The relay is not told: it offers no way to.
pub async fn sign_out(cfg: &Config, config_path: &Path) -> Result<(), String> {
    let relay = Relay::new(cfg, config_path)?.ok_or("no web.relay is set in the config")?;
    let locked = relay.safe.lock().await?;
    relay.safe.forget(&locked).await
}

/// What the terminal should say before the agent starts, if anything.
pub fn missing(cfg: &Config, config_path: &Path) -> Option<String> {
    let relay = Relay::new(cfg, config_path).transpose()?;
    let _ = std::fs::remove_file(marker(config_path));
    let rt = tokio::runtime::Builder::new_current_thread().build();
    let found = relay.and_then(|r| {
        rt.map_err(|e| e.to_string())?
            .block_on(r.safe.load())
            .map(|c| c.is_some())
    });
    match found {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "not signed in to the relay, so links are only read directly; run {SIGN_IN}"
        )),
        Err(e) => Some(format!("links are only read directly: {e}")),
    }
}

/// Whether the relay ended the sign-in since the last call.
pub fn just_signed_out(config_path: &Path) -> bool {
    std::fs::remove_file(marker(config_path)).is_ok()
}
