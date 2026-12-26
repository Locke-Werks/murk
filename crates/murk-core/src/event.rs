//! The API between the engine and frontends.

use murk_proto::Message;
use std::time::SystemTime;

pub type NetworkId = u32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    Privmsg,
    Notice,
    Action,
    Join,
    Part {
        reason: Option<String>,
    },
    Quit {
        reason: Option<String>,
    },
    Kick {
        target: String,
        reason: Option<String>,
    },
    Nick {
        new: String,
    },
    Topic,
    Mode,
    /// Server numerics, MOTD and anything else shown in the server buffer.
    Server,
    Error,
}

/// One displayable line in a buffer.
#[derive(Debug, Clone)]
pub struct Line {
    pub network: NetworkId,
    /// Channel name, query nick, or `None` for the server buffer.
    pub buffer: Option<String>,
    pub kind: LineKind,
    pub sender: Option<String>,
    /// `user@host` of the sender, when the server gave it. Not kept in the log.
    pub sender_host: Option<String>,
    pub text: String,
    pub time: SystemTime,
    pub msgid: Option<String>,
    /// True when this line came from our own client (echo or local).
    pub own: bool,
    /// True when the text mentions our nick or a highlight word.
    pub highlight: bool,
    /// Set for lines replayed from chathistory/bouncer playback.
    pub history: bool,
    /// msgid of the message this one answers (`+draft/reply`).
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedChannel {
    pub name: String,
    pub users: u32,
    pub topic: String,
}

/// Everything a WHOIS told us about someone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Whois {
    pub nick: String,
    pub user: String,
    pub host: String,
    pub realname: String,
    pub server: String,
    pub server_info: String,
    pub account: Option<String>,
    pub channels: Vec<String>,
    pub idle_secs: Option<u64>,
    /// Unix time they connected.
    pub signon: Option<u64>,
    pub away: Option<String>,
    pub operator: bool,
    /// Connected over TLS.
    pub secure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    Connecting,
    Registering,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone)]
pub enum Event {
    State {
        network: NetworkId,
        state: ConnState,
        detail: Option<String>,
    },
    Line(Line),
    /// Our nick changed (including the initial registration result).
    OwnNick {
        network: NetworkId,
        nick: String,
    },
    Joined {
        network: NetworkId,
        channel: String,
    },
    Parted {
        network: NetworkId,
        channel: String,
    },
    Topic {
        network: NetworkId,
        channel: String,
        topic: Option<String>,
    },
    /// The member list of a channel changed; frontends re-read it from state.
    Members {
        network: NetworkId,
        channel: String,
    },
    Typing {
        network: NetworkId,
        buffer: String,
        nick: String,
        active: bool,
    },
    /// Watched nicks (MONITOR) came online or went offline.
    Presence {
        network: NetworkId,
        nicks: Vec<String>,
        online: bool,
    },
    /// A finished LIST reply, busiest channels first.
    ChannelList {
        network: NetworkId,
        channels: Vec<ListedChannel>,
    },
    /// A completed WHOIS reply.
    Whois {
        network: NetworkId,
        info: Whois,
    },
    /// Someone offered a DCC file or chat. Never accepted without the user.
    DccOffer {
        network: NetworkId,
        from: String,
        /// `user@host`, when the server gave it.
        from_host: Option<String>,
        offer: murk_proto::dcc::DccOffer,
    },
    /// A DCC RESUME or ACCEPT about a transfer already offered in either direction.
    DccControl {
        network: NetworkId,
        from: String,
        control: murk_proto::dcc::DccControl,
    },
    /// An emoji reaction (`+draft/react`) to an earlier message.
    React {
        network: NetworkId,
        buffer: String,
        msgid: String,
        nick: String,
        emoji: String,
        /// `+draft/unreact`: the nick took this reaction back.
        remove: bool,
    },
    /// Every message as received, for raw view and scripts.
    Raw {
        network: NetworkId,
        msg: Message,
        outgoing: bool,
    },
}

impl Event {
    /// The network this is about.
    pub fn network(&self) -> NetworkId {
        match self {
            Event::Line(l) => l.network,
            Event::State { network, .. }
            | Event::OwnNick { network, .. }
            | Event::Joined { network, .. }
            | Event::Parted { network, .. }
            | Event::Topic { network, .. }
            | Event::Members { network, .. }
            | Event::Typing { network, .. }
            | Event::Presence { network, .. }
            | Event::ChannelList { network, .. }
            | Event::Whois { network, .. }
            | Event::DccOffer { network, .. }
            | Event::DccControl { network, .. }
            | Event::React { network, .. }
            | Event::Raw { network, .. } => *network,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Command {
    Connect,
    Disconnect {
        reason: Option<String>,
    },
    /// Send text to a target, as typed into a buffer. Handles `/me` via `action`.
    Say {
        target: String,
        text: String,
        action: bool,
    },
    Notice {
        target: String,
        text: String,
    },
    Join {
        channel: String,
        key: Option<String>,
    },
    Part {
        channel: String,
        reason: Option<String>,
    },
    Nick(String),
    /// A raw protocol line, as sent by `/quote`.
    Raw(String),
    /// Ask the server for older history before a msgid or timestamp.
    History {
        target: String,
        before: Option<String>,
        limit: u32,
    },
    Typing {
        target: String,
        active: bool,
    },
    /// React to a message by msgid.
    React {
        target: String,
        msgid: String,
        emoji: String,
        /// Withdraw an earlier reaction instead of adding one.
        remove: bool,
    },
    /// Send text as a reply to a message by msgid.
    Reply {
        target: String,
        msgid: String,
        text: String,
    },
}
