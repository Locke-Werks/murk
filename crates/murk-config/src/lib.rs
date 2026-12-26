//! User configuration: TOML on disk, secrets wherever the frontend keeps them.

use murk_core::{NetworkConfig, Sasl};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("serializing config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("keyring: {0}")]
    Secrets(#[from] SecretError),
}

pub type Result<T> = std::result::Result<T, Error>;

/// A secret is either inline (discouraged) or looked up in the OS keyring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Secret {
    Keyring { keyring: String },
    Inline(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("No matching entry found in secure storage")]
    Missing,
    #[error("{0}")]
    Failed(String),
}

/// Where passwords are kept: the OS keyring on the desktop, whatever the
/// platform offers elsewhere. Keys are short names such as `Libera/sasl`.
pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> std::result::Result<String, SecretError>;
    fn set(&self, key: &str, value: &str) -> std::result::Result<(), SecretError>;
    /// Removing what is not there succeeds.
    fn remove(&self, key: &str) -> std::result::Result<(), SecretError>;
}

/// Keeps nothing, for callers that have no passwords.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSecrets;

impl Secrets for NoSecrets {
    fn get(&self, _: &str) -> std::result::Result<String, SecretError> {
        Err(SecretError::Missing)
    }

    fn set(&self, _: &str, _: &str) -> std::result::Result<(), SecretError> {
        Err(SecretError::Failed(
            "there is nowhere to keep passwords".into(),
        ))
    }

    fn remove(&self, _: &str) -> std::result::Result<(), SecretError> {
        Ok(())
    }
}

impl Secret {
    pub fn resolve(&self, secrets: &dyn Secrets) -> Result<String> {
        match self {
            Secret::Inline(s) => Ok(s.clone()),
            Secret::Keyring { keyring } => Ok(secrets.get(keyring)?),
        }
    }

    /// Store `value` in `secrets` under `key` and return a reference to it.
    pub fn store(secrets: &dyn Secrets, key: &str, value: &str) -> Result<Secret> {
        secrets.set(key, value)?;
        Ok(Secret::Keyring {
            keyring: key.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "mechanism")]
pub enum SaslConfig {
    Plain { username: String, password: Secret },
    External,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub tls_insecure: bool,
    pub nick: Option<String>,
    pub alt_nicks: Vec<String>,
    pub username: Option<String>,
    pub realname: Option<String>,
    pub password: Option<Secret>,
    pub sasl: Option<SaslConfig>,
    pub autojoin: Vec<String>,
    pub perform: Vec<String>,
    pub autoconnect: bool,
    /// Name of the client certificate for SASL EXTERNAL, as the front end's transport
    /// knows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_cert: Option<String>,
    /// SHA-256 fingerprint of the only server certificate to accept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// Do not connect without the account of `sasl`, not even when none is set.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sasl_required: bool,
    /// Take the configured nick back when it becomes free.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub regain_nick: bool,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            name: String::new(),
            host: String::new(),
            port: 6697,
            tls: true,
            tls_insecure: false,
            nick: None,
            alt_nicks: Vec::new(),
            username: None,
            realname: None,
            password: None,
            sasl: None,
            autojoin: Vec::new(),
            perform: Vec::new(),
            autoconnect: true,
            client_cert: None,
            pin: None,
            sasl_required: false,
            regain_nick: false,
        }
    }
}

impl Network {
    /// This network as `new_name`, its keyring entries copied to `<new_name>/server`
    /// and `<new_name>/sasl`, and the keys of the old entries. Delete those only once
    /// everything else has the new name and is saved, and only those that no other
    /// network uses. After an error there are no new entries.
    ///
    /// A new name that differs in case only keeps the entries it has, as some keyrings
    /// do not tell the two apart. An entry that is already there is never replaced,
    /// since another network may use it: the copy gets a number behind its key.
    pub fn copy_secrets(
        &self,
        secrets: &dyn Secrets,
        new_name: &str,
    ) -> std::result::Result<(Network, Vec<String>), SecretError> {
        let mut net = self.clone();
        net.name = new_name.to_string();
        let sasl = match &mut net.sasl {
            Some(SaslConfig::Plain { password, .. }) => Some(password),
            _ => None,
        };
        let mut old = Vec::new();
        let mut copied: Vec<String> = Vec::new();
        let entries = [(net.password.as_mut(), "server"), (sasl, "sasl")];
        for (secret, kind) in entries {
            let Some(Secret::Keyring { keyring }) = secret else {
                continue;
            };
            let base = format!("{new_name}/{kind}");
            if keyring.eq_ignore_ascii_case(&base) {
                continue;
            }
            match copy_entry(secrets, keyring, &base) {
                Ok((key, new)) => {
                    if new {
                        copied.push(key.clone());
                    }
                    let was = std::mem::replace(keyring, key);
                    if !old.contains(&was) {
                        old.push(was);
                    }
                }
                Err(e) => {
                    for key in copied {
                        let _ = secrets.remove(&key);
                    }
                    return Err(e);
                }
            }
        }
        Ok((net, old))
    }
}

/// The key `from` was copied to, and whether there was anything to copy. A lost
/// password must not keep a network from being renamed.
fn copy_entry(
    secrets: &dyn Secrets,
    from: &str,
    base: &str,
) -> std::result::Result<(String, bool), SecretError> {
    let mut key = base.to_string();
    for n in 2.. {
        match secrets.get(&key) {
            Ok(_) => key = format!("{base}-{n}"),
            Err(SecretError::Missing) => break,
            Err(e) => return Err(e),
        }
    }
    match secrets.get(from) {
        Ok(value) => secrets.set(&key, &value).map(|()| (key, true)),
        Err(SecretError::Missing) => Ok((key, false)),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Identity {
    pub nick: String,
    pub username: Option<String>,
    pub realname: String,
    pub quit_message: String,
}

impl Default for Identity {
    fn default() -> Self {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "murk".into());
        let nick: String = user
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(16)
            .collect();
        Identity {
            nick: if nick.is_empty() { "murk".into() } else { nick },
            username: None,
            realname: "Murk user".into(),
            quit_message: "Murk".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    pub theme: String,
    /// strftime-like: %H %M %S are supported.
    pub timestamp_format: String,
    pub show_joins_parts: bool,
    pub nicklist: bool,
    pub highlights: Vec<String>,
    pub scrollback_page: u32,
    /// Desktop layout: "cozy" groups messages under avatars, "compact" is one line per message.
    pub layout: String,
    pub font_size: u32,
    /// Show linked images and video thumbnails inline. Fetching them reveals your address to the host.
    pub inline_media: bool,
    /// Buffers that never count as unread or alert, except for direct mentions: "Network/#chan".
    pub muted: Vec<String>,
    /// Buffers where every message alerts as if it were a mention: "Network/#chan".
    pub notify_all: Vec<String>,
    /// Buffers that never count as unread or alert, mentions included: "Network/#chan".
    pub silenced: Vec<String>,
    /// Show a desktop notification for mentions and private messages while unfocused.
    pub notify_desktop: bool,
    /// Play the system notification sound with each desktop notification.
    pub notify_sound: bool,
    /// Nicks watched with MONITOR on every network; they show in the sidebar when online.
    pub friends: Vec<String>,
    /// Messages from others with one of these words are not shown, counted or found and
    /// do not alert. They are logged, and are back when the word is taken out. Whole
    /// words, whatever the case.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_words: Vec<String>,
    /// The theme while the system is set to a light appearance; `theme` is for both
    /// without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_light: Option<String>,
    /// When to load previews, for front ends with more than on and off. They keep
    /// `inline_media` in step, which is all that others know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previews: Option<Previews>,
    /// Do not tell others that we are typing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_typing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Previews {
    Always,
    /// Not where data may cost money.
    Unmetered,
    Never,
}

/// How much of the log to keep. Nothing set means everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogLimit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_mb: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogSettings {
    pub limit: LogLimit,
    /// For single networks, by name, in place of `limit`.
    pub network: std::collections::BTreeMap<String, LogLimit>,
}

impl LogSettings {
    /// What applies to a network. A limit of 0 is none, or it would empty the log.
    pub fn limit_for(&self, network: &str) -> LogLimit {
        let own = |(n, _): &(&String, &LogLimit)| n.eq_ignore_ascii_case(network);
        let set = self
            .network
            .iter()
            .find(own)
            .map_or(self.limit, |(_, l)| *l);
        LogLimit {
            max_days: set.max_days.filter(|n| *n > 0),
            max_mb: set.max_mb.filter(|n| *n > 0),
        }
    }
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            theme: "murk".into(),
            timestamp_format: "%H:%M".into(),
            show_joins_parts: true,
            nicklist: true,
            highlights: Vec::new(),
            scrollback_page: 200,
            layout: "cozy".into(),
            font_size: 11,
            inline_media: true,
            muted: Vec::new(),
            notify_all: Vec::new(),
            silenced: Vec::new(),
            notify_desktop: true,
            notify_sound: true,
            friends: Vec::new(),
            hidden_words: Vec::new(),
            theme_light: None,
            previews: None,
            hide_typing: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub identity: Identity,
    pub ui: Ui,
    #[serde(rename = "network")]
    pub networks: Vec<Network>,
    /// Raw `/alias name = expansion` entries; `$1`, `$2-`, `$*` expand arguments.
    pub aliases: std::collections::BTreeMap<String, String>,
    pub ignore: Vec<String>,
    pub upload: Upload,
    pub update: UpdateSettings,
    #[serde(skip_serializing_if = "is_default")]
    pub log: LogSettings,
}

/// Where dropped and pasted files go. A server that advertises FILEHOST is used
/// first; this is the fallback for networks that do not.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Upload {
    /// The upload endpoint, e.g. `https://files.example.com/upload`.
    pub url: Option<String>,
    /// Bearer token for `url`, normally `{ keyring = "files" }`.
    pub token: Option<Secret>,
}

/// Self-update. Checks run in the background at most once a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Look for a new release on startup.
    pub check: bool,
    /// When the last automatic check ran, in seconds since the Unix epoch.
    pub last_check: Option<u64>,
    /// A version the user chose to skip; it is not offered again, newer ones are.
    pub skip: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        UpdateSettings {
            check: true,
            last_check: None,
            skip: None,
        }
    }
}

impl Config {
    /// Load from `path`, returning defaults with a Libera entry if it does not exist.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).map_err(|source| Error::Parse {
                path: path.into(),
                source,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::starter()),
            Err(source) => Err(Error::Io {
                path: path.into(),
                source,
            }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let io = |source| Error::Io {
            path: path.into(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let text = toml::to_string_pretty(self)?;
        // Write then rename so a crash never leaves a half-written config.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    /// For a first run that begins without any network, unlike `starter`.
    pub fn empty() -> Config {
        Config::default()
    }

    /// The configuration as TOML without any secret, to hand to somebody or to take to
    /// another machine. PLAIN logins are gone as a whole. Of the lines sent on
    /// connecting only kinds that cannot carry a password are kept.
    pub fn export(&self) -> String {
        let mut c = self.clone();
        for n in &mut c.networks {
            n.password = None;
            if matches!(n.sasl, Some(SaslConfig::Plain { .. })) {
                n.sasl = None;
            }
            // A channel's key may stand behind its name.
            for channel in &mut n.autojoin {
                *channel = channel.split(' ').next().unwrap_or("").to_string();
            }
            n.perform.retain(|line| harmless(line));
        }
        c.aliases.retain(|_, body| !mentions_login(body));
        c.upload.token = None;
        // An address can carry a login or a token as well.
        c.upload.url = c.upload.url.filter(|u| !u.contains(['@', '?', '#']));
        toml::to_string_pretty(&c).expect("the configuration is plain data")
    }

    pub fn starter() -> Config {
        Config {
            networks: vec![Network {
                name: "Libera".into(),
                host: "irc.libera.chat".into(),
                autoconnect: false,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    pub fn network(&self, name: &str) -> Option<&Network> {
        self.networks
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(name))
    }

    /// Build the engine config for a network, resolving secrets.
    pub fn engine_config(&self, net: &Network, secrets: &dyn Secrets) -> Result<NetworkConfig> {
        let nick = net
            .nick
            .clone()
            .unwrap_or_else(|| self.identity.nick.clone());
        let mut c = NetworkConfig::new(&net.name, &net.host, &nick);
        c.port = net.port;
        c.tls = net.tls;
        c.tls_insecure = net.tls_insecure;
        c.alt_nicks = net.alt_nicks.clone();
        c.username = net
            .username
            .clone()
            .or_else(|| self.identity.username.clone())
            .unwrap_or(nick);
        c.own_username = net.username.is_some() || self.identity.username.is_some();
        c.quit_message = Some(self.identity.quit_message.clone());
        c.realname = net
            .realname
            .clone()
            .unwrap_or_else(|| self.identity.realname.clone());
        c.password = net
            .password
            .as_ref()
            .map(|s| s.resolve(secrets))
            .transpose()?;
        c.sasl = match &net.sasl {
            Some(SaslConfig::Plain { username, password }) => Some(Sasl::Plain {
                username: username.clone(),
                password: password.resolve(secrets)?,
            }),
            Some(SaslConfig::External) => Some(Sasl::External),
            None => None,
        };
        c.autojoin = net.autojoin.clone();
        c.perform = net.perform.clone();
        c.client_cert = net.client_cert.clone();
        c.pin = net.pin.clone();
        c.sasl_required = net.sasl_required;
        c.regain_nick = net.regain_nick;
        Ok(c)
    }
}

fn harmless(line: &str) -> bool {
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

/// Expand an alias body with `$1`..`$9`, `$N-` (from N onward) and `$*`.
pub fn expand_alias(body: &str, args: &str) -> String {
    let words: Vec<&str> = args.split_whitespace().collect();
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('*') => {
                chars.next();
                out.push_str(args.trim());
            }
            Some(d @ '1'..='9') => {
                chars.next();
                let i = d as usize - '1' as usize;
                if chars.peek() == Some(&'-') {
                    chars.next();
                    out.push_str(&words.get(i..).unwrap_or(&[]).join(" "));
                } else {
                    out.push_str(words.get(i).copied().unwrap_or(""));
                }
            }
            _ => out.push('$'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips() {
        let text = r##"
[identity]
nick = "archon"

[ui]
highlights = ["murk"]

[[network]]
name = "Libera"
host = "irc.libera.chat"
autojoin = ["#murk"]
sasl = { mechanism = "plain", username = "archon", password = { keyring = "libera" } }

[[network]]
name = "Local"
host = "127.0.0.1"
port = 6667
tls = false
password = "hunter2"

[aliases]
j = "/join $1"
"##;
        let c: Config = toml::from_str(text).unwrap();
        assert_eq!(c.identity.nick, "archon");
        assert_eq!(c.networks.len(), 2);
        assert_eq!(c.network("libera").unwrap().port, 6697);
        assert!(matches!(
            &c.networks[0].sasl,
            Some(SaslConfig::Plain { password: Secret::Keyring { keyring }, .. }) if keyring == "libera"
        ));
        let local = c
            .engine_config(c.network("Local").unwrap(), &NoSecrets)
            .unwrap();
        assert_eq!(local.password.as_deref(), Some("hunter2"));
        assert_eq!(local.nick, "archon");

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("murk.toml");
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
    }

    /// The settings as 0.9.0 knew them.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Before {
        identity: Identity,
        ui: UiBefore,
        network: Vec<NetworkBefore>,
        aliases: std::collections::BTreeMap<String, String>,
        ignore: Vec<String>,
        upload: Upload,
        update: UpdateSettings,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct UiBefore {
        theme: String,
        timestamp_format: String,
        show_joins_parts: bool,
        nicklist: bool,
        highlights: Vec<String>,
        scrollback_page: u32,
        layout: String,
        font_size: u32,
        inline_media: bool,
        muted: Vec<String>,
        notify_all: Vec<String>,
        silenced: Vec<String>,
        notify_desktop: bool,
        notify_sound: bool,
        friends: Vec<String>,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct NetworkBefore {
        name: String,
        host: String,
        port: u16,
        tls: bool,
        tls_insecure: bool,
        nick: Option<String>,
        alt_nicks: Vec<String>,
        username: Option<String>,
        realname: Option<String>,
        password: Option<Secret>,
        sasl: Option<SaslConfig>,
        autojoin: Vec<String>,
        perform: Vec<String>,
        autoconnect: bool,
    }

    impl From<Network> for NetworkBefore {
        fn from(n: Network) -> Self {
            NetworkBefore {
                name: n.name,
                host: n.host,
                port: n.port,
                tls: n.tls,
                tls_insecure: n.tls_insecure,
                nick: n.nick,
                alt_nicks: n.alt_nicks,
                username: n.username,
                realname: n.realname,
                password: n.password,
                sasl: n.sasl,
                autojoin: n.autojoin,
                perform: n.perform,
                autoconnect: n.autoconnect,
            }
        }
    }

    impl From<Config> for Before {
        fn from(c: Config) -> Self {
            let ui = c.ui;
            Before {
                identity: c.identity,
                ui: UiBefore {
                    theme: ui.theme,
                    timestamp_format: ui.timestamp_format,
                    show_joins_parts: ui.show_joins_parts,
                    nicklist: ui.nicklist,
                    highlights: ui.highlights,
                    scrollback_page: ui.scrollback_page,
                    layout: ui.layout,
                    font_size: ui.font_size,
                    inline_media: ui.inline_media,
                    muted: ui.muted,
                    notify_all: ui.notify_all,
                    silenced: ui.silenced,
                    notify_desktop: ui.notify_desktop,
                    notify_sound: ui.notify_sound,
                    friends: ui.friends,
                },
                network: c.networks.into_iter().map(Into::into).collect(),
                aliases: c.aliases,
                ignore: c.ignore,
                upload: c.upload,
                update: c.update,
            }
        }
    }

    impl Default for Before {
        fn default() -> Self {
            Config::default().into()
        }
    }

    impl Default for UiBefore {
        fn default() -> Self {
            Before::default().ui
        }
    }

    impl Default for NetworkBefore {
        fn default() -> Self {
            Network::default().into()
        }
    }

    fn keyed(key: &str) -> Secret {
        Secret::Keyring {
            keyring: key.into(),
        }
    }

    fn with_login(name: &str) -> Network {
        Network {
            name: name.into(),
            host: "irc.example".into(),
            password: Some(keyed(&format!("{name}/server"))),
            sasl: Some(SaslConfig::Plain {
                username: "me".into(),
                password: keyed(&format!("{name}/sasl")),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn an_older_murk_reads_the_file_and_sees_no_new_key_that_is_not_set() {
        let mut c = Config {
            networks: vec![with_login("Net"), Network::default()],
            ..Default::default()
        };
        let text = toml::to_string_pretty(&c).unwrap();
        let before = toml::to_string_pretty(&Before::from(c.clone())).unwrap();
        assert_eq!(text, before);

        c.networks[0].client_cert = Some("mine".into());
        c.networks[0].pin = Some("ab".repeat(32));
        c.networks[0].sasl_required = true;
        c.networks[0].regain_nick = true;
        c.ui.hidden_words = vec!["spoiler".into()];
        c.ui.theme_light = Some("paper".into());
        c.ui.previews = Some(Previews::Unmetered);
        c.ui.hide_typing = true;
        c.log.limit.max_days = Some(30);
        let one = LogLimit {
            max_days: None,
            max_mb: Some(5),
        };
        c.log.network.insert("Net".into(), one);
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
        assert_eq!(toml::from_str::<Before>(&text).unwrap(), Before::from(c));
    }

    #[test]
    fn an_export_has_no_secrets() {
        let mut net = with_login("Net");
        net.password = Some(Secret::Inline("hunter2".into()));
        net.autojoin = vec!["#a".into(), "#b hunter2".into()];
        net.perform = [
            "MODE me +x",
            "MODE #b +k hunter2",
            "JOIN #b hunter2",
            "PRIVMSG NickServ :IDENTIFY hunter2",
            "OPER me hunter2",
        ]
        .map(String::from)
        .to_vec();
        let external = Network {
            name: "Cert".into(),
            sasl: Some(SaslConfig::External),
            ..Default::default()
        };
        let mut c = Config {
            networks: vec![net, external],
            ..Default::default()
        };
        c.aliases.insert("j".into(), "/join $1".into());
        c.aliases
            .insert("id".into(), "/msg NickServ identify hunter2".into());
        c.upload.url = Some("https://me:hunter2@files.example/".into());
        c.upload.token = Some(keyed("files"));
        let text = c.export();
        for secret in ["hunter2", "keyring", "files"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.networks[0].host, "irc.example");
        assert_eq!(back.networks[0].autojoin, ["#a", "#b"]);
        assert_eq!(back.networks[0].perform, ["MODE me +x"]);
        assert_eq!(back.networks[1].sasl, Some(SaslConfig::External));
        assert_eq!(back.aliases.keys().collect::<Vec<_>>(), ["j"]);
    }

    #[test]
    fn a_first_run_can_start_without_networks() {
        assert!(Config::empty().networks.is_empty());
    }

    #[derive(Default)]
    struct Kept(
        std::sync::Mutex<std::collections::HashMap<String, String>>,
        /// Calls still to succeed before one fails.
        std::sync::Mutex<Option<usize>>,
    );

    impl Kept {
        fn with(entries: &[(&str, &str)]) -> Kept {
            let kept = Kept::default();
            for (k, v) in entries {
                kept.set(k, v).unwrap();
            }
            kept
        }

        fn all(&self) -> std::collections::HashMap<String, String> {
            self.0.lock().unwrap().clone()
        }

        fn step(&self) -> std::result::Result<(), SecretError> {
            let mut left = self.1.lock().unwrap();
            if *left == Some(0) {
                *left = None;
                return Err(SecretError::Failed("locked".into()));
            }
            *left = left.map(|n| n - 1);
            Ok(())
        }
    }

    #[test]
    fn renaming_copies_the_passwords_and_leaves_the_old_ones() {
        let entries = [("Old/server", "one"), ("Old/sasl", "two")];
        let kept = Kept::with(&entries);
        let (net, old) = with_login("Old").copy_secrets(&kept, "New").unwrap();
        assert_eq!(net, with_login("New"));
        assert_eq!(old, ["Old/server", "Old/sasl"]);
        let cfg = Config::default().engine_config(&net, &kept).unwrap();
        assert_eq!(cfg.password.as_deref(), Some("one"));
        assert_eq!(kept.all().len(), 4);

        // An entry in the way may belong to another network.
        let kept = Kept::with(&[("Old/server", "one"), ("New/server", "theirs")]);
        let (net, _) = with_login("Old").copy_secrets(&kept, "New").unwrap();
        assert_eq!(net.password, Some(keyed("New/server-2")));
        assert_eq!(kept.get("New/server").unwrap(), "theirs");
        assert_eq!(kept.get("New/server-2").unwrap(), "one");
        // The login's password was lost before, which is no reason to refuse.
        assert_eq!(kept.get("New/sasl"), Err(SecretError::Missing));

        let kept = Kept::with(&entries);
        let (net, old) = with_login("Old").copy_secrets(&kept, "OLD").unwrap();
        assert_eq!((net.name.as_str(), old.len()), ("OLD", 0));
        assert_eq!(net.password, with_login("Old").password);

        let inline = Network {
            password: Some(Secret::Inline("x".into())),
            ..Default::default()
        };
        let (net, old) = inline.copy_secrets(&NoSecrets, "New").unwrap();
        assert_eq!((net.password, old.len()), (inline.password, 0));
    }

    #[test]
    fn a_rename_that_fails_at_any_step_leaves_no_new_entries() {
        let entries = [("Old/server", "one"), ("Old/sasl", "two")];
        // For each of the two: is the key free, read, write.
        for step in 0..6 {
            let kept = Kept::with(&entries);
            let before = kept.all();
            *kept.1.lock().unwrap() = Some(step);
            let r = with_login("Old").copy_secrets(&kept, "New");
            assert_eq!(r, Err(SecretError::Failed("locked".into())), "step {step}");
            assert_eq!(kept.all(), before, "step {step}");
        }
    }

    impl Secrets for Kept {
        fn get(&self, key: &str) -> std::result::Result<String, SecretError> {
            self.step()?;
            let kept = self.0.lock().unwrap();
            kept.get(key).cloned().ok_or(SecretError::Missing)
        }
        fn set(&self, key: &str, value: &str) -> std::result::Result<(), SecretError> {
            self.step()?;
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn remove(&self, key: &str) -> std::result::Result<(), SecretError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn secrets_go_where_the_caller_keeps_them() {
        let kept = Kept::default();
        let s = Secret::store(&kept, "Net/server", "hunter2").unwrap();
        // The config file holds the key, in the form older versions wrote.
        let net = Network {
            name: "Net".into(),
            password: Some(s),
            ..Default::default()
        };
        let text = toml::to_string(&net).unwrap();
        assert!(text.contains(r#"keyring = "Net/server""#) && !text.contains("hunter2"));
        let cfg = Config::default().engine_config(&net, &kept).unwrap();
        assert_eq!(cfg.password.as_deref(), Some("hunter2"));
        let e = Config::default()
            .engine_config(&net, &NoSecrets)
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "keyring: No matching entry found in secure storage"
        );
    }

    #[test]
    fn missing_file_gives_starter() {
        let c = Config::load(Path::new("definitely/not/here.toml")).unwrap();
        assert_eq!(c.networks[0].host, "irc.libera.chat");
    }

    #[test]
    fn aliases() {
        assert_eq!(
            expand_alias("/msg $1 hi $2-", "bob a b c"),
            "/msg bob hi a b c"
        );
        assert_eq!(expand_alias("say $* $$", " x y "), "say x y $$");
        assert_eq!(expand_alias("$3", "a"), "");
    }

    #[test]
    fn update_section() {
        let c: Config = toml::from_str("").unwrap();
        assert!(c.update.check);
        assert_eq!(c.update.skip, None);
        let c: Config = toml::from_str("[update]\ncheck = false\nskip = \"0.4.0\"\n").unwrap();
        assert!(!c.update.check);
        assert_eq!(c.update.skip.as_deref(), Some("0.4.0"));
        assert_eq!(c.update.last_check, None);
    }

    #[test]
    fn a_limit_of_zero_is_none() {
        let set: LogSettings = toml::from_str(
            "[limit]\nmax_days = 0\nmax_mb = 5\n[network.Own]\nmax_days = 7\nmax_mb = 0",
        )
        .unwrap();
        let of = |n| (set.limit_for(n).max_days, set.limit_for(n).max_mb);
        assert_eq!(of("any"), (None, Some(5)));
        assert_eq!(of("own"), (Some(7), None));
    }
}
