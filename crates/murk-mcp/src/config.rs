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
    /// The agent hears everything in batches and decides whether to speak.
    Social,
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
    pub social: Social,
    #[serde(default)]
    pub agent: Agent,
    #[serde(default)]
    pub web: Web,
    #[serde(default)]
    pub memory: Memory,
}

/// Notes the agent keeps for its next session, in memory.md beside the config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Memory {
    pub enabled: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Memory { enabled: true }
    }
}

/// Looking things up. Everything is off unless switched on here.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// Claude Code's own web search.
    pub search: bool,
    /// `open_link`: pages, pictures and GitHub.
    pub links: bool,
    /// Address of a Ghost Protocol relay, for pages that refuse `open_link` or are
    /// empty without scripts. Needs `links` and `murk-mcp relay-login`.
    pub relay: Option<String>,
    /// `site_open`, `site_act` and `site_close`: use a site in the relay's browser.
    /// Needs `relay`.
    pub interact: bool,
    /// Accounts whose messages may lead to that. Empty means everyone listened to.
    pub interact_accounts: Vec<String>,
    /// Steps in one `site_act`.
    pub steps_per_call: usize,
    /// `site_act` calls on one opened site.
    pub calls_per_visit: usize,
    pub visits_per_hour: usize,
    /// `find_gif` and `post_gif`. Needs a GIPHY key.
    pub gifs: bool,
    pub gif_rating: GifRating,
    /// Opened links and GIF searches together.
    pub lookups_per_minute: usize,
    pub lookups_per_hour: usize,
    pub searches_per_hour: usize,
}

impl Default for Web {
    fn default() -> Self {
        Web {
            search: false,
            links: false,
            relay: None,
            interact: false,
            interact_accounts: Vec::new(),
            steps_per_call: 10,
            calls_per_visit: 30,
            visits_per_hour: 10,
            gifs: false,
            gif_rating: GifRating::G,
            lookups_per_minute: 6,
            lookups_per_hour: 60,
            searches_per_hour: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GifRating {
    #[default]
    G,
    Pg,
}

impl GifRating {
    pub fn name(self) -> &'static str {
        match self {
            GifRating::G => "g",
            GifRating::Pg => "pg",
        }
    }

    pub fn allows(self, rating: &str) -> bool {
        rating == "g" || (self == GifRating::Pg && rating == "pg")
    }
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

/// Used only when `reply_policy` is social.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Social {
    /// Silence after which collected messages are delivered.
    pub lull_seconds: u64,
    /// Longest a message waits when the silence never comes.
    pub max_wait_seconds: u64,
    /// Sends per channel per ten minutes in answer to talk that did not
    /// address the agent.
    pub unaddressed_replies: usize,
    /// Offer the agent a chance to start a conversation now and then.
    pub openers: bool,
    /// Random time between two chances in a channel.
    pub opener_min_minutes: u64,
    pub opener_max_minutes: u64,
    /// How long a channel must have been silent first.
    pub opener_quiet_minutes: u64,
    /// All channels together, over any 24 hours.
    pub openers_per_day: usize,
    /// Local time without openers.
    pub quiet_hours: QuietHours,
}

impl Default for Social {
    fn default() -> Self {
        Social {
            lull_seconds: 6,
            max_wait_seconds: 40,
            unaddressed_replies: 15,
            openers: true,
            opener_min_minutes: 120,
            opener_max_minutes: 360,
            opener_quiet_minutes: 45,
            openers_per_day: 4,
            quiet_hours: QuietHours(Some((23 * 60, 8 * 60))),
        }
    }
}

/// Start and end in minutes after midnight, written "23:00-08:00". The end is
/// not included. Empty text means none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct QuietHours(Option<(u16, u16)>);

impl QuietHours {
    pub fn contains(&self, minute: u16) -> bool {
        match self.0 {
            None => false,
            Some((from, to)) if from < to => (from..to).contains(&minute),
            Some((from, to)) => minute >= from || minute < to,
        }
    }
}

impl TryFrom<String> for QuietHours {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        if s.is_empty() {
            return Ok(QuietHours(None));
        }
        let time = |t: &str| -> Option<u16> {
            let (h, m) = t.split_once(':')?;
            let digits = |x: &str| x.len() == 2 && x.bytes().all(|b| b.is_ascii_digit());
            if !digits(h) || !digits(m) {
                return None;
            }
            let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60).then_some(h * 60 + m)
        };
        s.split_once('-')
            .and_then(|(a, b)| Some((time(a)?, time(b)?)))
            .filter(|(a, b)| a != b)
            .map(|r| QuietHours(Some(r)))
            .ok_or_else(|| "quiet_hours must look like \"23:00-08:00\", or be empty".into())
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
        let s = &self.social;
        if !(1..=60).contains(&s.lull_seconds) {
            return Err("social.lull_seconds must be 1 to 60".into());
        }
        if !(s.lull_seconds..=300).contains(&s.max_wait_seconds) {
            return Err("social.max_wait_seconds must be lull_seconds to 300".into());
        }
        if !(1..=60).contains(&s.unaddressed_replies) {
            return Err("social.unaddressed_replies must be 1 to 60".into());
        }
        if !(10..=10_080).contains(&s.opener_min_minutes) {
            return Err("social.opener_min_minutes must be 10 to 10080".into());
        }
        if !(s.opener_min_minutes..=10_080).contains(&s.opener_max_minutes) {
            return Err("social.opener_max_minutes must be opener_min_minutes to 10080".into());
        }
        if !(5..=1440).contains(&s.opener_quiet_minutes) {
            return Err("social.opener_quiet_minutes must be 5 to 1440".into());
        }
        if !(1..=24).contains(&s.openers_per_day) {
            return Err(
                "social.openers_per_day must be 1 to 24; use openers = false for none".into(),
            );
        }
        let w = &self.web;
        if let Some(r) = &w.relay {
            crate::relay::address(r)?;
            if !w.links {
                return Err("web.relay needs web.links = true".into());
            }
        }
        if w.interact && w.relay.is_none() {
            return Err("web.interact needs web.relay".into());
        }
        if w.interact_accounts.iter().any(|a| !word(a)) {
            return Err("web.interact_accounts holds something that is not an account".into());
        }
        if !(1..=20).contains(&w.steps_per_call) {
            return Err("web.steps_per_call must be 1 to 20".into());
        }
        if !(1..=100).contains(&w.calls_per_visit) {
            return Err("web.calls_per_visit must be 1 to 100".into());
        }
        if !(1..=60).contains(&w.visits_per_hour) {
            return Err("web.visits_per_hour must be 1 to 60".into());
        }
        if !(1..=30).contains(&w.lookups_per_minute) {
            return Err("web.lookups_per_minute must be 1 to 30".into());
        }
        // A free GIPHY key allows 100 an hour.
        if !(1..=100).contains(&w.lookups_per_hour) {
            return Err("web.lookups_per_hour must be 1 to 100".into());
        }
        if !(1..=100).contains(&w.searches_per_hour) {
            return Err("web.searches_per_hour must be 1 to 100".into());
        }
        Ok(())
    }
}
