//! What the relay remembers: one small record for each registration, in one file.

use crate::apns::Environment;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// The address and the secret are kept only as digests, so the file does not hold
/// anything a push could be sent with.
#[derive(Clone, Serialize, Deserialize)]
pub struct Registration {
    pub secret: String,
    pub token: String,
    pub environment: Environment,
    /// The VAPID key of the one IRC server that may push here.
    pub sender: String,
    /// When the app last said that it still wants this, in seconds since 1970.
    pub renewed: u64,
    /// Apple has not accepted anything for it yet.
    pub fresh: bool,
}

/// Registrations by the digest of their address.
pub type Registrations = HashMap<String, Registration>;

pub fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct Store {
    path: PathBuf,
    /// Held while the file is written, so that readers never wait for the disk.
    writing: Mutex<()>,
    now: Mutex<Registrations>,
}

impl Store {
    /// A file that cannot be read is an error: starting empty would drop everybody.
    pub fn open(path: PathBuf) -> io::Result<Arc<Self>> {
        let now = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Registrations::new(),
            Err(e) => return Err(e),
        };
        Ok(Arc::new(Self {
            path,
            writing: Mutex::new(()),
            now: Mutex::new(now),
        }))
    }

    pub fn read<R>(&self, look: impl FnOnce(&Registrations) -> R) -> R {
        look(&self.now.lock().expect("store lock"))
    }

    /// Change the registrations. The change counts only once it is on disk.
    pub async fn change<R: Send + 'static>(
        self: &Arc<Self>,
        edit: impl FnOnce(&mut Registrations) -> R + Send + 'static,
    ) -> io::Result<R> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let _one = store.writing.lock().expect("store lock");
            let mut next = store.read(Clone::clone);
            let result = edit(&mut next);
            store.save(&next)?;
            *store.now.lock().expect("store lock") = next;
            Ok(result)
        })
        .await
        .map_err(io::Error::other)?
    }

    fn save(&self, all: &Registrations) -> io::Result<()> {
        let part = self.path.with_extension("part");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&part)?;
        file.write_all(&serde_json::to_vec(all)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, &self.path)
    }
}
