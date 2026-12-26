//! Where the desktop and terminal clients keep files and passwords: the user's
//! standard folders and the OS keyring. The shared crates know neither, so that
//! a frontend on another platform can supply its own.

use murk_client::Host;
use murk_config::{SecretError, Secrets};
use std::path::PathBuf;
use std::sync::Arc;

mod keeper;
pub use keeper::Keeper;
pub mod person;
mod watch;
pub use watch::NetworkWatch;

const SERVICE: &str = "murk";

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("murk")
}

/// Where logs live. `MURK_DATA_DIR` overrides it, for test runs and portable installs.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MURK_DATA_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("murk")
}

pub fn default_path() -> PathBuf {
    config_dir().join("murk.toml")
}

/// `MURK_SCRIPTS_DIR` overrides the default `<config dir>/scripts`.
pub fn scripts_dir() -> PathBuf {
    std::env::var_os("MURK_SCRIPTS_DIR")
        .map(Into::into)
        .unwrap_or_else(|| config_dir().join("scripts"))
}

pub fn download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// What the shared client needs from this machine.
pub fn host() -> Host {
    Host {
        secrets: Arc::new(Keyring),
        scripts: Some(scripts_dir()),
        downloads: Some(download_dir()),
    }
}

/// The OS keyring: Credential Manager, the macOS Keychain or the Secret Service.
#[derive(Debug, Default, Clone, Copy)]
pub struct Keyring;

fn failed(e: keyring::Error) -> SecretError {
    match e {
        keyring::Error::NoEntry => SecretError::Missing,
        e => SecretError::Failed(e.to_string()),
    }
}

impl Secrets for Keyring {
    fn get(&self, key: &str) -> Result<String, SecretError> {
        keyring::Entry::new(SERVICE, key)
            .and_then(|e| e.get_password())
            .map_err(failed)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        keyring::Entry::new(SERVICE, key)
            .and_then(|e| e.set_password(value))
            .map_err(failed)
    }

    fn remove(&self, key: &str) -> Result<(), SecretError> {
        match keyring::Entry::new(SERVICE, key).and_then(|e| e.delete_credential()) {
            Err(keyring::Error::NoEntry) => Ok(()),
            r => r.map_err(failed),
        }
    }
}
