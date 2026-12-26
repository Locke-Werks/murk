//! The API between the engine and frontends.

use crate::history::{HistoryPage, HistoryQuery, Refusal};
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

impl Line {
    /// Something said, as opposed to something that happened.
    pub fn is_chat(&self) -> bool {
        matches!(
            self.kind,
            LineKind::Privmsg | LineKind::Action | LineKind::Notice
        )
    }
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
    /// The connection was given up because the account sign-in it requires did not
    /// succeed. After `Refused` there is no further attempt until other settings,
    /// `Command::Connect` or `Command::ConnectWithoutAccount`. The other causes pass,
    /// so those are tried again like a lost connection.
    SignInFailed {
        network: NetworkId,
        cause: SignInFailure,
    },
    /// All of a message sent with `Command::Typed` has been written.
    Written {
        network: NetworkId,
        id: u64,
        /// How many lines it took.
        lines: u32,
    },
    /// The connection ended first. Comes before the event that says so, in the order
    /// the messages were sent.
    Unwritten {
        network: NetworkId,
        /// `None` for a command that was not sent with an id.
        id: Option<u64>,
        /// Some of it has been written.
        started: bool,
        /// The part that was being written. It may have arrived or not.
        torn: Option<String>,
        /// The text that was not written at all, or the name of the command. Empty
        /// when there is none.
        rest: String,
    },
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
    /// An answer to `Command::Chathistory` is complete. Its lines came before.
    History {
        network: NetworkId,
        page: HistoryPage,
    },
    /// The server did not answer `query`.
    HistoryFailed {
        network: NetworkId,
        query: HistoryQuery,
        refusal: Refusal,
    },
    /// How far we have read in a conversation, on whatever device that was.
    /// `None` when the server knows no place yet.
    ReadMarker {
        network: NetworkId,
        target: String,
        time: Option<SystemTime>,
    },
    /// Somebody invited `nick` to a channel. Others are seen being invited only
    /// with `invite-notify`.
    Invited {
        network: NetworkId,
        channel: String,
        by: String,
        nick: String,
    },
    /// The server did not let us into a channel.
    JoinRefused {
        network: NetworkId,
        channel: String,
        refusal: Refusal,
    },
    /// The server did not pass on a message. `label` is that of the
    /// `Command::Labeled` it belongs to, when the server says.
    SendRefused {
        network: NetworkId,
        target: String,
        label: Option<String>,
        refusal: Refusal,
    },
    /// The server took the message sent with this label.
    Delivered {
        network: NetworkId,
        label: String,
        msgid: Option<String>,
    },
    /// The connection was not made because of the server's certificate. There is no
    /// further attempt until `Engine::reconfigure` or `Engine::reconnect_now`.
    Certificate {
        network: NetworkId,
        problem: crate::conn::CertificateError,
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
            | Event::History { network, .. }
            | Event::HistoryFailed { network, .. }
            | Event::ReadMarker { network, .. }
            | Event::Invited { network, .. }
            | Event::JoinRefused { network, .. }
            | Event::SendRefused { network, .. }
            | Event::Delivered { network, .. }
            | Event::Certificate { network, .. }
            | Event::SignInFailed { network, .. }
            | Event::Written { network, .. }
            | Event::Unwritten { network, .. }
            | Event::Raw { network, .. } => *network,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Command {
    /// Connect without the account of the settings, also when they require it. Only
    /// for a person who asks for exactly that, never as a fallback. Holds
    /// over lost connections and `Engine::suspend`, until `Connect`, `Disconnect` or
    /// other settings. Ignored once registered.
    ConnectWithoutAccount,
    /// A message to be told about, see `Event::Written` and `Event::Unwritten`. Our own
    /// copy of it comes when it is written, not before.
    Typed {
        id: u64,
        command: Box<Command>,
    },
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
    /// Ask for messages the server kept. Answered by `Event::History` or
    /// `Event::HistoryFailed`; without support for it on the server, by the latter.
    Chathistory(HistoryQuery),
    /// Tell the server how far we have read.
    MarkRead {
        target: String,
        time: SystemTime,
    },
    /// Send something under a name of the caller's, to hear by `Event::Delivered` or
    /// `Event::SendRefused` what became of it. Servers without `labeled-response`
    /// and `echo-message` give no answer.
    Labeled {
        label: String,
        command: Box<Command>,
    },
}

/// Why a required account sign-in did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInFailure {
    /// The account or its password was refused, in the words of the server.
    Refused(String),
    /// The server has no sign-in, or not this kind. Also while its services are away.
    NotOffered,
    /// It was asked and gave no answer in time.
    NoAnswer,
}

impl std::fmt::Display for SignInFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self {
            SignInFailure::Refused(why) if !why.is_empty() => {
                return write!(
                    f,
                    "{}: the login was refused: {why}",
                    crate::session::SASL_REQUIRED
                );
            }
            SignInFailure::Refused(_) => "the login was refused",
            SignInFailure::NotOffered => "the server did not accept a SASL login",
            SignInFailure::NoAnswer => "the server did not answer in time",
        };
        write!(f, "{}: {why}", crate::session::SASL_REQUIRED)
    }
}
