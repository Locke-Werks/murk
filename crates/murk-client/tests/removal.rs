//! Removing a network used to edit the configuration and nothing else.

mod rig;
use murk_config::{SaslConfig, Secret, SecretError, Secrets};
use rig::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Kept(Mutex<BTreeMap<String, String>>);

impl Secrets for Kept {
    fn get(&self, key: &str) -> Result<String, SecretError> {
        let kept = self.0.lock().unwrap();
        kept.get(key).cloned().ok_or(SecretError::Missing)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<(), SecretError> {
        let gone = self.0.lock().unwrap().remove(key);
        gone.map(|_| ()).ok_or(SecretError::Missing)
    }
}

#[tokio::test]
async fn removing_a_network_disconnects_it_and_forgets_its_passwords() {
    let kept = Arc::new(Kept::default());
    let store = |key: &str| Secret::store(kept.as_ref(), key, "hunter2").unwrap();
    let mut config = murk_config::Config {
        networks: vec![network("Test"), network("Other")],
        ..Default::default()
    };
    config.networks[0].password = Some(store("Test/server"));
    config.networks[1].password = Some(store("Other/server"));
    let mut r = Rig::with(config, None);
    r.app.host.secrets = kept.clone();
    let (_, mut s) = r.in_channel().await;
    // Named by hand in both networks, so still needed after Test is gone.
    let shared = Some(SaslConfig::Plain {
        username: "me".into(),
        password: store("shared"),
    });
    for n in &mut r.app.config.networks {
        n.sasl = shared.clone();
    }

    r.app.remove_network("test").unwrap();
    let left: Vec<_> = kept.0.lock().unwrap().keys().cloned().collect();
    assert_eq!(left, ["Other/server", "shared"]);
    assert_eq!(r.app.config.networks.len(), 1);
    assert!(r.app.networks.is_empty() && r.app.buffers.is_empty());
    assert!(s.until("QUIT").await.is_some());
    assert_eq!(s.until("nothing more").await, None);
    // The goodbye is still on its way in and must not bring the network back.
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.drain();
    assert!(r.app.buffers.is_empty());
}
