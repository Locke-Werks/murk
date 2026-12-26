//! Asking a server for the messages it kept (`draft/chathistory`).

use crate::state::NetworkState;
use std::time::{Duration, SystemTime};

/// A place in a conversation. The msgid is exact and is used where the server
/// accepts one; the time stands in for it everywhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub msgid: Option<String>,
    pub time: SystemTime,
}

impl Anchor {
    pub fn at(time: SystemTime) -> Anchor {
        Anchor { msgid: None, time }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryQuery {
    /// The newest messages, or the newest of those after `after`.
    Latest {
        target: String,
        after: Option<Anchor>,
        limit: u32,
    },
    Before {
        target: String,
        before: Anchor,
        limit: u32,
    },
    /// The oldest messages after a place, so that repeated questions move forward.
    After {
        target: String,
        after: Anchor,
        limit: u32,
    },
    /// The same, up to a second place.
    Between {
        target: String,
        after: Anchor,
        before: Anchor,
        limit: u32,
    },
    /// Which conversations have messages between two times.
    Targets {
        after: SystemTime,
        before: SystemTime,
        limit: u32,
    },
}

impl HistoryQuery {
    pub fn target(&self) -> Option<&str> {
        match self {
            HistoryQuery::Latest { target, .. }
            | HistoryQuery::Before { target, .. }
            | HistoryQuery::After { target, .. }
            | HistoryQuery::Between { target, .. } => Some(target),
            HistoryQuery::Targets { .. } => None,
        }
    }

    pub(crate) fn limit_mut(&mut self) -> &mut u32 {
        match self {
            HistoryQuery::Latest { limit, .. }
            | HistoryQuery::Before { limit, .. }
            | HistoryQuery::After { limit, .. }
            | HistoryQuery::Between { limit, .. }
            | HistoryQuery::Targets { limit, .. } => limit,
        }
    }

    /// The parameters of the CHATHISTORY line.
    pub(crate) fn params(&self, state: &NetworkState) -> Vec<String> {
        let msgids = takes_msgids(state);
        // Others may have been said in the same millisecond. Asking for that
        // millisecond again costs a repeated line, which is recognised.
        let ms = Duration::from_millis(1);
        let lower = |a: &Anchor| reference(a, msgids, a.time.checked_sub(ms).unwrap_or(a.time));
        let upper = |a: &Anchor| reference(a, msgids, a.time + ms);
        let stamp = |t: SystemTime| format!("timestamp={}", crate::time::format(t));
        let (verb, mut rest, limit) = match self {
            HistoryQuery::Latest {
                target,
                after,
                limit,
            } => {
                let from = after.as_ref().map_or("*".to_string(), lower);
                ("LATEST", vec![target.clone(), from], limit)
            }
            HistoryQuery::Before {
                target,
                before,
                limit,
            } => ("BEFORE", vec![target.clone(), upper(before)], limit),
            HistoryQuery::After {
                target,
                after,
                limit,
            } => ("AFTER", vec![target.clone(), lower(after)], limit),
            HistoryQuery::Between {
                target,
                after,
                before,
                limit,
            } => (
                "BETWEEN",
                vec![target.clone(), lower(after), upper(before)],
                limit,
            ),
            HistoryQuery::Targets {
                after,
                before,
                limit,
            } => ("TARGETS", vec![stamp(*after), stamp(*before)], limit),
        };
        let mut v = vec![verb.to_string()];
        v.append(&mut rest);
        v.push(limit.to_string());
        v
    }
}

fn reference(a: &Anchor, msgids: bool, time: SystemTime) -> String {
    match &a.msgid {
        Some(id) if msgids => format!("msgid={id}"),
        _ => format!("timestamp={}", crate::time::format(time)),
    }
}

/// Servers that do not say take both.
fn takes_msgids(state: &NetworkState) -> bool {
    match state.isupport.get("MSGREFTYPES").flatten() {
        Some(list) => list.split(',').any(|t| t.eq_ignore_ascii_case("msgid")),
        None => true,
    }
}

/// Whether this server keeps history that can be asked for.
pub fn supported(state: &NetworkState) -> bool {
    state.has_cap("chathistory") || state.has_cap("draft/chathistory")
}

/// The most messages the server gives at once, when it says so.
pub(crate) fn server_limit(state: &NetworkState) -> Option<u32> {
    state
        .isupport
        .get("CHATHISTORY")
        .or_else(|| state.isupport.get("DRAFT/CHATHISTORY"))
        .flatten()
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
}

/// The end of an answer to a `HistoryQuery`. Its messages came before it, as lines
/// with `history` set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPage {
    /// The question, with the limit that was really asked for.
    pub query: HistoryQuery,
    /// Messages in the answer, those included that Murk has no line for.
    pub count: u32,
    pub oldest: Option<Anchor>,
    pub newest: Option<Anchor>,
    /// For `Targets`: conversations and when something was last said in them.
    pub targets: Vec<(String, SystemTime)>,
}

impl HistoryPage {
    /// Whether the server had less than was asked for, so that there is no more.
    pub fn complete(&self) -> bool {
        let limit = match &self.query {
            HistoryQuery::Latest { limit, .. }
            | HistoryQuery::Before { limit, .. }
            | HistoryQuery::After { limit, .. }
            | HistoryQuery::Between { limit, .. }
            | HistoryQuery::Targets { limit, .. } => *limit,
        };
        self.count < limit
    }
}

/// Why something was not possible, as far as the server said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The channel is by invitation only.
    Invite,
    /// It needs a key, or the one given is wrong.
    Key,
    Banned,
    Full,
    /// Only people who are logged in may do this.
    Account,
    /// The channel or person does not exist.
    Missing,
    /// We are in too many channels.
    TooMany,
    /// Moderated, or closed to people outside.
    NotAllowed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: Reason,
    /// The server's own words.
    pub text: String,
}
