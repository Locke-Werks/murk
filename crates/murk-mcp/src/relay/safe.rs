//! Where the sign-in is kept: the system keyring, one entry per relay address and
//! config folder, with a lock file in that folder.
//!
//! The folder is part of the entry's name so that whoever can reach an entry also
//! uses the same lock. The relay takes a refresh token once: presented twice, it
//! ends the sign-in for good.

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SERVICE: &str = "murk-mcp";
/// Longer than one refresh may take.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// What outlives a process. The access token does not: with it, an entry could go
/// over what the Windows keyring holds. No `Debug`, so it cannot get into a log.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Credential {
    pub client_id: String,
    pub refresh_token: String,
    pub token_endpoint: String,
    /// The name the relay gave for itself, repeated with every token request.
    pub resource: String,
}

#[derive(Clone)]
enum Place {
    Keyring(String),
    #[cfg(test)]
    Memory(std::sync::Arc<std::sync::Mutex<Option<String>>>),
}

#[derive(Clone)]
pub(super) struct Safe {
    place: Place,
    lock: PathBuf,
}

/// Holds the lock until dropped.
pub(super) struct Locked(#[allow(dead_code)] File);

impl Safe {
    pub fn new(relay: &Url, config_path: &Path) -> Safe {
        let folder = config_path.parent().unwrap_or(Path::new(""));
        let print = Sha256::digest(folder.as_os_str().as_encoded_bytes());
        let print: String = print[..8].iter().map(|b| format!("{b:02x}")).collect();
        Safe {
            place: Place::Keyring(format!("relay {relay} {print}")),
            lock: config_path.with_file_name("relay.lock"),
        }
    }

    #[cfg(test)]
    pub fn in_memory(folder: &Path) -> Safe {
        Safe {
            place: Place::Memory(Default::default()),
            lock: folder.join("relay.lock"),
        }
    }

    #[cfg(test)]
    pub fn name(&self) -> String {
        match &self.place {
            Place::Keyring(user) => user.clone(),
            Place::Memory(_) => String::new(),
        }
    }

    pub async fn lock(&self) -> Result<Locked, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", self.lock.display());
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock)
            .map_err(fail)?;
        let start = Instant::now();
        loop {
            match f.try_lock() {
                Ok(()) => return Ok(Locked(f)),
                Err(TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(TryLockError::WouldBlock) => {
                    return Err("another murk-mcp is using the relay's sign-in".into());
                }
                Err(TryLockError::Error(e)) => return Err(fail(e)),
            }
        }
    }

    pub async fn load(&self) -> Result<Option<Credential>, String> {
        let text = self.with(Place::get).await?;
        // An entry nobody can read is as good as none.
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
    }

    /// Only with the lock, like `forget`.
    pub async fn save(&self, _: &Locked, c: &Credential) -> Result<(), String> {
        let text = serde_json::to_string(c).map_err(|e| e.to_string())?;
        self.with(move |p| p.set(&text)).await
    }

    pub async fn forget(&self, _: &Locked) -> Result<(), String> {
        self.with(Place::remove).await
    }

    /// Some keyrings block, or start a runtime of their own.
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Place) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let place = self.place.clone();
        tokio::task::spawn_blocking(move || work(&place))
            .await
            .map_err(|_| "the keyring cannot be used")?
    }
}

fn entry(user: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, user).map_err(|e| format!("keyring: {e}"))
}

impl Place {
    fn get(&self) -> Result<Option<String>, String> {
        match self {
            Place::Keyring(user) => match entry(user)?.get_password() {
                Ok(t) => Ok(Some(t)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(format!("keyring: {e}")),
            },
            #[cfg(test)]
            Place::Memory(m) => Ok(m.lock().unwrap().clone()),
        }
    }

    fn set(&self, text: &str) -> Result<(), String> {
        match self {
            Place::Keyring(user) => entry(user)?
                .set_password(text)
                .map_err(|e| format!("keyring: {e}")),
            #[cfg(test)]
            Place::Memory(m) => {
                *m.lock().unwrap() = Some(text.into());
                Ok(())
            }
        }
    }

    fn remove(&self) -> Result<(), String> {
        match self {
            Place::Keyring(user) => match entry(user)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(format!("keyring: {e}")),
            },
            #[cfg(test)]
            Place::Memory(m) => {
                *m.lock().unwrap() = None;
                Ok(())
            }
        }
    }
}
