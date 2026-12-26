//! Editing networks: what is refused, what is stored, and where passwords go.

use murk_client::App;
use murk_config::{Config, Network, NoSecrets, SaslConfig, Secret, SecretError, Secrets};
use murk_core::{ConnState, Engine};
use murk_shared::networks::*;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Keeps entries, notes what is stored and removed, and fails the call it is told to.
#[derive(Default)]
struct Kept {
    entries: Mutex<BTreeMap<String, String>>,
    log: Mutex<Vec<String>>,
    /// Calls still to succeed before one fails.
    left: Mutex<Option<usize>>,
}

impl Kept {
    fn all(&self) -> Vec<(String, String)> {
        self.entries.lock().unwrap().clone().into_iter().collect()
    }

    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().unwrap())
    }

    fn step(&self) -> Result<(), SecretError> {
        let mut left = self.left.lock().unwrap();
        if *left == Some(0) {
            *left = None;
            return Err(SecretError::Failed("locked".into()));
        }
        *left = left.map(|n| n - 1);
        Ok(())
    }
}

impl Secrets for Kept {
    fn get(&self, key: &str) -> Result<String, SecretError> {
        self.step()?;
        let entries = self.entries.lock().unwrap();
        entries.get(key).cloned().ok_or(SecretError::Missing)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.step()?;
        self.log.lock().unwrap().push(format!("set {key}"));
        let mut entries = self.entries.lock().unwrap();
        entries.insert(key.into(), value.into());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), SecretError> {
        self.step()?;
        self.log.lock().unwrap().push(format!("remove {key}"));
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

fn new(name: &str) -> Form {
    Form {
        name: name.into(),
        host: "irc.example".into(),
        ..Default::default()
    }
}

fn plain(user: &str, password: Password) -> Login {
    Login::Plain {
        user: user.into(),
        password,
    }
}

fn pw(s: &str) -> Password {
    Password::Set(s.into())
}

fn keyed(key: &str) -> Secret {
    Secret::Keyring {
        keyring: key.into(),
    }
}

/// "Net" with both passwords stored.
fn saved() -> (Config, Kept) {
    let (mut c, kept) = (Config::empty(), Kept::default());
    let f = Form {
        password: pw("one"),
        login: plain("me", pw("two")),
        ..new("Net")
    };
    save(&mut c, &kept, f).unwrap();
    kept.log();
    (c, kept)
}

fn edit(c: &Config) -> Form {
    form(c, "net").unwrap()
}

/// What stops the form from being saved, by field.
fn errors(c: &Config, f: &Form) -> Vec<&'static str> {
    let found = check(c, f).into_iter().filter(|p| !p.warning);
    found.map(|p| p.field).collect()
}

fn warnings(c: &Config, f: &Form) -> Vec<&'static str> {
    let found = check(c, f).into_iter().filter(|p| p.warning);
    found.map(|p| p.field).collect()
}

#[test]
fn a_new_network_is_stored_as_the_desktop_did() {
    let (mut c, kept) = (Config::empty(), Kept::default());
    let f = Form {
        original: Some(String::new()),
        name: " Net ".into(),
        host: " irc.example ".into(),
        autojoin: vec!["rust, #a  &b".into()],
        password: pw(" one "),
        login: plain(" me ", pw("two")),
        pin: Some("AB:".repeat(31) + "AB"),
        ..Default::default()
    };
    let s = save(&mut c, &kept, f).unwrap();
    assert!(s.created && s.renamed_from.is_none() && s.old_keys.is_empty());
    let want = Network {
        name: "Net".into(),
        host: "irc.example".into(),
        autojoin: vec!["#rust".into(), "#a".into(), "&b".into()],
        password: Some(keyed("Net/server")),
        sasl: Some(SaslConfig::Plain {
            username: "me".into(),
            password: keyed("Net/sasl"),
        }),
        pin: Some("ab".repeat(32)),
        ..Default::default()
    };
    assert_eq!(c.networks, [want]);
    let all = [("Net/sasl", "two"), ("Net/server", "one")];
    assert_eq!(kept.all(), all.map(|(k, v)| (k.into(), v.into())));
}

#[test]
fn channels_read_from_text_and_what_is_missing_has_a_default() {
    use serde::de::value::{Error, MapDeserializer};
    let given = [("autojoin", "#a rust"), ("name", "Net")];
    let f = Form::deserialize(MapDeserializer::<_, Error>::new(given.into_iter())).unwrap();
    let want = Form {
        name: "Net".into(),
        autojoin: vec!["#a rust".into()],
        ..Default::default()
    };
    assert_eq!(f, want);
}

#[test]
fn a_form_never_shows_a_password() {
    let (mut c, _) = saved();
    c.networks[0].password = Some(Secret::Inline("hunter2".into()));
    let f = edit(&c);
    assert!(f.has_password && f.has_login_password);
    assert_eq!(f.password, Password::Keep);
    assert_eq!(f.login, plain("me", Password::Keep));
    let f = Form {
        password: pw("hunter2"),
        login: plain("me", pw("hunter2")),
        perform: vec!["PRIVMSG NickServ :IDENTIFY hunter2".into()],
        ..f
    };
    assert!(!format!("{f:?}").contains("hunter2"));
}

#[test]
fn editing_other_fields_keeps_passwords_and_what_the_form_lacks() {
    let (mut c, kept) = saved();
    c.networks[0].tls_insecure = true;
    c.networks[0].autojoin = vec!["+plus".into(), "#key secret".into()];
    let before = c.networks[0].clone();
    let mut f = edit(&c);
    f.nick = "other".into();
    // Left empty in an editor.
    f.password = pw("");
    f.login = plain("you", pw(""));
    let s = save(&mut c, &kept, f).unwrap();
    assert!(!s.created && s.renamed_from.is_none());
    let want = Network {
        nick: Some("other".into()),
        sasl: Some(SaslConfig::Plain {
            username: "you".into(),
            password: keyed("Net/sasl"),
        }),
        ..before
    };
    assert_eq!(c.networks, [want]);
    assert!(kept.log().is_empty());

    c.networks[0].sasl = Some(SaslConfig::External);
    c.networks[0].client_cert = Some("mine".into());
    let mut f = edit(&c);
    f.realname = "Me".into();
    save(&mut c, &kept, f).unwrap();
    assert_eq!(c.networks[0].sasl, Some(SaslConfig::External));
    assert_eq!(c.networks[0].client_cert.as_deref(), Some("mine"));
}

#[test]
fn a_cleared_password_is_deleted_unless_it_is_shared() {
    let (mut c, kept) = saved();
    c.networks.push(Network {
        name: "Other".into(),
        password: Some(keyed("Net/server")),
        ..Default::default()
    });
    let mut f = edit(&c);
    f.password = Password::Clear;
    f.login = Login::None;
    save(&mut c, &kept, f).unwrap();
    assert_eq!(
        (&c.networks[0].password, &c.networks[0].sasl),
        (&None, &None)
    );
    assert_eq!(kept.log(), ["remove Net/sasl"]);

    // The key is still the other's, so a new password does not go there.
    let mut f = edit(&c);
    f.password = pw("new");
    save(&mut c, &kept, f).unwrap();
    assert_eq!(c.networks[0].password, Some(keyed("Net/server-2")));
    assert_eq!(kept.get("Net/server").unwrap(), "one");

    // What cannot be deleted is said, and the rest is done.
    let mut f = edit(&c);
    f.password = Password::Clear;
    *kept.left.lock().unwrap() = Some(0);
    let s = save(&mut c, &kept, f).unwrap();
    let want = "Could not delete the password Net/server-2 from the keyring: locked";
    assert_eq!(s.warning.as_deref(), Some(want));
    assert_eq!(c.networks[0].password, None);
}

#[test]
fn a_rename_leaves_the_old_entries_for_later() {
    let (mut c, kept) = saved();
    c.networks.push(Network {
        name: "Other".into(),
        password: Some(keyed("Net/server")),
        ..Default::default()
    });
    let mut f = edit(&c);
    f.name = "New".into();
    f.login = plain("me", pw("three"));
    let s = save(&mut c, &kept, f).unwrap();
    assert_eq!((s.name.as_str(), s.created), ("New", false));
    assert_eq!(s.renamed_from.as_deref(), Some("Net"));
    // The other network still uses Net/server.
    assert_eq!(s.old_keys, ["Net/sasl"]);
    assert_eq!(kept.log(), ["set New/server", "set New/sasl"]);
    let cfg = c.engine_config(&c.networks[0], &kept).unwrap();
    assert_eq!(cfg.password.as_deref(), Some("one"));
    assert_eq!(kept.get("New/sasl").unwrap(), "three");

    // Where case does not matter, both names mean the same entry.
    let (mut c, kept) = saved();
    let mut f = edit(&c);
    f.name = "NET".into();
    let s = save(&mut c, &kept, f).unwrap();
    assert_eq!(s.renamed_from.as_deref(), Some("Net"));
    assert!(s.old_keys.is_empty() && kept.log().is_empty());
}

#[test]
fn a_failure_at_any_step_changes_nothing() {
    let new_passwords = |f: &mut Form| {
        f.password = pw("new one");
        f.login = plain("me", pw("new two"));
    };
    let rename = |f: &mut Form| f.name = "New".into();
    let both = |f: &mut Form| {
        f.name = "New".into();
        f.login = plain("me", pw("new two"));
    };
    // With the number of keyring calls each one makes.
    type Change = fn(&mut Form);
    let cases: [(Change, usize); 3] = [(new_passwords, 4), (rename, 6), (both, 5)];
    for (change, steps) in cases {
        for step in 0..steps {
            let (mut c, kept) = saved();
            let (config, entries) = (c.clone(), kept.all());
            let mut f = edit(&c);
            change(&mut f);
            *kept.left.lock().unwrap() = Some(step);
            let e = save(&mut c, &kept, f).unwrap_err();
            assert_eq!(
                e[0].text,
                "Could not save the password to the system keyring: keyring: locked"
            );
            assert_eq!((c, kept.all()), (config, entries), "step {step}");
        }
    }
}

#[test]
fn what_cannot_work_is_refused() {
    let (mut c, _) = saved();
    c.networks.push(Network {
        name: "Other".into(),
        ..Default::default()
    });
    assert!(check(&c, &new("Third")).is_empty());
    assert!(check(&c, &edit(&c)).is_empty());

    let empty = check(&c, &Form::default());
    let text = "A network needs a name and a server address";
    assert!(empty.len() == 2 && empty.iter().all(|p| p.text == text));

    type Change = fn(&mut Form);
    let cases: [(&str, Change); 22] = [
        ("name", |f| f.name = "OTHER".into()),
        ("name", |f| f.name = "a/b".into()),
        ("name", |f| f.name = "a\nb".into()),
        ("host", |f| f.host = "irc.example net".into()),
        ("host", |f| f.host = "ircs://irc.example".into()),
        ("host", |f| f.host = "irc.example:6697".into()),
        ("port", |f| f.port = 0),
        ("nick", |f| f.nick = "1up".into()),
        ("nick", |f| f.nick = "a b".into()),
        ("nick", |f| f.nick = "a!b".into()),
        ("altNicks", |f| f.alt_nicks = vec!["ok".into(), "-x".into()]),
        ("username", |f| f.username = "a\nb".into()),
        ("realname", |f| f.realname = "a\rb".into()),
        ("autojoin", |f| f.autojoin = vec!["#a\n#b".into()]),
        ("perform", |f| f.perform = vec!["AWAY\nQUIT".into()]),
        ("password", |f| f.password = pw("a\nb")),
        ("clientCert", |f| f.client_cert = Some("a\nb".into())),
        ("login", |f| f.login = plain("", pw("x"))),
        ("login", |f| f.login = plain("me", Password::Keep)),
        ("login", |f| f.login = plain("me", Password::Clear)),
        ("login", |f| f.login = plain("me", pw("a\nb"))),
        ("pin", |f| f.pin = Some("abcd".into())),
    ];
    for (i, (field, change)) in cases.into_iter().enumerate() {
        let mut f = new("Third");
        change(&mut f);
        assert_eq!(errors(&c, &f), [field], "case {i}");
        let before = c.clone();
        assert!(save(&mut c, &NoSecrets, f).is_err());
        assert_eq!(c, before);
    }
    let f = Form {
        login: plain("me", Password::Keep),
        ..new("Third")
    };
    let text = "Enter the account password to log in with SASL";
    assert_eq!(check(&c, &f)[0].text, text);
    for nick in ["[a]-1", "_x", "Jörg"] {
        let f = Form {
            nick: nick.into(),
            ..new("Third")
        };
        assert!(check(&c, &f).is_empty(), "{nick}");
    }
}

#[test]
fn what_is_unwise_is_said_and_saved() {
    let (mut c, kept) = saved();
    let mut f = edit(&c);
    f.tls = false;
    assert_eq!(warnings(&c, &f), ["tls"]);
    f.password = Password::Clear;
    f.login = Login::External;
    assert_eq!(warnings(&c, &f), ["login"]);
    save(&mut c, &kept, f.clone()).unwrap();
    f.client_cert = Some("mine".into());
    assert!(check(&c, &f).is_empty());
}

#[tokio::test]
async fn the_list_has_configured_and_ad_hoc_networks() {
    let (mut c, _) = saved();
    c.identity.nick = "murk".into();
    c.networks.push(Network {
        name: "Later".into(),
        nick: Some("late".into()),
        autoconnect: false,
        ..Default::default()
    });
    assert_eq!(autoconnect(&c), ["Net"]);
    let mut app = App::bare(Engine::new(), None, c);
    for (id, name, state) in [
        (2, "irc.adhoc.example", ConnState::Registering),
        (1, "Net", ConnState::Connected),
    ] {
        let net = murk_client::Network {
            name: name.into(),
            state,
            nick: "me".into(),
            detail: (id == 2).then(|| "why".into()),
        };
        app.networks.insert(id, net);
    }
    for (name, joined, unread) in [("#a", true, 2), ("#left", false, 1), ("bob", false, 4)] {
        let i = app.buffer_index(1, Some(name));
        app.buffers[i].joined = joined;
        app.buffers[i].unread = unread;
    }
    let l = list(&app);
    let names: Vec<_> = l.iter().map(|i| (i.name.as_str(), i.state)).collect();
    assert_eq!(
        names,
        [
            ("Net", "connected"),
            ("Later", "disconnected"),
            ("irc.adhoc.example", "connecting")
        ]
    );
    assert_eq!((l[0].channels.join(" "), l[0].unread), ("#a".into(), 7));
    assert!(l[0].saved_login && l[0].autoconnect && !l[0].ad_hoc);
    assert_eq!((l[1].nick.as_str(), l[1].id), ("late", None));
    assert!(!l[1].saved_login && !l[1].autoconnect);
    assert!(l[2].ad_hoc && l[2].port.is_none());
    assert_eq!(l[2].detail.as_deref(), Some("why"));
}

#[test]
fn presets_fill_a_form_that_can_be_saved() {
    assert_eq!(PRESETS.len(), 8);
    let mut c = Config::empty();
    for p in PRESETS {
        let f = Form {
            name: p.name.into(),
            host: p.host.into(),
            port: p.port,
            tls: p.tls,
            ..Default::default()
        };
        save(&mut c, &NoSecrets, f).unwrap();
    }
    assert_eq!(c.networks[0], {
        let mut libera = Config::starter().networks.remove(0);
        libera.autoconnect = true;
        libera
    });
}
