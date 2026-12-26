//! Messages that wait, are refused or get lost, and networks brought back or renamed.

mod rig;
use murk_client::{App, Delivery};
use murk_config::{Config, SaslConfig, Secret, SecretError, Secrets};
use murk_core::{ConnState, NetworkId, Reason};
use murk_store::Store;
use rig::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const CAPS: &str = "batch echo-message labeled-response message-tags server-time";

fn quiet(r: &mut Rig) {
    r.app.options.quiet_outbox = true;
    r.app.options.keep_unsent = true;
    r.app.rejoin = true;
}

/// Connected and in #a.
async fn in_channel(r: &mut Rig) -> (NetworkId, usize, Server) {
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    s.say(":murk!u@h JOIN #a").await;
    r.pump(|a| a.find(id, Some("#a")).is_some_and(|i| a.buffers[i].joined))
        .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    (id, a, s)
}

async fn cut(r: &mut Rig, s: Server) {
    drop(s);
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == ConnState::Disconnected)
    })
    .await;
}

/// The label of a line, to answer it.
fn label(line: &str) -> &str {
    let tags = line.strip_prefix('@').unwrap().split(' ').next().unwrap();
    tags.split(';')
        .find_map(|t| t.strip_prefix("label="))
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn the_server_says_what_became_of_a_message() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, mut s) = in_channel(&mut r).await;
    let one = r.app.send_tracked(a, "one").unwrap();
    let two = r.app.send_tracked(a, "two").unwrap();
    let (l1, l2) = (s.until("@").await.unwrap(), s.until("@").await.unwrap());
    assert!(l1.ends_with("PRIVMSG #a one"), "{l1}");
    r.pump(|a| a.delivery(two) == Some(Delivery::Sent)).await;
    assert_eq!(r.app.delivery(one), Some(Delivery::Sent));

    s.say(&format!(
        "@label={};msgid=x1 :murk!u@h PRIVMSG #a :one",
        label(&l1)
    ))
    .await;
    s.say(&format!(
        "@label={} :srv 404 murk #a :Cannot send to channel (+m)",
        label(&l2)
    ))
    .await;
    r.pump(|a| !a.outbox.is_empty()).await;
    let msgid = Some("x1".to_string());
    assert_eq!(r.app.delivery(one), Some(Delivery::Confirmed { msgid }));
    let q = r.app.outbox[0].clone();
    assert_eq!((q.id, q.text.as_str(), q.expired), (two, "two", true));
    let why = q.refused.unwrap();
    assert_eq!(why.reason, Reason::NotAllowed);
    assert_eq!(why.text, "Cannot send to channel (+m)");

    // Changed, it still waits to be sent by hand.
    assert!(r.app.edit_queued(two, "three"));
    assert_eq!(r.app.outbox.len(), 1);
    r.app.send_queued(two);
    assert!(s.until("@").await.unwrap().ends_with("PRIVMSG #a three"));
    r.pump(|a| a.delivery(two) == Some(Delivery::Sent)).await;

    // The connection ends before the server said anything: that is not known.
    cut(&mut r, s).await;
    let q = &r.app.outbox[0];
    assert_eq!((q.id, q.expired, &q.refused), (two, true, &None));
}

#[tokio::test(start_paused = true)]
async fn a_message_waits_for_the_channel_and_says_why() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, s) = in_channel(&mut r).await;
    cut(&mut r, s).await;
    let shown = r.app.buffers[a].lines.len();
    r.app.submit_to(a, "hello");
    assert_eq!(r.app.buffers[a].lines.len(), shown, "a line was written");
    let q = r.app.outbox[0].id;
    r.app.edit_queued(q, "hello there");
    r.app.set_draft(a, "half a thou");

    // Typing has asked for a new connection already.
    let mut s = r.accept_with(CAPS).await;
    s.until("JOIN #a").await.unwrap();
    s.say(":srv 475 murk #a :Cannot join channel (+k)").await;
    r.pump(|p| p.buffers[a].refusal.is_some()).await;
    let why = r.app.outbox[0].refused.as_ref().unwrap();
    assert_eq!(why.reason, Reason::Key);
    assert_eq!(r.app.refused_joins[0].1, "#a");
    // Typed while still outside: it waits, too.
    r.app.submit_to(a, "second");
    assert_eq!(r.app.outbox.len(), 2);

    r.app.rejoin(a, Some("sesame".into()));
    assert_eq!(s.until("JOIN").await.unwrap(), "JOIN #a sesame");
    s.say(":murk!u@h JOIN #a").await;
    r.pump(|p| p.outbox.is_empty()).await;
    assert!(s.until("@").await.unwrap().ends_with(":hello there"));
    assert!(s.until("@").await.unwrap().ends_with("second"));
    assert_eq!(r.app.buffers[a].refusal, None);
    assert_eq!(r.app.buffers[a].draft, "half a thou");
}

#[tokio::test(start_paused = true)]
async fn waiting_messages_and_views_outlive_the_program() {
    let mut r = Rig::new();
    quiet(&mut r);
    r.app.options.open_views = true;
    let (_, a, mut s) = in_channel(&mut r).await;
    s.say("@msgid=q :bob!b@h PRIVMSG #a :murk: hi").await;
    s.say(":murk!u@h JOIN #b").await;
    s.say(":murk!u@h PART #b").await;
    r.pump(|p| p.find(1, Some("#b")).is_some_and(|i| !p.buffers[i].joined))
        .await;
    let b = r.app.find(1, Some("#b")).unwrap();
    r.app.submit_to(b, "/close");
    let a = r.app.find(1, Some("#a")).unwrap_or(a);
    cut(&mut r, s).await;
    r.app.submit_to(a, "later");
    r.app.set_draft(a, "half");

    let store = r.app.store.take();
    let mut r = Rig::with(r.app.config.clone(), store);
    quiet(&mut r);
    r.app.options.open_views = true;
    r.app.options.count_missed = true;
    let id = r.app.restore("Test").unwrap();
    r.no_connection().await;
    let names: Vec<_> = r.app.buffers.iter().map(|b| b.name.as_deref()).collect();
    assert_eq!(names, [None, Some("#a")]);
    let b = &r.app.buffers[1];
    assert_eq!((b.unread, b.mentions, b.draft.as_str()), (1, 1, "half"));
    assert_eq!(r.app.outbox[0].text, "later");
    assert_eq!(r.app.networks[&id].state, ConnState::Disconnected);

    assert_eq!(r.app.connect("Test").unwrap(), id);
    let mut s = r.accept_with(CAPS).await;
    s.say(":murk!u@h JOIN #a").await;
    r.pump(|p| p.outbox.is_empty()).await;
    assert!(s.until("@").await.unwrap().ends_with("PRIVMSG #a later"));
    let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert!(kept.is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_our_own_invitations_are_kept() {
    let mut r = Rig::new();
    let (_, _, mut s) = in_channel(&mut r).await;
    s.say(":bob!b@h INVITE amy #x").await;
    s.say(":bob!b@h INVITE murk #y").await;
    r.pump(|a| !a.invites.is_empty()).await;
    assert_eq!(r.app.invites.len(), 1);
    assert_eq!(r.app.invites[0].channel, "#y");
}

/// Fails at the n-th change, counted from `arm`.
#[derive(Default)]
struct Vault {
    kept: Mutex<BTreeMap<String, String>>,
    fail_in: Mutex<Option<u32>>,
}

impl Vault {
    fn change(&self) -> Result<(), SecretError> {
        let mut f = self.fail_in.lock().unwrap();
        match f.as_mut() {
            Some(0) => {
                *f = None;
                Err(SecretError::Failed("locked".into()))
            }
            Some(n) => {
                *n -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl Secrets for Vault {
    fn get(&self, key: &str) -> Result<String, SecretError> {
        let kept = self.kept.lock().unwrap();
        kept.get(key).cloned().ok_or(SecretError::Missing)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.change()?;
        self.kept.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.change()?;
        self.kept.lock().unwrap().remove(key);
        Ok(())
    }
}

fn with_passwords() -> (Rig, Arc<Vault>) {
    let vault = Arc::new(Vault::default());
    let mut net = network("Test");
    let keep = |k: &str, v: &str| Secret::store(vault.as_ref(), k, v).unwrap();
    net.password = Some(keep("Test/server", "one"));
    net.sasl = Some(SaslConfig::Plain {
        username: "murk".into(),
        password: keep("Test/sasl", "two"),
    });
    let mut config = Config {
        networks: vec![net, network("Taken")],
        ..Default::default()
    };
    config.ui.muted = vec!["Test/#a".into()];
    let mut r = Rig::with(config, Some(Store::in_memory().unwrap()));
    r.app.host.secrets = vault.clone();
    (r, vault)
}

fn passwords(app: &App, name: &str) -> (String, String) {
    let net = app.config.network(name).unwrap();
    let secrets = app.host.secrets.as_ref();
    let Some(SaslConfig::Plain { password, .. }) = &net.sasl else {
        panic!("no login");
    };
    (
        net.password.as_ref().unwrap().resolve(secrets).unwrap(),
        password.resolve(secrets).unwrap(),
    )
}

#[tokio::test(start_paused = true)]
async fn a_rename_takes_everything_along() {
    let (mut r, vault) = with_passwords();
    let id = r.app.restore("Test").unwrap();
    let store = r.app.store.as_ref().unwrap();
    store.set_draft("Test", "#a", "half").unwrap();
    assert!(r.app.rename_network("Test", "Taken").is_err());

    r.app.rename_network("Test", "New").unwrap();
    assert_eq!(passwords(&r.app, "New"), ("one".into(), "two".into()));
    let keys: Vec<String> = vault.kept.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["New/sasl", "New/server"]);
    assert_eq!(r.app.networks[&id].name, "New");
    assert_eq!(r.app.config.ui.muted, ["New/#a"]);
    let store = r.app.store.as_ref().unwrap();
    assert_eq!(store.drafts("New").unwrap().len(), 1);
    assert_eq!(r.app.connect("New").unwrap(), id);
}

#[tokio::test(start_paused = true)]
async fn a_rename_that_fails_changes_nothing() {
    // Two copies, then two removals.
    for step in 0..4 {
        let (mut r, vault) = with_passwords();
        r.app.restore("Test").unwrap();
        let store = r.app.store.as_ref().unwrap();
        store.set_draft("Test", "#a", "half").unwrap();
        let config = r.app.config.clone();
        *vault.fail_in.lock().unwrap() = Some(step);
        assert!(r.app.rename_network("Test", "New").is_err(), "step {step}");
        assert_eq!(r.app.config, config, "step {step}");
        assert_eq!(
            passwords(&r.app, "Test"),
            ("one".into(), "two".into()),
            "step {step}"
        );
        assert_eq!(vault.kept.lock().unwrap().len(), 2, "step {step}");
        let store = r.app.store.as_ref().unwrap();
        assert_eq!(store.drafts("Test").unwrap().len(), 1, "step {step}");
    }

    // The log already knows the new name.
    let (mut r, vault) = with_passwords();
    let store = r.app.store.as_ref().unwrap();
    store.set_draft("New", "#a", "theirs").unwrap();
    assert!(r.app.rename_network("Test", "New").is_err());
    assert_eq!(passwords(&r.app, "Test"), ("one".into(), "two".into()));
    assert_eq!(vault.kept.lock().unwrap().len(), 2);

    // The settings cannot be written.
    let (mut r, vault) = with_passwords();
    r.app.config_path = Some(std::env::temp_dir().join("murk-no-such/\0/config.toml"));
    assert!(r.app.rename_network("Test", "New").is_err());
    assert_eq!(passwords(&r.app, "Test"), ("one".into(), "two".into()));
    assert_eq!(vault.kept.lock().unwrap().len(), 2);
}

/// A log on disk, gone with this.
struct Log(std::path::PathBuf);

impl Log {
    fn new(name: &str) -> Log {
        let dir = std::env::temp_dir().join(format!("murk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Log(dir)
    }

    fn open(&self) -> Store {
        Store::open(self.path()).unwrap()
    }

    fn path(&self) -> std::path::PathBuf {
        self.0.join("murk.db")
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(start_paused = true)]
async fn what_may_have_arrived_is_not_sent_again_by_the_next_start() {
    // As it is written now, and as it was before the log could say so.
    for earlier in [false, true] {
        let log = Log::new(if earlier { "earlier" } else { "held" });
        let mut r = Rig::new();
        r.app.store = Some(log.open());
        quiet(&mut r);
        r.room(64);
        let (_, a, s) = in_channel(&mut r).await;
        let text = "too long for what the connection takes at once ".repeat(4);
        r.app.submit_to(a, text.trim());
        // The server reads no further, so the writer stops within the line.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        cut(&mut r, s).await;
        assert!(r.app.outbox[0].expired);
        let config = r.app.config.clone();
        drop(r);

        if earlier {
            let db = rusqlite::Connection::open(log.path()).unwrap();
            db.execute_batch("ALTER TABLE unsent DROP COLUMN held; PRAGMA user_version = 2;")
                .unwrap();
        }

        let mut r = Rig::with(config, Some(log.open()));
        quiet(&mut r);
        let (_, _, mut s) = in_channel(&mut r).await;
        let sent = s.sent().await;
        assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
        let [q] = &r.app.outbox[..] else {
            panic!("{:?}", r.app.outbox)
        };
        assert_eq!((q.text.as_str(), q.expired), (text.trim(), true));

        let id = q.id;
        r.app.send_queued(id);
        let line = r.until(&mut s, "@").await;
        assert!(line.contains("PRIVMSG #a :too long"), "{line}");
        r.pump(|a| a.outbox.is_empty()).await;
        let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
        assert!(kept.is_empty());
        drop(r);
    }
}
