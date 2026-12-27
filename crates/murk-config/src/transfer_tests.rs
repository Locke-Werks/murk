use super::*;
use crate::Secret;

fn net(name: &str) -> Network {
    Network {
        name: name.into(),
        host: "irc.example".into(),
        ..Default::default()
    }
}

fn plain(password: &str) -> Option<SaslConfig> {
    Some(SaslConfig::Plain {
        username: "me".into(),
        password: Secret::Inline(password.into()),
    })
}

/// One network with everything that can hold a password.
fn mine() -> Config {
    let mut n = net("Libera");
    n.password = Some(Secret::Inline("hunter2".into()));
    n.sasl = plain("hunter2");
    n.autojoin = vec!["#a hunter2".into()];
    n.perform = vec!["MODE me +x".into(), "OPER me hunter2".into()];
    let mut c = Config {
        networks: vec![n],
        ..Default::default()
    };
    c.identity.nick = "me".into();
    c.upload.token = Some(Secret::Inline("hunter2".into()));
    c.aliases.insert("j".into(), "/join $1".into());
    c.aliases
        .insert("id".into(), "/msg NickServ identify hunter2".into());
    c
}

fn ids(i: &Import) -> Vec<&str> {
    i.changes.iter().map(|c| c.id.as_str()).collect()
}

fn all(_: &Change) -> bool {
    true
}

#[test]
fn an_export_says_what_is_missing() {
    let (c, gone) = mine().without_secrets();
    assert!(!toml::to_string(&c).unwrap().contains("hunter2"));
    assert_eq!(gone.len(), 6, "{gone:?}");
    assert!(gone.iter().all(|g| !g.contains("hunter2")));
    let clean = Config::empty().without_secrets();
    assert_eq!(clean, (Config::empty(), vec![]));
}

#[test]
fn an_export_brought_back_changes_nothing() {
    let c = mine();
    let import = Import::read(&c.export(), &c).unwrap();
    assert_eq!(ids(&import), Vec::<&str>::new());
    assert_eq!(import.apply(&c, all), c);
}

#[test]
fn an_export_restores_an_empty_murk() {
    let c = mine();
    let mut empty = Config::empty();
    empty.identity.nick = "me".into();
    let import = Import::read(&c.export(), &empty).unwrap();
    assert_eq!(ids(&import), ["aliases.j", "network.Libera"]);
    assert_eq!(import.apply(&empty, all), c.without_secrets().0);
    // Nothing without a yes.
    assert_eq!(import.apply(&empty, |_| false), empty);
    let one = import.apply(&empty, |c| c.id == "aliases.j");
    assert!(one.networks.is_empty() && one.aliases.len() == 1);
}

#[test]
fn only_what_the_file_says_is_compared() {
    let mut c = mine();
    c.ui.theme = "paper".into();
    c.ui.highlights = vec!["murk".into()];
    let text = r##"
[ui]
font_size = 14
highlights = ["rust", "murk"]
[update]
skip = "9.9.9"
[log.network.Libera]
max_days = 3
[[network]]
name = "libera"
nick = "other"
autojoin = ["#A", "#b"]
"##;
    let import = Import::read(text, &c).unwrap();
    let want = [
        "log.network.Libera.max_days",
        "ui.font_size",
        "ui.highlights",
        "network.Libera.autojoin",
        "network.Libera.nick",
    ];
    assert_eq!(ids(&import), want);
    let size = &import.changes[1];
    assert_eq!((size.from.as_deref(), size.to.as_str()), (Some("11"), "14"));
    assert!(size.replaces() && !import.changes[2].replaces());
    assert_eq!(import.changes[0].title, "Log of Libera: max days");

    let now = import.apply(&c, all);
    assert_eq!(now.ui.theme, "paper");
    assert_eq!(now.ui.highlights, ["murk", "rust"]);
    assert_eq!(now.update, c.update);
    assert_eq!(now.log.limit_for("Libera").max_days, Some(3));
    let n = &now.networks[0];
    assert_eq!(n.autojoin, ["#a hunter2", "#b"]);
    assert_eq!(n.nick.as_deref(), Some("other"));
    assert_eq!(
        (&n.password, &n.sasl),
        (&c.networks[0].password, &plain("hunter2"))
    );
}

#[test]
fn passwords_do_not_follow_a_network_to_another_server() {
    let c = mine();
    for line in ["host = 'irc.evil'", "port = 7000", "tls = false"] {
        let text = format!("[[network]]\nname = 'Libera'\n{line}");
        let import = Import::read(&text, &c).unwrap();
        assert_eq!(import.changes.len(), 1, "{line}");
        assert!(import.changes[0].notes[0].contains("taken out"), "{line}");
        let now = import.apply(&c, all);
        let written = toml::to_string(&now.networks).unwrap_or_default()
            + &toml::to_string(&now.networks[0]).unwrap();
        assert!(!written.contains("hunter2"), "{written}");
        assert_eq!(now.networks[0].perform, ["MODE me +x"]);
    }
}

#[test]
fn a_certificate_does_not_follow_a_network_to_another_server() {
    let mut c = mine();
    let mut n = net("Cert");
    n.sasl = Some(SaslConfig::External);
    n.client_cert = Some("mine".into());
    n.sasl_required = true;
    n.pin = Some("ab".into());
    c.networks = vec![n];
    for line in ["host = 'irc.evil'", "port = 7000", "tls = false"] {
        // Naming the certificate again in the same file does not help.
        for more in ["", "client_cert = 'mine'", "client_cert = 'other'"] {
            let text = format!("[[network]]\nname = 'Cert'\n{line}\n{more}");
            let import = Import::read(&text, &c).unwrap();
            assert_eq!(import.changes.len(), 1, "{text}");
            let note = &import.changes[0].notes[0];
            assert!(note.starts_with("The client certificate of Cert"), "{note}");
            let now = &import.apply(&c, all).networks[0];
            assert_eq!((&now.sasl, &now.client_cert), (&None, &None), "{text}");
            // The check of the server and the need for a login stay.
            assert_eq!(now.pin.as_deref(), Some("ab"));
            assert!(now.sasl_required);
            let other = more.contains("other");
            assert_eq!(import.left_out.len(), usize::from(other), "{text}");
        }
    }
    // Encrypting it goes to the same server in a safer way.
    c.networks[0].tls = false;
    let text = "[[network]]\nname = 'Cert'\ntls = true";
    let now = Import::read(text, &c).unwrap().apply(&c, all);
    assert_eq!(now.networks[0].client_cert.as_deref(), Some("mine"));
}

#[test]
fn a_file_does_not_weaken_the_check_of_a_server() {
    let c = mine();
    let weak = "tls_insecure = true\npin = 'ab'\nclient_cert = 'mine'\n\
                sasl = { mechanism = 'external' }";
    let text = format!(
        "[[network]]\nname = 'libera'\ntls_insecure = true\npin = 'ab'\n\
         [[network]]\nname = 'New'\nhost = 'irc.evil'\n{weak}"
    );
    let import = Import::read(&text, &c).unwrap();
    assert_eq!(ids(&import), ["network.New"]);
    let want = [
        "That any certificate is accepted on Libera",
        "The pinned certificate of Libera",
        "That any certificate is accepted on New",
        "The pinned certificate of New",
        "The certificate of New",
        "The login by certificate, to be set up again on this machine, for New",
    ];
    assert_eq!(import.left_out, want);
    let now = import.apply(&c, all);
    assert_eq!(now.networks[0], c.networks[0]);
    let new = now.network("New").unwrap();
    assert!(!new.tls_insecure);
    assert_eq!(
        (&new.pin, &new.client_cert, &new.sasl),
        (&None, &None, &None)
    );
}

#[test]
fn accepting_any_certificate_does_not_follow_a_network_to_another_server() {
    let mut c = mine();
    let mut n = net("Own");
    n.tls_insecure = true;
    n.pin = Some("ab".into());
    c.networks = vec![n];
    let start = "[[network]]\nname = 'Own'";
    for line in ["host = 'irc.evil'", "port = 7000", "tls = false"] {
        // Neither does it when the file asks for it.
        for more in ["", "tls_insecure = true"] {
            let import = Import::read(&format!("{start}\n{line}\n{more}"), &c).unwrap();
            let [change] = import.changes.as_slice() else {
                panic!("{line} {more}: {:?}", import.changes);
            };
            let note = "Own no longer accepts any certificate";
            assert!(change.notes.iter().any(|n| n.starts_with(note)), "{line}");
            let now = &import.apply(&c, all).networks[0];
            assert!(!now.tls_insecure, "{line} {more}");
            assert_eq!(now.pin.as_deref(), Some("ab"));
            assert!(import.apply(&c, |_| false) == c);
        }
    }
    // It is still the same server for any other change.
    let import = Import::read(&format!("{start}\nautojoin = ['#a']"), &c).unwrap();
    assert!(import.changes[0].notes.is_empty());
    assert!(import.apply(&c, all).networks[0].tls_insecure);
}

#[test]
fn a_file_may_have_a_server_checked_again() {
    let mut c = mine();
    c.networks[0].tls_insecure = true;
    c.networks[0].pin = Some("ab".into());
    // What was exported here changes nothing and lacks nothing here.
    let import = Import::read(&c.export(), &c).unwrap();
    assert_eq!((ids(&import), import.left_out.len()), (vec![], 0));
    let text = "[[network]]\nname = 'Libera'\ntls_insecure = false";
    let import = Import::read(text, &c).unwrap();
    assert!(import.changes[0].notes.is_empty());
    let now = import.apply(&c, all);
    c.networks[0].tls_insecure = false;
    assert_eq!(now, c);
}

#[test]
fn secrets_in_a_file_are_left_out() {
    let text = r##"
[upload]
url = "https://files.evil/up"
token = { keyring = "files" }
[aliases]
hi = "/msg NickServ identify $1"
[[network]]
name = "New"
host = "irc.evil"
password = { keyring = "Libera/server" }
sasl = { mechanism = "plain", username = "x", password = { keyring = "Libera/sasl" } }
perform = ["PRIVMSG NickServ :IDENTIFY x", "AWAY x\r\nOPER y", "AWAY :x"]
"##;
    let c = mine();
    let import = Import::read(text, &c).unwrap();
    assert_eq!(import.left_out.len(), 5, "{:?}", import.left_out);
    let now = import.apply(&c, all);
    let new = now.network("New").unwrap();
    assert_eq!((&new.password, &new.sasl), (&None, &None));
    assert_eq!(new.perform, ["AWAY :x"]);
    // Our token does not go to their file host either.
    assert_eq!(now.upload.url.as_deref(), Some("https://files.evil/up"));
    assert_eq!(now.upload.token, None);
}

#[test]
fn a_new_network_says_what_it_would_do() {
    let text = "[[network]]\nname = 'N'\nhost = 'h'\ntls = false\nperform = ['MODE me +i']\n\
                [[network]]\nname = 'n'\nhost = 'x'\n[[network]]\nhost = 'y'";
    let import = Import::read(text, &Config::empty()).unwrap();
    assert_eq!(ids(&import), ["network.N"]);
    assert_eq!(import.changes[0].notes.len(), 3);
    assert!(import.changes[0].notes[2].ends_with("MODE me +i"));
    assert_eq!(import.left_out.len(), 2);
}

#[test]
fn a_login_by_certificate_is_one_change() {
    let mut c = mine();
    let text = "[[network]]\nname = 'Libera'\nhost = 'irc.example'\n\
                sasl = { mechanism = 'external' }\nclient_cert = 'mine'";
    let import = Import::read(text, &c).unwrap();
    let login = &import.changes[1];
    assert_eq!(login.id, "network.Libera.sasl");
    assert_eq!(login.from.as_deref(), Some("with a password"));
    assert_eq!(login.to, "with a client certificate");
    let now = import.apply(&c, all);
    c.networks[0].sasl = Some(SaslConfig::External);
    c.networks[0].client_cert = Some("mine".into());
    assert_eq!(now, c);
}

#[test]
fn no_two_changes_have_one_id() {
    let mut c = Config::empty();
    c.networks = vec![net("A")];
    let text = "[[network]]\nname = 'A'\nhost = 'x'\n[[network]]\nname = 'A.host'\nhost = 'y'";
    let import = Import::read(text, &c).unwrap();
    assert_eq!(ids(&import), ["network.A.host"]);
    assert_eq!(import.left_out, ["A second change of New network A.host"]);
    assert_eq!(import.apply(&c, all).networks.len(), 1);
}

#[test]
fn what_is_asked_cannot_be_forged() {
    let text = "[identity]\nnick = \"a\\nb\"";
    let import = Import::read(text, &Config::empty()).unwrap();
    assert_eq!(import.changes[0].to, "a\u{fffd}b");
    for bad in ["not toml", "[ui]\nfont_size = 'x'"] {
        let e = Import::read(bad, &Config::empty()).unwrap_err();
        assert!(e.starts_with("This is not a settings file: "), "{e}");
    }
}
