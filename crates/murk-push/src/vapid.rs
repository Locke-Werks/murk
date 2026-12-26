//! Who sent a push: the signature an IRC server puts on it (VAPID, RFC 8292).

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

/// RFC 8292 allows a signature to be good for a day at most.
const LONGEST: u64 = 24 * 3600;
/// Clocks differ a little between the server and here.
const SKEW: u64 = 60;

/// An IRC server's public key in the form servers announce it (`VAPID=` in ISUPPORT):
/// an uncompressed P-256 point in unpadded base64url. `None` if it is not one.
pub fn sender_key(text: &str) -> Option<String> {
    let raw = B64.decode(text.trim().trim_end_matches('=')).ok()?;
    (raw.len() == 65 && raw[0] == 4).then(|| B64.encode(raw))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// There is no VAPID signature at all.
    Missing,
    /// There is one, and it does not hold for this sender and this relay.
    Invalid,
}

/// Check that `header`, the Authorization of a push, was signed by `sender` for
/// `audience` and has not run out.
pub fn verify(header: &str, sender: &str, audience: &str, now: u64) -> Result<(), Refusal> {
    let (scheme, params) = header.trim().split_once(' ').ok_or(Refusal::Missing)?;
    if !scheme.eq_ignore_ascii_case("vapid") {
        return Err(Refusal::Missing);
    }
    let param = |name: &str| {
        params.split(',').find_map(|p| {
            let (key, value) = p.trim().split_once('=')?;
            (key == name).then(|| value.trim_matches('"'))
        })
    };
    let (token, key) = param("t").zip(param("k")).ok_or(Refusal::Missing)?;
    if sender_key(key).as_deref() != Some(sender) {
        return Err(Refusal::Invalid);
    }
    signed(token, sender, audience, now).ok_or(Refusal::Invalid)
}

fn signed(token: &str, sender: &str, audience: &str, now: u64) -> Option<()> {
    let (message, signature) = token.rsplit_once('.')?;
    let (head, claims) = message.split_once('.')?;
    let json = |part: &str| -> Option<serde_json::Value> {
        serde_json::from_slice(&B64.decode(part).ok()?).ok()
    };
    if json(head)?.get("alg")?.as_str()? != "ES256" {
        return None;
    }
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, B64.decode(sender).ok()?)
        .verify(message.as_bytes(), &B64.decode(signature).ok()?)
        .ok()?;
    let claims = json(claims)?;
    let until = claims.get("exp")?.as_u64()?;
    let ours = claims.get("aud")?.as_str()?.eq_ignore_ascii_case(audience);
    (ours && until.checked_add(SKEW)? > now && until <= now + LONGEST + SKEW).then_some(())
}
