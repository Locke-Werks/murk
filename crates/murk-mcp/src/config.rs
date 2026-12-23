//! Settings, kept apart from the user's own Murk config. No secrets here.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyPolicy {
    /// Only messages that name the agent, or reply to it, wake it.
    #[default]
    Addressed,
    /// Every message from an accepted sender wakes it.
    All,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Plaintext is accepted for loopback hosts only.
    #[serde(default = "yes")]
    pub tls: bool,
    /// Account name, which is also the nick.
    pub account: String,
    pub channels: Vec<String>,
    #[serde(default)]
    pub reply_policy: ReplyPolicy,
    /// Ignore senders the server does not report as logged in.
    #[serde(default = "yes")]
    pub require_account: bool,
    /// Accounts to listen to. Empty means any logged-in account.
    #[serde(default)]
    pub allow_accounts: Vec<String>,
    /// Nicks or accounts to ignore, for bots that do not mark themselves.
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub agent: Agent,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub message_bytes: usize,
    pub messages_per_minute: usize,
    pub messages_per_hour: usize,
    /// Messages and reactions allowed per message that woke the agent.
    pub replies_per_message: usize,
    /// How long after waking the agent may still answer.
    pub reply_window_seconds: u64,
    /// Wake-ups one sender may cause per minute before being muted.
    pub wakes_per_sender: usize,
    pub mute_seconds: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            message_bytes: 800,
            messages_per_minute: 10,
            messages_per_hour: 120,
            replies_per_message: 3,
            reply_window_seconds: 600,
            wakes_per_sender: 8,
            mute_seconds: 300,
        }
    }
}

/// How the launched agent learns of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// Claude Code channels: a message starts a turn.
    #[default]
    Push,
    /// The agent sits in `wait_for_messages`. For accounts without channels.
    Wait,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub delivery: Delivery,
    /// Full path to the Claude Code executable. Found on PATH when unset.
    pub claude: Option<PathBuf>,
    pub model: Option<String>,
    /// Tone and topic guidance added to the system prompt.
    pub persona: Option<String>,
}

fn default_port() -> u16 {
    6697
}

fn yes() -> bool {
    true
}

pub fn default_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("murk-mcp")
        .join("config.toml")
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        c.validate()?;
        Ok(c)
    }

    pub fn is_loopback(&self) -> bool {
        self.host == "localhost"
            || self
                .host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    fn validate(&self) -> Result<(), String> {
        // Any of these characters would change the meaning of an IRC line.
        let word = |s: &str| {
            !s.is_empty()
                && !s.starts_with(':')
                && !s
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == ',')
        };
        if !word(&self.host) {
            return Err("host is not valid".into());
        }
        if !self.tls && !self.is_loopback() {
            return Err("tls = false is only allowed for a loopback host".into());
        }
        if !word(&self.account) || self.account.starts_with(['#', '&', '@', '+', '~', '%']) {
            return Err("account is not a valid nick".into());
        }
        if self.channels.is_empty() {
            return Err("channels is empty".into());
        }
        if let Some(c) = self
            .channels
            .iter()
            .find(|c| !word(c) || !c.starts_with('#') || c.len() < 2)
        {
            return Err(format!("{c:?} is not a channel name"));
        }
        let l = &self.limits;
        if !(1..=2000).contains(&l.message_bytes) {
            return Err("limits.message_bytes must be 1 to 2000".into());
        }
        if !(1..=30).contains(&l.messages_per_minute) {
            return Err("limits.messages_per_minute must be 1 to 30".into());
        }
        if !(1..=600).contains(&l.messages_per_hour) {
            return Err("limits.messages_per_hour must be 1 to 600".into());
        }
        if !(1..=10).contains(&l.replies_per_message) {
            return Err("limits.replies_per_message must be 1 to 10".into());
        }
        if !(1..=3600).contains(&l.reply_window_seconds) {
            return Err("limits.reply_window_seconds must be 1 to 3600".into());
        }
        if !(1..=60).contains(&l.wakes_per_sender) {
            return Err("limits.wakes_per_sender must be 1 to 60".into());
        }
        if l.mute_seconds > 86_400 {
            return Err("limits.mute_seconds must be at most 86400".into());
        }
        Ok(())
    }
}
