//! Taking the settings to another machine: a file without any secret, and merging such
//! a file into the settings that are there.
//!
//! `strip` is the one place that decides what is a secret. It names every field of
//! every structure, so that a new one does not compile until somebody has decided.

use crate::{
    Config, Identity, LogLimit, LogSettings, Network, SaslConfig, Ui, UpdateSettings, Upload,
};
use serde::Serialize;
use std::collections::HashSet;
use toml::{Table, Value};

impl Config {
    /// The configuration as TOML without any secret, to hand to somebody or to take to
    /// another machine. PLAIN logins are gone as a whole. Of the lines sent on
    /// connecting only kinds that cannot carry a password are kept. How the certificate
    /// of a server is checked is no secret and is written, though an import does not take
    /// it: without it, bringing a file back would turn off what was chosen here.
    pub fn export(&self) -> String {
        let (c, _) = self.without_secrets();
        toml::to_string_pretty(&c).expect("the configuration is plain data")
    }

    /// The configuration as `export` writes it, and what is missing from it, in words.
    pub fn without_secrets(&self) -> (Config, Vec<String>) {
        let mut c = self.clone();
        let gone = strip(&mut c);
        (c, gone)
    }
}

fn strip(c: &mut Config) -> Vec<String> {
    let mut gone = Vec::new();
    // No `..` in this function: a field that is left out has to be a decision.
    let Config {
        identity,
        ui,
        networks,
        aliases,
        ignore: _,
        upload,
        update,
        log,
    } = c;
    let Identity {
        nick: _,
        username: _,
        realname: _,
        quit_message: _,
    } = identity;
    let Ui {
        theme: _,
        timestamp_format: _,
        show_joins_parts: _,
        nicklist: _,
        highlights: _,
        scrollback_page: _,
        layout: _,
        font_size: _,
        inline_media: _,
        muted: _,
        notify_all: _,
        silenced: _,
        notify_desktop: _,
        notify_sound: _,
        friends: _,
        hidden_words: _,
        theme_light: _,
        previews: _,
        hide_typing: _,
    } = ui;
    let UpdateSettings {
        check: _,
        last_check: _,
        skip: _,
    } = update;
    let LogSettings { limit, network: _ } = log;
    let LogLimit {
        max_days: _,
        max_mb: _,
    } = limit;

    for n in networks {
        let Network {
            name,
            host: _,
            port: _,
            tls: _,
            tls_insecure: _,
            nick: _,
            alt_nicks: _,
            username: _,
            realname: _,
            password,
            sasl,
            autojoin,
            perform,
            autoconnect: _,
            // A path or a name. The key itself is in the file or keychain it stands for.
            client_cert: _,
            pin: _,
            sasl_required: _,
            regain_nick: _,
        } = n;
        if password.take().is_some() {
            gone.push(format!("The server password of {name}"));
        }
        if matches!(sasl, Some(SaslConfig::Plain { .. })) {
            *sasl = None;
            gone.push(format!("The account and password of {name}"));
        }
        if autojoin.iter().any(|c| c.contains(' ')) {
            gone.push(format!("The keys of channels on {name}"));
        }
        for channel in autojoin {
            // A channel's key may stand behind its name.
            *channel = channel_name(channel).to_string();
        }
        if drop_from(perform, harmless) {
            let what = "Commands sent on connecting that may hold a password";
            gone.push(format!("{what}, of {name}"));
        }
    }

    let before = aliases.len();
    aliases.retain(|_, body| !mentions_login(body));
    if aliases.len() != before {
        gone.push("Aliases that log in somewhere".into());
    }
    let Upload { url, token } = upload;
    if token.take().is_some() {
        gone.push("The token of the file host".into());
    }
    // An address can carry a login or a token as well.
    if url.take_if(|u| u.contains(['@', '?', '#'])).is_some() {
        gone.push("The address of the file host, which may hold a password".into());
    }
    gone
}

fn drop_from(lines: &mut Vec<String>, keep: fn(&str) -> bool) -> bool {
    let before = lines.len();
    lines.retain(|l| keep(l));
    lines.len() != before
}

fn channel_name(entry: &str) -> &str {
    entry.split(' ').next().unwrap_or("")
}

fn harmless(line: &str) -> bool {
    if line.contains(char::is_control) {
        return false;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.first().map(|w| w.to_ascii_uppercase()).as_deref() {
        // `+k` sets a channel's key.
        Some("MODE") => !words.get(2).is_some_and(|modes| modes.contains('k')),
        Some("JOIN") => words.len() <= 2,
        Some("AWAY" | "MONITOR") => true,
        _ => false,
    }
}

/// Whether one of the words is there that come with a password when talking to a
/// server or its services.
pub fn mentions_login(body: &str) -> bool {
    const WORDS: [&str; 11] = [
        "auth", "ghost", "identify", "login", "oper", "pass", "password", "recover", "regain",
        "register", "release",
    ];
    body.split(|c: char| !c.is_alphanumeric())
        .any(|w| WORDS.iter().any(|x| w.eq_ignore_ascii_case(x)))
}

/// One thing an import would do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    /// The same for the same change, such as `ui.theme` or `network.Libera.host`.
    pub id: String,
    pub title: String,
    /// What is there now, if it is replaced. Lists are only added to.
    pub from: Option<String>,
    pub to: String,
    /// What to know before agreeing.
    pub notes: Vec<String>,
    #[serde(skip)]
    step: Step,
}

impl Change {
    /// Whether something that is there now is lost.
    pub fn replaces(&self) -> bool {
        self.from.is_some()
    }

    fn moves(&self) -> bool {
        matches!(&self.step, Step::Set { network: Some(_), path, value } if moves(&path[0], value))
    }

    /// Whether it logs in with a certificate. A login with a password never comes from
    /// a file.
    fn sets_certificate(&self) -> bool {
        matches!(&self.step, Step::Set { network: Some(_), path, .. }
            if path[0] == "client_cert" || path[0] == "sasl")
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// A value or entries of a list, in the settings themselves or in a network.
    Set {
        network: Option<String>,
        path: Vec<String>,
        value: Value,
    },
    Add(Box<Network>),
}

/// A settings file that was read to be merged. Nothing happens until `apply`, which
/// also only returns the new settings: saving them, and connecting anywhere, is up to
/// the caller.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Import {
    pub changes: Vec<Change>,
    /// What the file had and is not taken over, in words.
    pub left_out: Vec<String>,
}

/// These say what this machine has done, not what somebody wants.
const OWN: [&str; 2] = ["update.last_check", "update.skip"];

/// Where a network's passwords are sent. They do not follow it to another place.
const ADDRESS: [&str; 3] = ["host", "port", "tls"];

impl Import {
    /// Compare the settings in `text` with `now`. Only what the file says is looked at,
    /// so a part of a settings file will do. Secrets in it are never taken over, not
    /// even references to the keyring: they would send our passwords to its servers.
    /// Neither is a weaker check of a server's certificate, nor a certificate of ours for
    /// a server it was not chosen for.
    pub fn read(text: &str, now: &Config) -> Result<Import, String> {
        let bad = |e: toml::de::Error| format!("This is not a settings file: {}", e.message());
        let said: Table = toml::from_str(text).map_err(bad)?;
        let mut theirs: Config = toml::from_str(text).map_err(bad)?;
        let mut left_out = strip(&mut theirs);
        let networks = std::mem::take(&mut theirs.networks);

        let mut changes = Vec::new();
        let ours = table(now);
        compare(
            &mut changes,
            None,
            &mut Vec::new(),
            &said,
            &table(&theirs),
            &ours,
        );

        if let Some(c) = changes.iter_mut().find(|c| c.id == "upload.url")
            && now.upload.token.is_some()
        {
            let note = "The token of the file host is taken out, as it was made for the other one";
            c.notes.push(note.into());
        }

        let none = Vec::new();
        let said = said.get("network").and_then(Value::as_array);
        let mut seen: Vec<String> = Vec::new();
        for (mut net, said) in networks.into_iter().zip(said.unwrap_or(&none)) {
            let name = net.name.trim().to_string();
            // Of a network that is there, a file may name only what it changes.
            let no_host = net.host.trim().is_empty()
                && (now.network(&name).is_none() || said.get("host").is_some());
            if name.is_empty() || no_host || name.contains(char::is_control) {
                left_out.push("A network without a name or an address".into());
                continue;
            }
            if seen.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                left_out.push(format!("A second network named {name}"));
                continue;
            }
            seen.push(name.clone());
            let ours = now.network(&name);
            let insecure = net.tls_insecure;
            let mut dropped = strip_trust(&mut net, ours);
            let Some(ours) = ours else {
                if strip_certificate(&mut net) {
                    dropped.push(CERTIFICATE);
                    // Else somebody's own move to another machine ends in a puzzle.
                    dropped.push(SET_UP_AGAIN);
                }
                left_out.extend(dropped.iter().map(|what| format!("{what} {name}")));
                changes.push(add(Network { name, ..net }));
                continue;
            };
            let Some(said) = said.as_table() else {
                continue;
            };
            let mut said = said.clone();
            said.remove("name");
            if insecure {
                // Now off in `net`, which the file does not say.
                said.remove("tls_insecure");
            }
            let from = changes.len();
            let path = &mut Vec::new();
            let (theirs, mine) = (table(&net), table(ours));
            compare(&mut changes, Some(&ours.name), path, &said, &theirs, &mine);
            let elsewhere = changes[from..].iter().any(Change::moves);
            if elsewhere {
                let before = changes.len();
                let mut i = 0;
                changes.retain(|c| {
                    i += 1;
                    i <= from || !c.sets_certificate()
                });
                if changes.len() != before {
                    dropped.push(CERTIFICATE);
                }
            }
            left_out.extend(dropped.iter().map(|what| format!("{what} {}", ours.name)));
            for c in &mut changes[from..] {
                note_risks(c, ours);
            }
        }
        // Two that have one id, such as a network named `A.host` and the host of `A`,
        // could not be agreed to by themselves.
        let mut ids = HashSet::new();
        changes.retain(|c| {
            let first = ids.insert(c.id.clone());
            if !first {
                left_out.push(format!("A second change of {}", c.title));
            }
            first
        });
        Ok(Import { changes, left_out })
    }

    /// `now` with those changes that `agreed` returns true for.
    pub fn apply(&self, now: &Config, agreed: impl Fn(&Change) -> bool) -> Config {
        let mut out = now.clone();
        for c in self.changes.iter().filter(|c| agreed(c)) {
            match &c.step {
                Step::Add(net) => {
                    if out.network(&net.name).is_none() {
                        out.networks.push((**net).clone());
                    }
                }
                Step::Set {
                    network: None,
                    path,
                    value,
                } => {
                    out = changed(&out, path, value);
                    // The token was made for the other file host.
                    if path.join(".") == "upload.url" {
                        out.upload.token = None;
                    }
                }
                Step::Set {
                    network: Some(name),
                    path,
                    value,
                } => {
                    let mut all = out.networks.iter_mut();
                    let Some(n) = all.find(|n| n.name.eq_ignore_ascii_case(name)) else {
                        continue;
                    };
                    let moved = moves(&path[0], value);
                    *n = changed(n, path, value);
                    if moved {
                        forget_logins(n);
                        // Chosen for the old server. Our pin stays: it only refuses.
                        n.tls_insecure = false;
                    }
                }
            }
        }
        out
    }
}

/// Whether setting this makes the network another place, or a less safe way to it.
fn moves(field: &str, value: &Value) -> bool {
    ADDRESS.contains(&field) && !(field == "tls" && value.as_bool() == Some(true))
}

// What is left out of a network, each with the name of the network behind it.
const INSECURE: &str = "That any certificate is accepted on";
const PIN: &str = "The pinned certificate of";
const CERTIFICATE: &str = "The certificate of";
const SET_UP_AGAIN: &str = "The login by certificate, to be set up again on this machine, for";

/// Take out what would weaken the check of the server: a file may be from anybody.
/// Returns what was taken out and is not so in `ours` already.
fn strip_trust(n: &mut Network, ours: Option<&Network>) -> Vec<&'static str> {
    let mut gone = Vec::new();
    if std::mem::take(&mut n.tls_insecure) && !ours.is_some_and(|o| o.tls_insecure) {
        gone.push(INSECURE);
    }
    if let Some(pin) = n.pin.take()
        && ours.and_then(|o| o.pin.as_ref()) != Some(&pin)
    {
        gone.push(PIN);
    }
    gone
}

/// A certificate tells a server who somebody is. Returns whether there was one.
fn strip_certificate(n: &mut Network) -> bool {
    let login = n.sasl.take_if(|s| *s == SaslConfig::External).is_some();
    n.client_cert.take().is_some() || login
}

/// Take out what would otherwise be sent to a server it was not meant for.
fn forget_logins(n: &mut Network) {
    let mut one = Config {
        networks: vec![n.clone()],
        ..Config::default()
    };
    strip(&mut one);
    *n = one.networks.remove(0);
    strip_certificate(n);
}

fn note_risks(c: &mut Change, ours: &Network) {
    let Step::Set { path, value, .. } = &c.step else {
        return;
    };
    if moves(&path[0], value) {
        if ours.tls_insecure {
            c.notes.push(format!(
                "{} no longer accepts any certificate, as that was chosen for the other \
                 server",
                ours.name
            ));
        }
        let mut without = ours.clone();
        if strip_certificate(&mut without) {
            c.notes.push(format!(
                "The client certificate of {} is taken out, as it was not meant for this \
                 server. Choose it again if it is",
                ours.name
            ));
        }
        let before = without.clone();
        forget_logins(&mut without);
        if before != without {
            c.notes.push(format!(
                "The passwords and login commands of {} are taken out, as they were not \
                 meant for this server. Enter them again if they are",
                ours.name
            ));
        }
    }
    match (path[0].as_str(), value.as_bool()) {
        ("tls", Some(false)) => c.notes.push(PLAIN_TEXT.into()),
        ("autoconnect", Some(true)) => c.notes.push(AT_START.into()),
        ("perform", _) => c.notes.push(PERFORM.into()),
        _ => {}
    }
}

const PLAIN_TEXT: &str = "The connection is not encrypted";
const AT_START: &str = "It is connected to when Murk starts";
const PERFORM: &str = "These commands are sent whenever it connects";

fn add(net: Network) -> Change {
    let mut notes = Vec::new();
    if !net.tls {
        notes.push(PLAIN_TEXT.into());
    }
    if net.autoconnect {
        notes.push(AT_START.into());
    }
    if !net.perform.is_empty() {
        notes.push(format!("{PERFORM}: {}", printable(&net.perform.join(", "))));
    }
    Change {
        id: format!("network.{}", net.name),
        title: format!("New network {}", net.name),
        from: None,
        to: printable(&format!("{}:{}", net.host, net.port)),
        notes,
        step: Step::Add(Box::new(net)),
    }
}

fn table(v: &impl Serialize) -> Table {
    Table::try_from(v).expect("the configuration is plain data")
}

/// Note what `theirs` has otherwise than `ours`, of the keys that were `said`.
fn compare(
    out: &mut Vec<Change>,
    network: Option<&str>,
    path: &mut Vec<String>,
    said: &Table,
    theirs: &Table,
    ours: &Table,
) {
    for (key, value) in theirs {
        let Some(said) = said.get(key) else { continue };
        let now = ours.get(key);
        if (path.is_empty() && network.is_none() && key == "network") || now == Some(value) {
            continue;
        }
        path.push(key.clone());
        let id = path.join(".");
        // A login is one thing, however it is written.
        let whole = network.is_some() && key == "sasl";
        match value {
            _ if network.is_none() && OWN.contains(&id.as_str()) => {}
            Value::Table(value) if !whole => {
                let empty = Table::new();
                let now = now.and_then(Value::as_table).unwrap_or(&empty);
                let said = said.as_table().unwrap_or(&empty);
                compare(out, network, path, said, value, now);
            }
            Value::Array(value) => {
                let now = now.and_then(Value::as_array);
                let new = missing(value, now.map_or(&[], Vec::as_slice));
                if !new.is_empty() {
                    let value = Value::Array(new);
                    out.push(change(network, path, None, value));
                }
            }
            value => out.push(change(network, path, now, value.clone())),
        }
        path.pop();
    }
}

/// What a list does not have yet. Channels are the same with and without a key.
fn missing(theirs: &[Value], ours: &[Value]) -> Vec<Value> {
    let key = |v: &Value| {
        v.as_str().map(|s| match s.starts_with(['#', '&']) {
            true => channel_name(s).to_lowercase(),
            false => s.to_string(),
        })
    };
    let mut out: Vec<Value> = Vec::new();
    for v in theirs {
        if !ours.iter().chain(&out).any(|o| key(o) == key(v)) {
            out.push(v.clone());
        }
    }
    out
}

fn change(network: Option<&str>, path: &[String], from: Option<&Value>, to: Value) -> Change {
    let at = path.join(".");
    let name = path.last().map_or("", String::as_str).replace('_', " ");
    let title = match (network, path[0].as_str()) {
        (Some(n), _) => format!("{n}: {name}"),
        (None, "aliases") => format!("Alias /{name}"),
        (None, "log") if path.len() > 2 => format!("Log of {}: {name}", path[path.len() - 2]),
        (None, _) => {
            let mut c = name.chars();
            let first = c.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(c).collect()
        }
    };
    Change {
        id: match network {
            Some(n) => format!("network.{n}.{at}"),
            None => at,
        },
        title: printable(&title),
        from: from.map(words),
        to: words(&to),
        notes: Vec::new(),
        step: Step::Set {
            network: network.map(str::to_string),
            path: path.to_vec(),
            value: to,
        },
    }
}

/// A value for people. Never the contents of a table, which can be a login.
fn words(v: &Value) -> String {
    match v {
        Value::String(s) => printable(s),
        Value::Boolean(true) => "on".into(),
        Value::Boolean(false) => "off".into(),
        Value::Array(a) => a.iter().map(words).collect::<Vec<_>>().join(", "),
        Value::Table(t) => match t.get("mechanism").and_then(Value::as_str) {
            Some("external") => "with a client certificate".into(),
            Some("plain") => "with a password".into(),
            _ => String::new(),
        },
        v => v.to_string(),
    }
}

/// The file may be from anybody, and must not be able to forge what is asked.
fn printable(s: &str) -> String {
    s.replace(char::is_control, "\u{fffd}")
}

fn changed<T: Serialize + serde::de::DeserializeOwned + Clone>(
    of: &T,
    path: &[String],
    value: &Value,
) -> T {
    let mut all = table(of);
    if let Some((last, parents)) = path.split_last() {
        let mut at = &mut all;
        for p in parents {
            let next = at
                .entry(p.clone())
                .or_insert_with(|| Value::Table(Table::new()));
            let Value::Table(next) = next else {
                return of.clone();
            };
            at = next;
        }
        match (at.get_mut(last), value) {
            (Some(Value::Array(now)), Value::Array(new)) => now.extend(missing(new, now)),
            _ => {
                at.insert(last.clone(), value.clone());
            }
        }
    }
    // Both came out of the same types, so this does not fail.
    all.try_into().unwrap_or_else(|_| of.clone())
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
