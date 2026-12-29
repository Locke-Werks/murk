//! The account password: read from the system keyring, written by `set-password`.

use crate::config::Config;
use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Separate from the `murk` service the desktop and terminal clients use.
const SERVICE: &str = "murk-mcp";
/// Read only when the host is loopback, so tests need no keyring.
pub const TEST_PASSWORD_ENV: &str = "MURK_MCP_TEST_PASSWORD";
/// The only source of a GIPHY key when the host is loopback.
pub const TEST_GIF_KEY_ENV: &str = "MURK_MCP_TEST_GIF_KEY";
const NO_GIF_KEY: &str = "no GIPHY key stored; run murk-mcp set-gif-key";

/// How long a rejected login blocks the next attempt. Servers ban an address
/// after a few failures, and a client may restart this process on its own.
const LOCKOUT: Duration = Duration::from_secs(15 * 60);

fn entry(cfg: &Config) -> Result<keyring::Entry, String> {
    let user = format!("{}@{}", cfg.account, cfg.host);
    keyring::Entry::new(SERVICE, &user).map_err(|e| format!("keyring: {e}"))
}

pub fn load(cfg: &Config) -> Result<String, String> {
    if cfg.is_loopback()
        && let Ok(p) = std::env::var(TEST_PASSWORD_ENV)
    {
        return Ok(p);
    }
    entry(cfg)?.get_password().map_err(|e| match e {
        keyring::Error::NoEntry => "no password stored; run murk-mcp set-password".to_string(),
        e => format!("keyring: {e}"),
    })
}

/// The secrets in the keyring that an agent must never pass on. One that cannot be read
/// is not known to this process either.
pub fn held(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = load(cfg).into_iter().collect();
    if !cfg.is_loopback() {
        v.extend(load_token());
    }
    v
}

/// Prompt without echo, or read one line when standard input is a pipe.
fn read_secret(what: &str) -> Result<String, String> {
    let value = if std::io::stdin().is_terminal() {
        let first = rpassword::prompt_password(format!("{what}: ")).map_err(|e| e.to_string())?;
        let again = rpassword::prompt_password("Again: ").map_err(|e| e.to_string())?;
        if first != again {
            return Err("the two entries do not match".into());
        }
        first
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        line
    };
    let value = value.trim_end_matches(['\r', '\n']).to_string();
    if value.is_empty() {
        return Err("nothing entered".into());
    }
    Ok(value)
}

pub fn store(cfg: &Config, config_path: &Path) -> Result<(), String> {
    let password = read_secret(&format!("Password for {} on {}", cfg.account, cfg.host))?;
    entry(cfg)?
        .set_password(&password)
        .map_err(|e| format!("keyring: {e}"))?;
    clear_refusal(config_path);
    Ok(())
}

pub fn forget(cfg: &Config) -> Result<(), String> {
    remove(entry(cfg)?)
}

fn remove(entry: keyring::Entry) -> Result<(), String> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("keyring: {e}")),
    }
}

fn token_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, "claude-token").map_err(|e| format!("keyring: {e}"))
}

pub fn store_token() -> Result<(), String> {
    let token = read_secret("Claude token")?.trim().to_string();
    if !token.starts_with("sk-ant-") {
        return Err("that is not a Claude token or API key".into());
    }
    token_entry()?
        .set_password(&token)
        .map_err(|e| format!("keyring: {e}"))
}

pub fn load_token() -> Result<String, String> {
    token_entry()?.get_password().map_err(|e| match e {
        keyring::Error::NoEntry => {
            "no Claude token stored; run claude setup-token, then murk-mcp set-token".to_string()
        }
        e => format!("keyring: {e}"),
    })
}

pub fn forget_token() -> Result<(), String> {
    remove(token_entry()?)
}

fn gif_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, "giphy-key").map_err(|e| format!("keyring: {e}"))
}

pub fn store_gif_key() -> Result<(), String> {
    let key = read_secret("GIPHY key")?.trim().to_string();
    if !(16..=128).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("that is not a GIPHY key".into());
    }
    gif_entry()?
        .set_password(&key)
        .map_err(|e| format!("keyring: {e}"))
}

/// The GIPHY key, or why there is none.
pub fn load_gif_key(cfg: &Config) -> Result<String, String> {
    if cfg.is_loopback() {
        return std::env::var(TEST_GIF_KEY_ENV).map_err(|_| {
            "a loopback host is for tests, which never use the stored GIPHY key".into()
        });
    }
    gif_entry()?.get_password().map_err(|e| match e {
        keyring::Error::NoEntry => NO_GIF_KEY.to_string(),
        e => format!("keyring: {e}"),
    })
}

pub fn forget_gif_key() -> Result<(), String> {
    remove(gif_entry()?)
}

fn marker(config_path: &Path) -> PathBuf {
    config_path.with_file_name("login-refused")
}

pub fn record_refusal(config_path: &Path) {
    let _ = std::fs::write(marker(config_path), "");
}

pub fn clear_refusal(config_path: &Path) {
    let _ = std::fs::remove_file(marker(config_path));
}

/// True while a recent refusal should stop another login.
pub fn recently_refused(config_path: &Path) -> bool {
    std::fs::metadata(marker(config_path))
        .and_then(|m| m.modified())
        .is_ok_and(|t| {
            SystemTime::now()
                .duration_since(t)
                .map_or(true, |age| age < LOCKOUT)
        })
}
