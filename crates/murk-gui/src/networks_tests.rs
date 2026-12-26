//! What saving in the network editor does to a network that is running.

use super::save;
use crate::pins::rig::*;
use murk_client::App;
use murk_config::{Config, SecretError, Secrets};
use murk_core::{BoxStream, Connecting, Endpoint, Engine, Transport};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::io::DuplexStream;
use tokio::sync::mpsc;

/// The editor opened for "Test" as the rig sets it up, with `changes` typed in.
fn form(changes: Value) -> Value {
    let mut v = json!({
        "original": "Test", "name": "Test", "host": "irc.example", "port": 6697, "tls": true,
        "nick": "murk", "autojoin": "", "password": "", "autoconnect": true,
        "saslUser": "", "saslPassword": "",
    });
    for (k, x) in changes.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[derive(Default)]
struct Kept {
    entries: Mutex<BTreeMap<String, String>>,
    /// Refuse to store anything.
    locked: bool,
}

impl Secrets for Kept {
    fn get(&self, key: &str) -> Result<String, SecretError> {
        let entries = self.entries.lock().unwrap();
        entries.get(key).cloned().ok_or(SecretError::Missing)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        if self.locked {
            return Err(SecretError::Failed("locked".into()));
        }
        let mut entries = self.entries.lock().unwrap();
        entries.insert(key.into(), value.into());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Tells which servers were asked for.
struct Dialled(mpsc::UnboundedSender<(String, DuplexStream)>);

impl Transport for Dialled {
    fn connect(&self, to: Endpoint) -> Connecting {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let _ = self.0.send((to.host, theirs));
        Box::pin(async move { Ok(Box::new(ours) as BoxStream) })
    }
}

#[tokio::test]
async fn another_server_is_connected_to_at_once() {
    let (tx, mut dialled) = mpsc::unbounded_channel();
    let config = Config {
        networks: vec![network("Test")],
        ..Default::default()
    };
    let mut app = App::bare(Engine::with_transport(Arc::new(Dialled(tx))), None, config);
    app.connect("Test").unwrap();
    let (host, first) = soon(dialled.recv()).await.unwrap();
    assert_eq!(host, "irc.example");
    save(&mut app, &form(json!({ "host": "irc.other" })), true).unwrap();
    drop(first);
    let (host, _second) = soon(dialled.recv()).await.unwrap();
    assert_eq!(host, "irc.other");
    assert_eq!(app.networks.len(), 1);
}

#[tokio::test]
async fn another_nick_needs_no_new_connection() {
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    save(&mut r.app, &form(json!({ "nick": "murk2" })), true).unwrap();
    assert_eq!(s.until("NICK").await.unwrap(), "NICK murk2");
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.starts_with("QUIT")), "{sent:?}");
    r.no_connection().await;
}

#[tokio::test]
async fn a_renamed_network_keeps_its_conversations_and_its_connection() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    s.say(":amy!a@h PRIVMSG #a :hello").await;
    r.sync(&mut s).await;
    let changes = json!({ "name": "New", "nick": "murk2" });
    save(&mut r.app, &form(changes), true).unwrap();

    let names: Vec<_> = r.app.networks.iter().map(|(i, n)| (*i, &*n.name)).collect();
    assert_eq!(names, [(id, "New")]);
    let configured = &r.app.config.networks;
    assert_eq!((configured.len(), &*configured[0].name), (1, "New"));
    let a = r.app.find(id, Some("#a")).unwrap();
    assert!(r.texts(a).contains(&"hello"));
    assert_eq!(s.until("NICK").await.unwrap(), "NICK murk2");
    r.no_connection().await;

    // The editor still has the old name when it stays open after an error.
    save(&mut r.app, &form(json!({ "name": "New" })), true).unwrap();
    assert_eq!(r.app.config.networks.len(), 1);
}

#[tokio::test]
async fn a_name_that_is_taken_changes_nothing() {
    let config = Config {
        networks: vec![network("Test"), network("Other")],
        ..Default::default()
    };
    let mut r = Rig::with(config, None);
    let kept = Arc::new(Kept::default());
    r.app.host.secrets = kept.clone();
    let before = r.app.config.networks.clone();
    let changes = json!({ "name": "other", "host": "irc.new", "password": "hunter2" });
    let e = save(&mut r.app, &form(changes), true).unwrap_err();
    assert!(e.contains("other"), "{e}");
    assert!(r.app.config.networks == before);
    assert!(kept.entries.lock().unwrap().is_empty());
    r.no_connection().await;
}

#[tokio::test]
async fn what_cannot_be_stored_does_not_rename() {
    let mut r = Rig::new();
    let changes = json!({ "name": "New", "saslUser": "me" });
    let e = save(&mut r.app, &form(changes), true).unwrap_err();
    assert_eq!(e, "Enter the account password to log in with SASL");
    assert_eq!(r.app.config.networks[0].name, "Test");

    r.app.host.secrets = Arc::new(Kept {
        locked: true,
        ..Default::default()
    });
    let changes = json!({ "name": "New", "password": "hunter2" });
    let e = save(&mut r.app, &form(changes), true).unwrap_err();
    assert!(e.contains("keyring"), "{e}");
    assert_eq!(r.app.config.networks[0].name, "Test");
}

#[tokio::test]
async fn a_channel_put_on_the_list_is_joined_and_one_taken_off_is_not_left() {
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    r.app.config.networks[0].autojoin = vec!["#a".into(), "#c".into()];
    save(&mut r.app, &form(json!({ "autojoin": "#C, b" })), true).unwrap();
    // Whatever is sent first: neither #a is left nor #C joined once more.
    assert_eq!(s.until("").await.unwrap(), "JOIN #b");
    assert!(s.sent().await.is_empty());
    assert_eq!(r.app.config.networks[0].autojoin, ["#C", "#b"]);
}

#[tokio::test]
async fn a_new_password_is_used_at_once() {
    let mut r = Rig::new();
    let kept = Arc::new(Kept::default());
    r.app.host.secrets = kept.clone();
    let (_, mut s) = r.in_channel().await;
    for word in ["first", "second"] {
        let changes = json!({ "password": word, "autojoin": "#b" });
        save(&mut r.app, &form(changes), true).unwrap();
        // The channel is entered on the new connection, not on the way out.
        let mut before = s.until("").await.unwrap();
        if before.starts_with("PONG") {
            before = s.until("").await.unwrap();
        }
        assert!(before.starts_with("QUIT"), "{before}");
        drop(s);
        s = r.open().await;
        let stored = kept.entries.lock().unwrap().get("Test/server").cloned();
        assert_eq!(stored.as_deref(), Some(word));
        s.say(":srv 001 murk :Welcome").await;
        r.pump(|a| {
            let mut all = a.networks.values();
            all.any(|n| n.state == murk_core::ConnState::Connected)
        })
        .await;
        assert_eq!(s.until("JOIN #b").await.unwrap(), "JOIN #b");
        r.sync(&mut s).await;
    }
}

#[tokio::test]
async fn a_new_password_does_not_replace_the_entry_of_another_network() {
    let mut other = network("Other");
    other.password = Some(murk_config::Secret::Keyring {
        keyring: "Test/server".into(),
    });
    let config = Config {
        networks: vec![network("Test"), other],
        ..Default::default()
    };
    let mut r = Rig::with(config, None);
    let kept = Arc::new(Kept::default());
    kept.set("Test/server", "theirs").unwrap();
    r.app.host.secrets = kept.clone();
    save(&mut r.app, &form(json!({ "password": "ours" })), false).unwrap();
    assert_eq!(kept.get("Test/server").unwrap(), "theirs");
    assert_eq!(kept.get("Test/server-2").unwrap(), "ours");
}

#[tokio::test]
async fn one_that_is_not_running_is_started_only_on_request() {
    let mut r = Rig::new();
    save(&mut r.app, &form(json!({ "port": 6698 })), false).unwrap();
    r.no_connection().await;
    save(&mut r.app, &form(json!({ "port": 6699 })), true).unwrap();
    r.accept().await;
    assert_eq!(r.app.config.networks[0].port, 6699);
}

#[tokio::test]
async fn a_login_by_certificate_survives_the_editor() {
    let mut net = network("Test");
    net.sasl = Some(murk_config::SaslConfig::External);
    net.client_cert = Some("me.pem".into());
    let config = Config {
        networks: vec![net],
        ..Default::default()
    };
    let mut app = App::bare(Engine::new(), None, config);
    save(&mut app, &form(json!({ "nick": "other" })), false).unwrap();
    let n = &app.config.networks[0];
    assert_eq!(n.sasl, Some(murk_config::SaslConfig::External));
    assert_eq!(n.client_cert.as_deref(), Some("me.pem"));
}
