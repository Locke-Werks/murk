//! Where a file shared in a conversation goes, and the request that takes it there.
//!
//! `target` says where, `murk_proto::filehost::prepare` makes the request and `finish`
//! reads the answer.

use murk_client::App;
use murk_config::{SaslConfig, Secret};
use murk_proto::filehost::{Auth, MAX_BYTES};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The network advertises a file host of its own (`draft/FILEHOST`).
    Server,
    /// `[upload]` in the settings.
    Settings,
}

/// Where to upload to, and how to log in there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub endpoint: String,
    pub auth: Auth,
    /// The largest file to send, in bytes. The host may take less.
    pub max: u64,
    pub source: Source,
}

/// Why nothing can be uploaded. Each case needs a different fix; `Display` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Neither the network nor the settings have a file host. An advertised host
    /// without https counts as none, since the login would go out readable.
    NoHost,
    /// The network has a host, which takes only its SASL PLAIN account.
    LoginNeeded { network: String },
    /// The network's password could not be read from where it is kept.
    Password { network: String, error: String },
    /// The same for the token in the settings.
    Token { error: String },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NoHost => f.write_str(
                "This network has no file host. Set [upload] in the config to share files here.",
            ),
            Refused::LoginNeeded { network } => write!(
                f,
                "{network} has a file host, but uploading to it needs this network's SASL PLAIN \
                 login. Set the account and password in the network editor."
            ),
            Refused::Password { network, error } => {
                write!(f, "Could not read the {network} password: {error}")
            }
            Refused::Token { error } => write!(f, "Could not read the upload token: {error}"),
        }
    }
}

impl std::error::Error for Refused {}

/// The file host that the network of buffer `idx` advertises, with the network's name.
fn advertised(app: &App, idx: usize) -> Option<(String, String)> {
    let net = app.buffers.get(idx)?.network;
    let url = app
        .engine
        .with_state(net, |s| {
            ["DRAFT/FILEHOST", "SOJU.IM/FILEHOST"]
                .iter()
                .find_map(|k| s.isupport.get(k).flatten().map(str::to_string))
        })
        .flatten()
        .filter(|u| u.starts_with("https://"))?;
    let name = app.networks.get(&net).map(|n| n.name.clone());
    Some((url, name.unwrap_or_default()))
}

fn plain_login<'a>(app: &'a App, network: &str) -> Option<(&'a str, &'a Secret)> {
    let mut all = app.config.networks.iter();
    match &all.find(|n| n.name.eq_ignore_ascii_case(network))?.sasl {
        Some(SaslConfig::Plain { username, password }) => Some((username, password)),
        _ => None,
    }
}

fn configured(app: &App) -> Option<&str> {
    let url = app.config.upload.url.as_deref()?;
    (!url.trim().is_empty()).then_some(url)
}

/// Whether a file shared from buffer `idx` has somewhere to go. Reads no passwords,
/// so it can be asked on every change; `target` can still fail to read one.
pub fn ready(app: &App, idx: usize) -> bool {
    configured(app).is_some()
        || advertised(app, idx).is_some_and(|(_, name)| plain_login(app, &name).is_some())
}

/// Where an upload from buffer `idx` goes, and how it logs in.
///
/// A network that advertises a host gets its own, logged into with the network's
/// SASL PLAIN account as the spec describes. Anything else uses `[upload]`. Reads a
/// password, which may block.
pub fn target(app: &App, idx: usize) -> Result<Target, Refused> {
    let secrets = app.host.secrets.as_ref();
    let host = advertised(app, idx);
    if let Some((endpoint, network)) = &host
        && let Some((user, password)) = plain_login(app, network)
    {
        let pass = password.resolve(secrets).map_err(|e| Refused::Password {
            network: network.clone(),
            error: e.to_string(),
        })?;
        return Ok(Target {
            endpoint: endpoint.clone(),
            auth: Auth::Basic {
                user: user.to_string(),
                pass,
            },
            max: MAX_BYTES,
            source: Source::Server,
        });
    }
    let Some(endpoint) = configured(app) else {
        return Err(match host {
            Some((_, network)) => Refused::LoginNeeded { network },
            None => Refused::NoHost,
        });
    };
    let auth = match &app.config.upload.token {
        Some(t) => Auth::Bearer(t.resolve(secrets).map_err(|e| Refused::Token {
            error: e.to_string(),
        })?),
        None => Auth::None,
    };
    Ok(Target {
        endpoint: endpoint.to_string(),
        auth,
        max: MAX_BYTES,
        source: Source::Settings,
    })
}

/// Whether a file of `size` bytes may be sent, to tell before reading it.
pub fn check(size: u64, max: u64) -> Result<(), String> {
    murk_proto::filehost::check_size(size, max)
}

/// The text being written, with the uploaded file's URL added at the end. Nothing is
/// sent by itself: the user may want to say something about the file first.
pub fn message(url: &str, draft: &str) -> String {
    let space = match draft.chars().next_back() {
        Some(c) if !c.is_whitespace() => " ",
        _ => "",
    };
    format!("{draft}{space}{url}")
}
