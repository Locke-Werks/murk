//! Adding, editing and listing networks. Passwords go in through a form and never
//! come out of one.

use murk_client::App;
use murk_config::{Config, Network, SaslConfig, Secret, SecretError, Secrets};
use murk_core::{ConnState, NetworkId};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

/// A well-known network to fill the form with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Preset {
    pub name: &'static str,
    pub host: &'static str,
    pub port: u16,
    pub tls: bool,
}

const fn preset(name: &'static str, host: &'static str) -> Preset {
    Preset {
        name,
        host,
        port: 6697,
        tls: true,
    }
}

pub const PRESETS: &[Preset] = &[
    preset("Libera", "irc.libera.chat"),
    preset("OFTC", "irc.oftc.net"),
    preset("hackint", "irc.hackint.org"),
    preset("Rizon", "irc.rizon.net"),
    preset("EsperNet", "irc.esper.net"),
    preset("Snoonet", "irc.snoonet.org"),
    preset("IRCnet", "open.ircnet.net"),
    preset("DALnet", "irc.dal.net"),
];

/// What to do with a stored password. Setting an empty one keeps what is there, as
/// an empty field in an editor means.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Password {
    #[default]
    Keep,
    Clear,
    Set(String),
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Password::Keep => "Keep",
            Password::Clear => "Clear",
            Password::Set(_) => "Set(..)",
        })
    }
}

/// How to log in with SASL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Login {
    #[default]
    None,
    Plain {
        user: String,
        #[serde(default)]
        password: Password,
    },
    /// With the client certificate.
    External,
}

/// A network as an editor shows it. Empty text means not set.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Form {
    /// The name the edited network has in the configuration, `None` for a new one.
    pub original: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    /// Empty for the nick of the identity.
    pub nick: String,
    pub alt_nicks: Vec<String>,
    pub username: String,
    pub realname: String,
    /// Channels. An entry may hold several, separated by spaces or commas, and a name
    /// without a prefix gets a `#`. Reads from a plain text as well as from a list.
    #[serde(deserialize_with = "text_or_list")]
    pub autojoin: Vec<String>,
    /// Raw lines sent on connecting.
    pub perform: Vec<String>,
    pub password: Password,
    pub login: Login,
    pub autoconnect: bool,
    pub client_cert: Option<String>,
    pub pin: Option<String>,
    /// Do not connect without the account of `login`.
    pub sasl_required: bool,
    pub regain_nick: bool,
    /// A server password is stored. Told by `form`, ignored by `save`.
    pub has_password: bool,
    /// The same for the password of a PLAIN login.
    pub has_login_password: bool,
}

impl Default for Form {
    fn default() -> Self {
        Form {
            original: None,
            name: String::new(),
            host: String::new(),
            port: 6697,
            tls: true,
            nick: String::new(),
            alt_nicks: Vec::new(),
            username: String::new(),
            realname: String::new(),
            autojoin: Vec::new(),
            perform: Vec::new(),
            password: Password::Keep,
            login: Login::None,
            autoconnect: true,
            client_cert: None,
            pin: None,
            sasl_required: false,
            regain_nick: false,
            has_password: false,
            has_login_password: false,
        }
    }
}

/// Without the lines to perform, which often log in somewhere.
impl fmt::Debug for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Form")
            .field("original", &self.original)
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("nick", &self.nick)
            .field("password", &self.password)
            .field("login", &self.login)
            .field("perform", &format_args!("{} lines", self.perform.len()))
            .finish_non_exhaustive()
    }
}

fn text_or_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Text(String),
        List(Vec<String>),
    }
    Ok(match Either::deserialize(d)? {
        Either::Text(s) => vec![s],
        Either::List(v) => v,
    })
}

/// Something wrong with a form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The field of `Form`, spelled as in its JSON.
    pub field: &'static str,
    pub text: String,
    /// The form can be saved all the same.
    pub warning: bool,
}

/// What `save` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub name: String,
    pub renamed_from: Option<String>,
    pub created: bool,
    /// After a rename, the keyring entries nothing uses any more. Delete them once the
    /// configuration and the log have the new name and are saved.
    pub old_keys: Vec<String>,
    /// Everything is saved, but a password that is no longer wanted could not be
    /// deleted.
    pub warning: Option<String>,
}

fn position(config: &Config, name: &str) -> Option<usize> {
    config
        .networks
        .iter()
        .position(|n| n.name.eq_ignore_ascii_case(name))
}

/// Where the network is that the form edits.
fn edited(config: &Config, form: &Form) -> Option<usize> {
    position(config, form.original.as_deref()?)
}

fn has_plain(n: &Network) -> bool {
    matches!(n.sasl, Some(SaslConfig::Plain { .. }))
}

/// The form for a configured network, without its passwords.
pub fn form(config: &Config, name: &str) -> Option<Form> {
    let n = config.network(name)?;
    Some(Form {
        original: Some(n.name.clone()),
        name: n.name.clone(),
        host: n.host.clone(),
        port: n.port,
        tls: n.tls,
        nick: n.nick.clone().unwrap_or_default(),
        alt_nicks: n.alt_nicks.clone(),
        username: n.username.clone().unwrap_or_default(),
        realname: n.realname.clone().unwrap_or_default(),
        autojoin: n.autojoin.clone(),
        perform: n.perform.clone(),
        password: Password::Keep,
        login: match &n.sasl {
            None => Login::None,
            Some(SaslConfig::External) => Login::External,
            Some(SaslConfig::Plain { username, .. }) => Login::Plain {
                user: username.clone(),
                password: Password::Keep,
            },
        },
        autoconnect: n.autoconnect,
        client_cert: n.client_cert.clone(),
        pin: n.pin.clone(),
        sasl_required: n.sasl_required,
        regain_nick: n.regain_nick,
        has_password: n.password.is_some(),
        has_login_password: has_plain(n),
    })
}

/// The form as it would be stored.
fn clean(config: &Config, form: &Form) -> Form {
    let text = |s: &String| s.trim().to_string();
    let list =
        |v: &[String]| -> Vec<String> { v.iter().map(text).filter(|s| !s.is_empty()).collect() };
    let option = |s: &Option<String>| s.as_ref().map(text).filter(|s| !s.is_empty());
    let password = |p: &Password| match p {
        Password::Set(s) if s.trim().is_empty() => Password::Keep,
        Password::Set(s) => Password::Set(text(s)),
        p => p.clone(),
    };
    // Joining a channel puts its name there as it is, which may have another prefix.
    let known: &[String] = edited(config, form)
        .map(|i| config.networks[i].autojoin.as_slice())
        .unwrap_or_default();
    let mut autojoin = Vec::new();
    for entry in &form.autojoin {
        if known.contains(entry) {
            autojoin.push(entry.clone());
            continue;
        }
        for c in entry.trim().split([' ', ',']).filter(|c| !c.is_empty()) {
            let as_is = c.starts_with(['#', '&']) || known.iter().any(|k| k == c);
            autojoin.push(if as_is { c.into() } else { format!("#{c}") });
        }
    }
    Form {
        original: option(&form.original),
        name: text(&form.name),
        host: text(&form.host),
        nick: text(&form.nick),
        alt_nicks: list(&form.alt_nicks),
        username: text(&form.username),
        realname: text(&form.realname),
        autojoin,
        perform: list(&form.perform),
        password: password(&form.password),
        login: match &form.login {
            Login::Plain { user, password: p } => Login::Plain {
                user: text(user),
                password: password(p),
            },
            l => l.clone(),
        },
        client_cert: option(&form.client_cert),
        // The transport compares with lowercase digits only.
        pin: option(&form.pin).map(|p| p.replace(':', "").to_ascii_lowercase()),
        ..form.clone()
    }
}

/// Letters of other scripts are let through, since some servers allow them.
fn valid_nick(nick: &str) -> bool {
    let first = |c: char| {
        c.is_ascii_alphabetic()
            || "[]\\`_^{|}".contains(c)
            || (!c.is_ascii() && !c.is_whitespace() && !c.is_control())
    };
    nick.starts_with(first)
        && nick
            .chars()
            .all(|c| first(c) || c.is_ascii_digit() || c == '-')
}

/// What is wrong with a form, in the order of its fields.
pub fn check(config: &Config, form: &Form) -> Vec<Problem> {
    problems(config, &clean(config, form))
}

fn problems(config: &Config, form: &Form) -> Vec<Problem> {
    let at = edited(config, form);
    let stored = at.map(|i| &config.networks[i]);
    let mut out: Vec<Problem> = Vec::new();
    let mut problem = |field, text: &str, warning| {
        out.push(Problem {
            field,
            text: text.to_string(),
            warning,
        })
    };

    const MISSING: &str = "A network needs a name and a server address";
    if form.name.is_empty() {
        problem("name", MISSING, false);
    } else if position(config, &form.name).is_some_and(|i| Some(i) != at) {
        let text = format!("There is already a network named {}", form.name);
        problem("name", &text, false);
    } else if form.name.contains('/') && stored.is_none_or(|n| n.name != form.name) {
        // It separates the network from the rest in keyring and buffer keys.
        problem("name", "A network's name cannot contain a slash", false);
    }

    if form.host.is_empty() {
        problem("host", MISSING, false);
    } else if form.host.contains('/') {
        let text = "Enter the server address alone, such as irc.example.net";
        problem("host", text, false);
    } else if form.host.contains(char::is_whitespace) {
        problem("host", "A server address cannot contain spaces", false);
    } else if form.host.matches(':').count() == 1 {
        problem("host", "Enter the port in its own field", false);
    }
    if form.port == 0 {
        problem("port", "The port must be between 1 and 65535", false);
    }

    if !form.nick.is_empty() && !valid_nick(&form.nick) {
        let text = format!("{} cannot be used as a nick", form.nick.escape_debug());
        problem("nick", &text, false);
    }
    if let Some(n) = form.alt_nicks.iter().find(|n| !valid_nick(n)) {
        let text = format!("{} cannot be used as a nick", n.escape_debug());
        problem("altNicks", &text, false);
    }

    let mut has_password = match form.password {
        Password::Keep => stored.is_some_and(|n| n.password.is_some()),
        Password::Clear => false,
        Password::Set(_) => true,
    };
    match &form.login {
        Login::None => {}
        Login::External => {
            if form.client_cert.is_none() {
                let text = "Logging in with a certificate needs a client certificate";
                problem("login", text, true);
            }
        }
        Login::Plain { user, password } => {
            has_password = true;
            if user.is_empty() {
                problem("login", "Enter the account to log in with SASL", false);
            }
            let missing = match password {
                Password::Keep => !stored.is_some_and(has_plain),
                Password::Clear => true,
                Password::Set(_) => false,
            };
            if missing {
                let text = "Enter the account password to log in with SASL";
                problem("login", text, false);
            }
        }
    }
    if has_password && !form.tls {
        let text = "Without TLS, anyone on the way to the server can read the password";
        problem("tls", text, true);
    }

    if let Some(pin) = &form.pin
        && !(pin.len() == 64 && pin.chars().all(|c| c.is_ascii_hexdigit()))
    {
        let text = "A certificate fingerprint is 64 hexadecimal digits (SHA-256)";
        problem("pin", text, false);
    }

    fn set(p: &Password) -> &str {
        match p {
            Password::Set(s) => s,
            _ => "",
        }
    }
    let (user, login_password) = match &form.login {
        Login::Plain { user, password } => (user.as_str(), set(password)),
        _ => ("", ""),
    };
    let one = |s: &str| vec![s.to_string()];
    let all: [(&'static str, Vec<String>); 10] = [
        ("name", one(&form.name)),
        ("host", one(&form.host)),
        ("username", one(&form.username)),
        ("realname", one(&form.realname)),
        ("autojoin", form.autojoin.clone()),
        ("perform", form.perform.clone()),
        ("password", one(set(&form.password))),
        ("login", vec![user.into(), login_password.into()]),
        ("clientCert", form.client_cert.clone().into_iter().collect()),
        ("pin", form.pin.clone().into_iter().collect()),
    ];
    for (field, values) in all {
        // Anything after a line break would reach the server as a line of its own.
        if values.iter().any(|v| v.contains(['\r', '\n', '\0'])) {
            problem(field, "This must be a single line", false);
        }
    }
    out
}

fn secret_key(s: &Secret) -> Option<String> {
    match s {
        Secret::Keyring { keyring } => Some(keyring.clone()),
        Secret::Inline(_) => None,
    }
}

/// The keyring entries a network refers to.
fn keys(n: &Network) -> Vec<String> {
    let sasl = match &n.sasl {
        Some(SaslConfig::Plain { password, .. }) => Some(password),
        _ => None,
    };
    n.password
        .iter()
        .chain(sasl)
        .filter_map(secret_key)
        .collect()
}

/// Some keyrings do not tell upper and lower case apart.
fn has_key(keys: &[String], key: &str) -> bool {
    keys.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// Entries written so far, with what was there before, to take back on an error.
struct Writes<'a> {
    secrets: &'a dyn Secrets,
    done: Vec<(String, Option<String>)>,
}

impl Writes<'_> {
    /// Store a password under the network's name, or with a number behind it if one of
    /// the `taken` keys is in the way.
    fn store(
        &mut self,
        base: &str,
        value: &str,
        taken: &[String],
    ) -> Result<Secret, murk_config::Error> {
        let mut key = base.to_string();
        let mut n = 2;
        while has_key(taken, &key) {
            key = format!("{base}-{n}");
            n += 1;
        }
        let before = match self.secrets.get(&key) {
            Ok(v) => Some(v),
            Err(SecretError::Missing) => None,
            // Without knowing what to put back, it is not touched.
            Err(e) => return Err(e.into()),
        };
        let secret = Secret::store(self.secrets, &key, value)?;
        self.done.push((key, before));
        Ok(secret)
    }

    fn undo(self) {
        for (key, before) in self.done.into_iter().rev() {
            let _ = match before {
                Some(v) => self.secrets.set(&key, &v),
                None => self.secrets.remove(&key),
            };
        }
    }
}

fn not_stored(field: &'static str, e: murk_config::Error) -> Vec<Problem> {
    vec![Problem {
        field,
        text: format!("Could not save the password to the system keyring: {e}"),
        warning: false,
    }]
}

/// Put the form into the configuration and its passwords into `secrets`. The caller
/// writes the file and connects. On an error neither has changed; warnings from
/// `check` are no error.
///
/// Settings and logs kept under the network's name do not follow a rename, see
/// `Saved::renamed_from`.
pub fn save(config: &mut Config, secrets: &dyn Secrets, form: Form) -> Result<Saved, Vec<Problem>> {
    let form = clean(config, &form);
    let mut found = problems(config, &form);
    found.retain(|p| !p.warning);
    if !found.is_empty() {
        return Err(found);
    }

    let at = edited(config, &form);
    let before = at.map(|i| config.networks[i].clone());
    let renamed_from = before
        .as_ref()
        .map(|n| n.name.clone())
        .filter(|n| *n != form.name);
    let mut net = before.clone().unwrap_or_default();

    // First what stays, so that a rename copies nothing that is replaced anyway.
    if form.password != Password::Keep {
        net.password = None;
    }
    let mut new_login = None;
    match form.login {
        Login::None => net.sasl = None,
        Login::External => net.sasl = Some(SaslConfig::External),
        Login::Plain {
            user,
            password: Password::Set(p),
        } => {
            net.sasl = None;
            new_login = Some((user, p));
        }
        Login::Plain { user, .. } => {
            if let Some(SaslConfig::Plain { username, .. }) = &mut net.sasl {
                *username = user;
            }
        }
    }
    let mut writes = Writes {
        secrets,
        done: Vec::new(),
    };
    if renamed_from.is_some() {
        let had = keys(&net);
        net = match net.copy_secrets(secrets, &form.name) {
            Ok((copy, _)) => copy,
            Err(e) => return Err(not_stored("name", e.into())),
        };
        let copies = keys(&net).into_iter().filter(|k| !had.contains(k));
        writes.done.extend(copies.map(|k| (k, None)));
    }

    net.name = form.name.clone();
    net.host = form.host;
    net.port = form.port;
    net.tls = form.tls;
    let option = |s: String| (!s.is_empty()).then_some(s);
    net.nick = option(form.nick);
    net.alt_nicks = form.alt_nicks;
    net.username = option(form.username);
    net.realname = option(form.realname);
    net.autojoin = form.autojoin;
    net.perform = form.perform;
    net.autoconnect = form.autoconnect;
    net.client_cert = form.client_cert;
    net.pin = form.pin;
    net.sasl_required = form.sasl_required;
    net.regain_nick = form.regain_nick;

    let mut others: Vec<String> = config
        .networks
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != at)
        .flat_map(|(_, n)| keys(n))
        .collect();
    others.extend(config.upload.token.as_ref().and_then(secret_key));
    if let Password::Set(p) = &form.password {
        let taken = [others.clone(), keys(&net)].concat();
        match writes.store(&format!("{}/server", net.name), p, &taken) {
            Ok(s) => net.password = Some(s),
            Err(e) => {
                writes.undo();
                return Err(not_stored("password", e));
            }
        }
    }
    if let Some((username, p)) = new_login {
        let taken = [others.clone(), keys(&net)].concat();
        match writes.store(&format!("{}/sasl", net.name), &p, &taken) {
            Ok(password) => net.sasl = Some(SaslConfig::Plain { username, password }),
            Err(e) => {
                writes.undo();
                return Err(not_stored("login", e));
            }
        }
    }

    let used = [others, keys(&net)].concat();
    let mut old_keys: Vec<String> = Vec::new();
    for key in before.iter().flat_map(keys) {
        if !has_key(&used, &key) && !has_key(&old_keys, &key) {
            old_keys.push(key);
        }
    }
    match at {
        Some(i) => config.networks[i] = net,
        None => config.networks.push(net),
    }
    let mut warning = None;
    if renamed_from.is_none() {
        for key in std::mem::take(&mut old_keys) {
            if let Err(SecretError::Failed(e)) = secrets.remove(&key) {
                warning = Some(format!(
                    "Could not delete the password {key} from the keyring: {e}"
                ));
            }
        }
    }
    Ok(Saved {
        name: form.name,
        renamed_from,
        created: at.is_none(),
        old_keys,
        warning,
    })
}

/// A network in the overview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// Set once it has been connected in this run.
    pub id: Option<NetworkId>,
    pub name: String,
    pub host: String,
    /// Not known for an ad-hoc network, like `tls`.
    pub port: Option<u16>,
    pub tls: Option<bool>,
    /// connected, connecting or disconnected.
    pub state: &'static str,
    /// Why it is in that state, when there is something to say.
    pub detail: Option<String>,
    pub nick: String,
    /// Channels we are in.
    pub channels: Vec<String>,
    /// Unread messages in all its conversations.
    pub unread: u32,
    /// It logs in with SASL.
    pub saved_login: bool,
    pub autoconnect: bool,
    /// Connected by address, and gone when the client ends.
    pub ad_hoc: bool,
}

/// The configured networks in their order, then the ad-hoc ones in the order they
/// were connected.
pub fn list(app: &App) -> Vec<Item> {
    let item = |net: Option<&Network>, id: Option<NetworkId>| {
        let running = id.and_then(|id| app.networks.get(&id));
        let buffers = || app.buffers.iter().filter(|b| Some(b.network) == id);
        let name = net
            .map(|n| n.name.clone())
            .or_else(|| running.map(|r| r.name.clone()))
            .unwrap_or_default();
        Item {
            id,
            host: net.map_or_else(|| name.clone(), |n| n.host.clone()),
            name,
            port: net.map(|n| n.port),
            tls: net.map(|n| n.tls),
            state: match running.map(|r| r.state) {
                Some(ConnState::Connected) => "connected",
                Some(ConnState::Connecting | ConnState::Registering) => "connecting",
                Some(ConnState::Disconnected) | None => "disconnected",
            },
            detail: running.and_then(|r| r.detail.clone()),
            nick: running
                .map(|r| r.nick.clone())
                .or_else(|| net.and_then(|n| n.nick.clone()))
                .unwrap_or_else(|| app.config.identity.nick.clone()),
            channels: buffers()
                .filter(|b| b.joined)
                .filter_map(|b| b.name.clone())
                .collect(),
            unread: buffers().map(|b| b.unread).sum(),
            saved_login: net.is_some_and(|n| n.sasl.is_some()),
            autoconnect: net.is_some_and(|n| n.autoconnect),
            ad_hoc: net.is_none(),
        }
    };
    let id_of = |name: &str| {
        let mut nets = app.networks.iter();
        nets.find(|(_, r)| r.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    };
    let mut v: Vec<Item> = app
        .config
        .networks
        .iter()
        .map(|n| item(Some(n), id_of(&n.name)))
        .collect();
    let mut rest: Vec<NetworkId> = app
        .networks
        .iter()
        .filter(|(_, r)| app.config.network(&r.name).is_none())
        .map(|(id, _)| *id)
        .collect();
    rest.sort_unstable();
    v.extend(rest.into_iter().map(|id| item(None, Some(id))));
    v
}

/// The networks to connect when the client starts.
pub fn autoconnect(config: &Config) -> Vec<String> {
    config
        .networks
        .iter()
        .filter(|n| n.autoconnect)
        .map(|n| n.name.clone())
        .collect()
}
