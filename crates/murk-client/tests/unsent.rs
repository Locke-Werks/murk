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

/// Until the server has confirmed a message, the log keeps it as one that may have
/// arrived.
async fn confirm(r: &mut Rig, s: &mut Server, line: &str) {
    let kept = |r: &Rig| r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    r.sync(s).await;
    assert!(matches!(&kept(r)[..], [u] if u.held));
    let echo = format!("@label={};msgid=x9 :murk!u@h PRIVMSG #a :-", label(line));
    s.say(&echo).await;
    r.sync(s).await;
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
    assert!(!q.in_doubt);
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
    assert!(q.in_doubt);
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
    let line = s.until("@").await.unwrap();
    assert!(line.ends_with("PRIVMSG #a later"));
    confirm(&mut r, &mut s, &line).await;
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
        assert!(r.app.outbox[0].expired && r.app.outbox[0].in_doubt);
        // Growing old does not settle whether it arrived.
        r.app.options.queue_age = std::time::Duration::ZERO;
        r.app.tick();
        assert!(r.app.outbox[0].in_doubt);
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
        assert!(q.in_doubt);

        let id = q.id;
        r.app.send_queued(id);
        let line = r.until(&mut s, "@").await;
        assert!(line.contains("PRIVMSG #a :too long"), "{line}");
        r.pump(|a| a.outbox.is_empty()).await;
        confirm(&mut r, &mut s, &line).await;
        let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
        assert!(kept.is_empty());
        drop(r);
    }
}

#[tokio::test(start_paused = true)]
async fn a_killed_program_leaves_what_was_on_its_way() {
    let log = Log::new("killed");
    let mut r = Rig::new();
    r.app.store = Some(log.open());
    quiet(&mut r);
    let (_, a, mut s) = in_channel(&mut r).await;
    for i in 0..20 {
        r.app.submit_to(a, &format!("line {i}"));
    }
    // The first is confirmed, the second is written, the others have not all been.
    let first = r.until(&mut s, "@").await;
    r.until(&mut s, "@").await;
    s.say(&format!(
        "@label={};msgid=x0 :murk!u@h PRIVMSG #a :line 0",
        label(&first)
    ))
    .await;
    r.sync(&mut s).await;
    let config = r.app.config.clone();
    drop(r);

    let mut r = Rig::with(config, Some(log.open()));
    quiet(&mut r);
    let (_, _, mut s) = in_channel(&mut r).await;
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
    let back: Vec<String> = r.app.outbox.iter().map(|q| q.text.clone()).collect();
    let expected: Vec<String> = (1..20).map(|i| format!("line {i}")).collect();
    assert_eq!(back, expected);
    assert!(r.app.outbox.iter().all(|q| q.expired && q.in_doubt));
}

#[tokio::test(start_paused = true)]
async fn an_orderly_end_tells_what_was_not_begun() {
    let log = Log::new("orderly");
    let mut r = Rig::new();
    r.app.store = Some(log.open());
    quiet(&mut r);
    // Without confirmations a written message is done.
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept().await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    for i in 0..20 {
        r.app.submit_to(a, &format!("line {i}"));
    }
    let kept = |r: &Rig| r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert_eq!(kept(&r).len(), 20);
    let done = tokio::spawn(r.app.suspend());
    while s.until("").await.is_some() {}
    done.await.unwrap();
    r.drain();
    let left = kept(&r);
    assert!((1..20).contains(&left.len()), "{}", left.len());
    assert!(left.iter().all(|u| !u.held));
    assert_eq!(left.len(), r.app.outbox.len());
}

fn everything_shown(r: &Rig) -> String {
    let lines = r.app.buffers.iter().flat_map(|b| &b.lines);
    lines
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(start_paused = true)]
async fn a_password_for_a_service_is_not_kept_or_repeated() {
    for shows_outbox in [true, false] {
        let log = Log::new(if shows_outbox {
            "service"
        } else {
            "service-lines"
        });
        let mut r = Rig::new();
        r.app.store = Some(log.open());
        quiet(&mut r);
        r.app.options.quiet_outbox = shows_outbox;
        let (_, a, mut s) = in_channel(&mut r).await;
        s.say(":Guard!g@services.example PRIVMSG murk :hello").await;
        s.say(":amy!a@h PRIVMSG murk :hello").await;
        r.sync(&mut s).await;
        // The pace is used up, so all of these have to wait.
        for i in 0..10 {
            r.app.submit_to(a, &format!("line {i}"));
        }
        r.app.submit_to(a, "/msg NickServ IDENTIFY hunter2");
        r.app.submit_to(a, "/msg Q@CServe.example AUTH me hunter2");
        r.app.submit_to(a, "/msg nickserv id hunter2");
        r.app.submit_to(a, "/msg Guard login hunter2");
        r.app.submit_to(a, "/msg amy the password is swordfish");
        r.app.submit_to(a, "/msg ChanServ op #a");
        r.app.submit_to(a, "/quote NICKSERV identify hunter2");
        r.app.tick();
        r.app.tick();
        assert!(!everything_shown(&r).contains("hunter2"));
        let kept = |r: &Rig| {
            let rows = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
            rows.into_iter().map(|u| u.text).collect::<Vec<_>>()
        };
        let texts = kept(&r);
        assert!(!texts.iter().any(|t| t.contains("hunter2")), "{texts:?}");
        for ordinary in ["the password is swordfish", "op #a"] {
            assert!(texts.iter().any(|t| t == ordinary), "{texts:?}");
        }
        cut(&mut r, s).await;
        // What the engine had not begun comes back right after that.
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        r.drain();
        // Typed without a connection it is the same. That also makes a new one.
        r.app.submit_to(a, "/msg NickServ IDENTIFY hunter2 again");
        assert!(!everything_shown(&r).contains("hunter2"));
        assert!(!kept(&r).iter().any(|t| t.contains("hunter2")));
        let private = r.app.outbox.iter().filter(|q| q.private).count();
        assert_eq!(private, if shows_outbox { 5 } else { 0 });
        assert!(r.app.outbox.iter().all(|q| q.expired || !q.private));
        if !shows_outbox {
            let told = everything_shown(&r)
                .matches("has to be typed again")
                .count();
            assert_eq!(told, 5);
        }

        let mut s = r.accept_with(CAPS).await;
        s.say(":murk!u@h JOIN #a").await;
        r.sync(&mut s).await;
        let mut sent = Vec::new();
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            sent.extend(s.sent().await);
        }
        // Nothing had been written, so the others all go out now.
        for ordinary in ["line 0", "line 9", "swordfish", "op #a"] {
            assert!(sent.iter().any(|l| l.contains(ordinary)), "{sent:?}");
        }
        assert!(!sent.iter().any(|l| l.contains("hunter2")), "{sent:?}");
    }
}

#[test]
fn a_draft_with_a_password_is_not_kept() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut r = Rig::new();
        quiet(&mut r);
        let id = r.app.restore("Test").unwrap();
        let a = r.app.buffer_index(id, Some("#a"));
        let ns = r.app.buffer_index(id, Some("NickServ"));
        r.app.set_draft(a, "/msg NickServ identify hunter2");
        r.app.set_draft(ns, "identify hunter2");
        let drafts = |r: &Rig| r.app.store.as_ref().unwrap().drafts("Test").unwrap();
        assert!(drafts(&r).is_empty());
        r.app.set_draft(a, "my password is long");
        assert_eq!(drafts(&r).len(), 1);
    });
}

#[tokio::test(start_paused = true)]
async fn what_certainly_did_not_arrive_is_not_in_doubt() {
    let log = Log::new("certain");
    let mut r = Rig::new();
    r.app.store = Some(log.open());
    quiet(&mut r);
    let (_, a, mut s) = in_channel(&mut r).await;
    r.app.submit_to(a, "refused");
    let line = r.until(&mut s, "@").await;
    s.say(&format!("@label={} :srv 404 murk #a :no", label(&line)))
        .await;
    r.pump(|a| !a.outbox.is_empty()).await;
    cut(&mut r, s).await;
    r.app.submit_to(a, "too old");
    r.app.options.queue_age = std::time::Duration::ZERO;
    r.app.tick();
    let marks = |r: &Rig| {
        let mut all: Vec<_> = r.app.outbox.iter().collect();
        all.sort_by_key(|q| q.time);
        all.iter()
            .map(|q| (q.text.clone(), q.expired, q.in_doubt))
            .collect::<Vec<_>>()
    };
    let expected = [
        ("refused".to_string(), true, false),
        ("too old".to_string(), true, false),
    ];
    assert_eq!(marks(&r), expected);
    let config = r.app.config.clone();
    drop(r);

    let mut r = Rig::with(config, Some(log.open()));
    quiet(&mut r);
    r.app.options.queue_age = std::time::Duration::ZERO;
    let (_, _, mut s) = in_channel(&mut r).await;
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
    assert_eq!(marks(&r), expected);
}

#[tokio::test(start_paused = true)]
async fn a_password_for_a_service_is_not_in_the_log() {
    let log = Log::new("secret");
    let mut r = Rig::new();
    r.app.store = Some(log.open());
    r.app.options.count_missed = true;
    let id = r.app.connect("Test").unwrap();
    let mut s = r
        .accept_with("batch server-time message-tags echo-message draft/chathistory")
        .await;
    let ns = r.app.buffer_index(id, Some("NickServ"));
    r.app.submit_to(ns, "identify hunter2");
    r.app.submit_to(ns, "help");
    // Our own line as the server repeats it, and as it comes from another client.
    s.say("@msgid=m1 :murk!u@h PRIVMSG NickServ :identify hunter2")
        .await;
    s.say("@msgid=m2 :murk!u@h PRIVMSG NickServ :help").await;
    s.say("@msgid=m3 :NickServ!s@services.example NOTICE murk :Your password is accepted")
        .await;
    // Replayed, also what we said under an earlier nick.
    s.say(":srv BATCH +h chathistory NickServ").await;
    for (id, who, text) in [
        ("m1", "murk", "identify hunter2"),
        ("m4", "old", "identify hunter2"),
    ] {
        s.say(&format!(
            "@batch=h;msgid={id};time=2020-01-01T00:00:00.000Z :{who}!u@h PRIVMSG NickServ :{text}"
        ))
        .await;
    }
    s.say(":srv BATCH -h").await;
    s.say(":amy!a@h PRIVMSG murk :my password is swordfish")
        .await;
    r.sync(&mut s).await;
    let alerts = format!("{:?}", r.app.alerts);
    assert!(alerts.contains("swordfish") && !alerts.contains("hunter2"));

    // It stays on the screen.
    assert!(
        r.texts(ns).contains(&"identify hunter2"),
        "{:?}",
        r.texts(ns)
    );
    let store = r.app.store.as_ref().unwrap();
    assert!(store.search("hunter2", None, None, 10).unwrap().is_empty());
    let page = store.page("Test", "NickServ", None, 50).unwrap();
    let texts: Vec<_> = page.iter().map(|l| l.text.as_str()).collect();
    assert!(texts.contains(&murk_client::app::NOT_LOGGED), "{texts:?}");
    assert!(texts.contains(&"help"), "{texts:?}");
    assert!(texts.contains(&"Your password is accepted"), "{texts:?}");
    let amy = store.page("Test", "amy", None, 50).unwrap();
    assert_eq!(amy[0].text, "my password is swordfish");
    drop(r);
    // Nowhere in the files either.
    for file in std::fs::read_dir(log.path().parent().unwrap()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(7).any(|w| w == b"hunter2"));
    }
}

#[tokio::test(start_paused = true)]
async fn what_was_not_begun_before_a_drop_goes_out_by_itself() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, s) = in_channel(&mut r).await;
    // The connection is gone before the engine gets to any of them.
    for text in ["one", "two", "three"] {
        r.app.submit_to(a, text);
    }
    cut(&mut r, s).await;
    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    r.drain();
    let waiting: Vec<_> = r.app.outbox.iter().collect();
    assert_eq!(waiting.len(), 3);
    assert!(waiting.iter().all(|q| !q.expired && !q.in_doubt));

    r.app.reconnect_now(None);
    let mut s = r.accept_with(CAPS).await;
    s.say(":murk!u@h JOIN #a").await;
    for text in ["one", "two", "three"] {
        let line = r.until(&mut s, "@").await;
        assert!(line.ends_with(&format!("PRIVMSG #a {text}")), "{line}");
    }
}
