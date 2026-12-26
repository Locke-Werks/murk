//! A relay on a real socket, an Apple that does as it is told, and an IRC server's
//! signature.
#![allow(dead_code)] // each test file uses its own part of this

use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use murk_push::{
    Relay, Settings,
    apns::{Apns, Signer, Site},
    store::Store,
};
use ring::{
    rand::SystemRandom,
    signature::{
        ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
        UnparsedPublicKey,
    },
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::Path as FilePath,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const URL: &str = "https://push.example.com";
pub const TOPIC: &str = "com.example.murk";

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub fn key() -> (EcdsaKeyPair, String) {
    let random = SystemRandom::new();
    let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &random);
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    (pair.unwrap(), pem)
}

pub fn jwt(pair: &EcdsaKeyPair, head: Value, claims: Value) -> String {
    let message = format!(
        "{}.{}",
        B64.encode(head.to_string()),
        B64.encode(claims.to_string())
    );
    let signature = pair.sign(&SystemRandom::new(), message.as_bytes()).unwrap();
    format!("{message}.{}", B64.encode(signature))
}

/// What Apple was sent.
#[derive(Clone, Debug)]
pub struct Got {
    pub token: String,
    pub headers: HeaderMap,
    pub payload: Value,
}

impl Got {
    pub fn header(&self, name: &str) -> &str {
        self.headers[name].to_str().unwrap()
    }

    pub fn message(&self) -> Vec<u8> {
        B64.decode(self.payload["m"].as_str().unwrap()).unwrap()
    }
}

/// How Apple answers: after this long, with this status and body.
pub type Answer = (Duration, u16, Value);

#[derive(Default)]
pub struct Apple {
    pub got: Mutex<Vec<Got>>,
    /// Answers to give, in order. When there are none left, it is 200.
    pub answers: Mutex<VecDeque<Answer>>,
}

impl Apple {
    pub fn next(&self, status: u16, body: Value) {
        self.slowly(Duration::ZERO, status, body);
    }

    pub fn slowly(&self, after: Duration, status: u16, body: Value) {
        self.answers
            .lock()
            .unwrap()
            .push_back((after, status, body));
    }

    pub fn count(&self) -> usize {
        self.got.lock().unwrap().len()
    }

    pub fn last(&self) -> Got {
        self.got.lock().unwrap().last().unwrap().clone()
    }

    /// Wait until this many requests have come, and a moment for one too many.
    pub async fn reaches(&self, count: usize) {
        for _ in 0..500 {
            if self.count() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(self.count(), count);
    }
}

async fn device(
    State(apple): State<Arc<Apple>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    assert!(body.len() <= 4096);
    apple.got.lock().unwrap().push(Got {
        token,
        headers,
        payload: serde_json::from_slice(&body).unwrap(),
    });
    let answer = apple.answers.lock().unwrap().pop_front();
    let (after, status, body) = answer.unwrap_or((Duration::ZERO, 200, Value::Null));
    tokio::time::sleep(after).await;
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    (StatusCode::from_u16(status).unwrap(), body)
}

pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{address}")
}

pub async fn apple() -> (Arc<Apple>, String) {
    let apple = Arc::new(Apple::default());
    let router = Router::new()
        .route("/3/device/{token}", post(device))
        .with_state(apple.clone());
    let url = serve(router).await;
    (apple, url)
}

/// Settings with pauses short enough for a test.
pub fn settings() -> Settings {
    let mut settings = Settings::new(URL.into(), None);
    settings.retry = Duration::from_millis(20);
    settings
}

/// A relay whose production is at `production` and whose sandbox is at `sandbox`.
pub fn relay(
    dir: &FilePath,
    settings: Settings,
    pem: &str,
    production: &str,
    sandbox: Option<&str>,
) -> Arc<Relay> {
    let site = |url: &str, id: &str| Site {
        url: url.into(),
        signer: Signer::new(pem, id.into(), "TEAM".into()).unwrap(),
    };
    let apns = Apns::new(
        TOPIC.into(),
        Some(site(production, "PRODKEY")),
        sandbox.map(|url| site(url, "SANDKEY")),
    );
    let store = Store::open(dir.join("registrations.json")).unwrap();
    Relay::new(settings, store, apns.unwrap())
}

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub apple: Arc<Apple>,
    pub sandbox: Arc<Apple>,
    pub apple_key: EcdsaKeyPair,
    pub relay: Arc<Relay>,
    pub url: String,
    pub http: reqwest::Client,
    /// The IRC server's own key.
    pub server: EcdsaKeyPair,
}

pub struct Address {
    pub path: String,
    pub secret: String,
}

impl Rig {
    pub async fn new() -> Self {
        Self::with(settings()).await
    }

    pub async fn with(settings: Settings) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (apple, production) = apple().await;
        let (sandbox, sandbox_url) = self::apple().await;
        let (apple_key, pem) = key();
        let relay = relay(dir.path(), settings, &pem, &production, Some(&sandbox_url));
        let url = serve(relay.router()).await;
        Self {
            dir,
            apple,
            sandbox,
            apple_key,
            relay,
            url,
            http: reqwest::Client::new(),
            server: key().0,
        }
    }

    pub fn sender(&self) -> String {
        B64.encode(self.server.public_key())
    }

    pub async fn ask(&self, body: Value) -> reqwest::Response {
        self.http
            .post(format!("{}/v1/registrations", self.url))
            .body(body.to_string())
            .send()
            .await
            .unwrap()
    }

    pub async fn register_as(&self, token: &str, environment: &str) -> Address {
        let body = json!({
            "token": token, "environment": environment, "sender": self.sender(),
        });
        let answer = self.ask(body).await;
        assert_eq!(answer.status(), 201);
        let said: Value = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
        let endpoint = said["endpoint"].as_str().unwrap();
        Address {
            path: endpoint.strip_prefix(URL).unwrap().into(),
            secret: said["secret"].as_str().unwrap().into(),
        }
    }

    /// An address that has had its first push, so what comes next is a message.
    pub async fn ready(&self, token: &str) -> Address {
        let address = self.register_as(token, "production").await;
        assert_eq!(self.push(&address.path, &body(0)).await, 201);
        self.apple.got.lock().unwrap().clear();
        address
    }

    pub fn signature(&self) -> String {
        self.signed(
            &self.server,
            json!({ "aud": URL, "exp": now() + 12 * 3600 }),
        )
    }

    pub fn signed(&self, pair: &EcdsaKeyPair, claims: Value) -> String {
        let token = jwt(pair, json!({ "typ": "JWT", "alg": "ES256" }), claims);
        format!("vapid t={token}, k={}", B64.encode(pair.public_key()))
    }

    /// The request Ergo makes.
    pub fn request(&self, path: &str, body: &[u8]) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{path}", self.url))
            .header("content-encoding", "aes128gcm")
            .header("content-type", "application/octet-stream")
            .header("ttl", "604800")
            .body(body.to_vec())
    }

    pub async fn push(&self, path: &str, body: &[u8]) -> u16 {
        self.request(path, body)
            .header("urgency", "high")
            .header("authorization", self.signature())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    pub fn saved(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("registrations.json")).unwrap()
    }

    /// Check Apple's token as Apple does.
    pub fn check_provider(&self, got: &Got, key_id: &str) {
        let token = got.header("authorization").strip_prefix("bearer ").unwrap();
        let (message, signature) = token.rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, self.apple_key.public_key())
            .verify(message.as_bytes(), &B64.decode(signature).unwrap())
            .unwrap();
        let (head, claims) = message.split_once('.').unwrap();
        let json = |part| serde_json::from_slice::<Value>(&B64.decode(part).unwrap()).unwrap();
        assert_eq!(json(head), json!({ "alg": "ES256", "kid": key_id }));
        assert_eq!(json(claims)["iss"], "TEAM");
        assert!(json(claims)["iat"].as_u64().unwrap().abs_diff(now()) < 10);
    }
}

/// A push as long as the ones Ergo and soju send, different for each `n`.
pub fn body(n: u8) -> Vec<u8> {
    vec![n; 2048]
}

pub fn token(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}
