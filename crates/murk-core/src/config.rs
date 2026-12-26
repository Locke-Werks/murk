//! Per-network connection settings.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sasl {
    Plain {
        username: String,
        password: String,
    },
    /// Authenticate with the TLS client certificate.
    External,
}

#[derive(Debug, Clone)]
pub struct NetworkConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    /// Accept invalid certificates. Only for self-signed test servers.
    pub tls_insecure: bool,
    pub nick: String,
    pub alt_nicks: Vec<String>,
    pub username: String,
    /// The person chose `username`. Otherwise it follows the nick, and changes with it
    /// only on the next connection.
    pub own_username: bool,
    pub realname: String,
    /// Said on leaving when the command to leave gives no reason.
    pub quit_message: Option<String>,
    pub password: Option<String>,
    pub sasl: Option<Sasl>,
    pub autojoin: Vec<String>,
    /// Raw lines sent after registration, before autojoin.
    pub perform: Vec<String>,
    pub reconnect: bool,
    /// Drop the connection unless SASL succeeds, see `Event::SignInFailed`. Without
    /// this a failed login carries on unauthenticated.
    pub sasl_required: bool,
    /// Answer CTCP VERSION, PING, TIME and CLIENTINFO queries.
    pub ctcp_replies: bool,
    pub pacing: Pacing,
    /// Name of the client certificate the transport is to present, for SASL EXTERNAL.
    pub client_cert: Option<String>,
    /// SHA-256 of the only server certificate to accept, see `Endpoint::pin`.
    pub pin: Option<String>,
    /// Wait for somebody to decide about a certificate that is not trusted, instead of
    /// trying again. With `pin` set it is always so.
    pub hold_untrusted: bool,
    /// While another nick had to be used, take the configured one when it is free.
    pub regain_nick: bool,
    /// Ask for the last messages of each channel on joining it. Off for callers that
    /// ask with `Command::Chathistory` for just what they miss.
    pub history_on_join: bool,
}

/// How reconnecting is timed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pacing {
    /// The wait after a first failure. It doubles with each one, up to `max`.
    pub first: Duration,
    pub max: Duration,
    /// Lengthen each wait by a random part of up to half, so that a restarting
    /// server is not hit by everybody together.
    pub spread: bool,
    /// Wait longer after many sessions in a short time, so that a channel does
    /// not see a string of quits and joins from one flapping connection.
    pub limit: Option<SessionLimit>,
    /// How long the network must hold still after it changed before we act on it.
    pub settle: Duration,
    /// How long a connection may take to answer when asked if it still works.
    pub probe: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLimit {
    /// This many sessions `within` that time are fine; the next one waits.
    pub sessions: usize,
    pub within: Duration,
    pub wait: Duration,
}

impl Default for Pacing {
    fn default() -> Self {
        Pacing {
            first: Duration::from_secs(2),
            max: Duration::from_secs(300),
            spread: false,
            limit: None,
            settle: Duration::from_secs(2),
            probe: Duration::from_secs(5),
        }
    }
}

impl Pacing {
    /// For devices that change networks often.
    pub fn roaming() -> Self {
        Pacing {
            spread: true,
            limit: Some(SessionLimit {
                sessions: 3,
                within: Duration::from_secs(120),
                wait: Duration::from_secs(60),
            }),
            ..Default::default()
        }
    }
}

impl NetworkConfig {
    pub fn new(name: impl Into<String>, host: impl Into<String>, nick: impl Into<String>) -> Self {
        let nick = nick.into();
        NetworkConfig {
            name: name.into(),
            host: host.into(),
            port: 6697,
            tls: true,
            tls_insecure: false,
            username: nick.clone(),
            own_username: false,
            quit_message: None,
            realname: nick.clone(),
            nick,
            alt_nicks: Vec::new(),
            password: None,
            sasl: None,
            autojoin: Vec::new(),
            perform: Vec::new(),
            reconnect: true,
            sasl_required: false,
            ctcp_replies: true,
            pacing: Pacing::default(),
            client_cert: None,
            pin: None,
            hold_untrusted: false,
            regain_nick: false,
            history_on_join: true,
        }
    }
}
