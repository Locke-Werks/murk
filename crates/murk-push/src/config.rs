//! Settings, from the environment only.

use crate::{
    Settings,
    apns::{Apns, PRODUCTION, SANDBOX, Signer, Site},
    vapid,
};
use std::{net::SocketAddr, path::PathBuf};

pub struct Config {
    pub listen: SocketAddr,
    pub dir: PathBuf,
    pub settings: Settings,
    pub apns: Apns,
}

/// Read the settings through `get`, which looks one variable up.
pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
    let get = |key: &str| {
        get(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let need = |key: &str| get(key).ok_or(format!("set {key}"));

    let listen: SocketAddr = get("PUSH_LISTEN")
        .or_else(|| get("PORT").map(|p| format!("127.0.0.1:{p}")))
        .ok_or("set PUSH_LISTEN or PORT")?
        .parse()
        .map_err(|_| "PUSH_LISTEN is not an address and port")?;
    // The limits count by the address the proxy reports, which only a proxy in front
    // can be trusted to do.
    if !listen.ip().is_loopback() {
        return Err("PUSH_LISTEN must be a loopback address, behind a proxy".into());
    }
    let dir = get("PUSH_DIR")
        .or_else(|| get("STATE_DIRECTORY"))
        .ok_or("set PUSH_DIR (or run with StateDirectory=)")?
        .into();

    let public_url = need("PUSH_PUBLIC_URL")?.trim_end_matches('/').to_string();
    if !public_url
        .strip_prefix("https://")
        .is_some_and(|host| !host.is_empty() && !host.contains(['/', '?', '#', '@']))
    {
        return Err("PUSH_PUBLIC_URL must be https:// and a host, without a path".into());
    }

    let senders = need("PUSH_SENDERS")?;
    let senders = if senders == "any" {
        None
    } else {
        let keys: Option<Vec<String>> = senders.split(',').map(vapid::sender_key).collect();
        Some(keys.ok_or("PUSH_SENDERS has something that is not a VAPID public key")?)
    };

    let team = need("PUSH_TEAM_ID")?;
    let site = |file: &str, id: &str, url: &str| -> Result<Option<Site>, String> {
        let Some(path) = get(file) else {
            return Ok(None);
        };
        let pem = key_file(&path).map_err(|e| format!("{file}: {e}"))?;
        let signer = Signer::new(&pem, need(id)?, team.clone())?;
        Ok(Some(Site {
            url: url.into(),
            signer,
        }))
    };
    let production = site("PUSH_KEY_FILE", "PUSH_KEY_ID", PRODUCTION)?;
    let sandbox = site("PUSH_SANDBOX_KEY_FILE", "PUSH_SANDBOX_KEY_ID", SANDBOX)?;
    if production.is_none() && sandbox.is_none() {
        return Err("set PUSH_KEY_FILE, PUSH_SANDBOX_KEY_FILE or both".into());
    }

    let mut settings = Settings::new(public_url, senders);
    if let Some(most) = get("PUSH_MAX_REGISTRATIONS") {
        settings.max_registrations = most
            .parse()
            .map_err(|_| "PUSH_MAX_REGISTRATIONS is not a number")?;
    }
    Ok(Config {
        listen,
        dir,
        settings,
        apns: Apns::new(need("PUSH_TOPIC")?, production, sandbox)?,
    })
}

fn key_file(path: &str) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode();
        // Reading by the group is how a file of root's is handed to a service.
        if mode & 0o037 != 0 {
            return Err("others can reach this key; make it 0640 or narrower".into());
        }
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}
