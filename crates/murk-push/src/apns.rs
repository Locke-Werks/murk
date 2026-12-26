//! Apple's side: one HTTP/2 connection for each environment, signed with our key.

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};

pub const PRODUCTION: &str = "https://api.push.apple.com";
pub const SANDBOX: &str = "https://api.sandbox.push.apple.com";

/// Apple wants a new token at least every hour, and not more often than every 20
/// minutes.
const TOKEN_USED: u64 = 45 * 60;
const TOKEN_KEPT: u64 = 20 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Production,
    Sandbox,
}

/// Signs requests to Apple with the key from the developer site.
pub struct Signer {
    pair: EcdsaKeyPair,
    key_id: String,
    team_id: String,
    last: Mutex<Option<(u64, String)>>,
}

impl Signer {
    /// `pem` is the content of the `.p8` file.
    pub fn new(pem: &str, key_id: String, team_id: String) -> Result<Self, String> {
        let body: String = pem
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .map(str::trim)
            .collect();
        let der = STANDARD
            .decode(body)
            .map_err(|_| "Apple's key is not a PEM file")?;
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
                .map_err(|_| "Apple's key is not a P-256 key")?;
        Ok(Self {
            pair,
            key_id,
            team_id,
            last: Mutex::new(None),
        })
    }

    fn token(&self, now: u64) -> String {
        let mut last = self.last.lock().expect("token lock");
        if let Some((made, token)) = last.as_ref()
            && now.saturating_sub(*made) < TOKEN_USED
        {
            return token.clone();
        }
        let part = |v: serde_json::Value| B64.encode(v.to_string());
        let message = format!(
            "{}.{}",
            part(serde_json::json!({ "alg": "ES256", "kid": self.key_id })),
            part(serde_json::json!({ "iss": self.team_id, "iat": now })),
        );
        let signature = self
            .pair
            .sign(&SystemRandom::new(), message.as_bytes())
            .expect("system randomness");
        let token = format!("{message}.{}", B64.encode(signature));
        *last = Some((now, token.clone()));
        token
    }

    /// Apple calls the token too old. Forget it, unless that would ask for a new one
    /// sooner than Apple allows.
    fn expired(&self, now: u64) {
        self.last
            .lock()
            .expect("token lock")
            .take_if(|(made, _)| now.saturating_sub(*made) >= TOKEN_KEPT);
    }
}

/// Where one environment is reached, and the key for it.
pub struct Site {
    pub url: String,
    pub signer: Signer,
}

pub struct Apns {
    client: reqwest::Client,
    /// The app's bundle ID.
    topic: String,
    production: Option<Site>,
    sandbox: Option<Site>,
}

/// One push, ready to go.
pub struct Notice<'a> {
    pub token: &'a str,
    pub payload: String,
    /// Shows something, as opposed to waking the app quietly.
    pub alert: bool,
    /// Until when Apple keeps it for a phone that is off. 0 means one attempt.
    pub expires: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    /// The app is gone from the phone. Known since this time, in milliseconds.
    Gone(Option<u64>),
    /// Apple does not know the token for this app and environment.
    BadToken,
    /// Apple is busy, down or out of reach.
    Later(Option<Duration>),
    /// Apple will not take it, now or later: a fault in our setup.
    Refused(String),
}

impl Apns {
    pub fn new(
        topic: String,
        production: Option<Site>,
        sandbox: Option<Site>,
    ) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .http2_prior_knowledge()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            // Apple wants connections kept open. The pings run only while an answer is
            // due, to notice a connection that died in the meantime.
            .pool_idle_timeout(None)
            .http2_keep_alive_interval(Duration::from_secs(3))
            .http2_keep_alive_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| format!("cannot set up HTTP: {e}"))?;
        Ok(Self {
            client,
            topic,
            production,
            sandbox,
        })
    }

    fn site(&self, environment: Environment) -> Option<&Site> {
        match environment {
            Environment::Production => self.production.as_ref(),
            Environment::Sandbox => self.sandbox.as_ref(),
        }
    }

    /// Whether there is a key for this environment.
    pub fn serves(&self, environment: Environment) -> bool {
        self.site(environment).is_some()
    }

    pub async fn send(&self, environment: Environment, notice: Notice<'_>, now: u64) -> Outcome {
        let Some(site) = self.site(environment) else {
            return Outcome::Refused("NoKeyForEnvironment".into());
        };
        let (kind, priority) = if notice.alert {
            ("alert", "10")
        } else {
            ("background", "5")
        };
        let answer = self
            .client
            .post(format!("{}/3/device/{}", site.url, notice.token))
            .header(
                "authorization",
                format!("bearer {}", site.signer.token(now)),
            )
            .header("apns-topic", &self.topic)
            .header("apns-push-type", kind)
            .header("apns-priority", priority)
            .header("apns-expiration", notice.expires.to_string())
            .body(notice.payload)
            .send()
            .await;
        // The error is not logged anywhere: its text has the device token in it.
        let Ok(answer) = answer else {
            return Outcome::Later(None);
        };
        let status = answer.status().as_u16();
        if status == 200 {
            return Outcome::Delivered;
        }
        let wait = answer
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .map(Duration::from_secs);
        let said: serde_json::Value = answer
            .bytes()
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let reason = said["reason"].as_str().unwrap_or_default();
        match (status, reason) {
            (410, _) => Outcome::Gone(said["timestamp"].as_u64()),
            (400, "BadDeviceToken" | "DeviceTokenNotForTopic") => Outcome::BadToken,
            (403, "ExpiredProviderToken") => {
                site.signer.expired(now);
                Outcome::Later(None)
            }
            (429 | 500..=599, _) => Outcome::Later(wait),
            _ => {
                let name: String = reason
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(40)
                    .collect();
                Outcome::Refused(format!("{status} {name}"))
            }
        }
    }
}
