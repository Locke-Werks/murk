//! A network's channel list: asked for, kept for a while, and searched.
//!
//! The whole list is fetched once and searched here: servers rate-limit LIST, and a
//! local search is instant and matches topics too.

use murk_core::{ListedChannel, NetworkId};
use murk_proto::isupport::ISupport;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Asks for the list without the thousands of channels that are as good as empty.
pub const COMMAND: &str = "/list >2";
/// The least number of users a channel has in the answer to `COMMAND`.
pub const LEAST_USERS: u32 = 3;
/// A list older than this is asked for again.
pub const MAX_AGE: Duration = Duration::from_secs(10 * 60);
/// How long the server gets to answer.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Follows the count of channels in front ends where Enter joins the first.
pub const JOIN_HINT: &str = "  ·  Enter joins the top match";

/// What to send for the list. Servers that cannot filter by users are asked for all
/// of it; search that with `LEAST_USERS` to get the same channels.
pub fn command_for(isupport: &ISupport) -> &'static str {
    match isupport.get("ELIST") {
        Some(Some(by)) if by.to_ascii_uppercase().contains('U') => COMMAND,
        _ => "/list",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Asked for. An older list can be searched meanwhile.
    Loading,
    Ready,
    /// No answer, or an empty one, and no older list to show.
    Failed,
}

impl State {
    /// The line above the list, with `shown` channels found for `query`.
    pub fn text(self, shown: usize, query: &str) -> String {
        match self {
            State::Loading => "Fetching the channel list…".into(),
            State::Failed => {
                "The server did not send a list. It may be rate limiting; try again in a minute."
                    .into()
            }
            State::Ready => {
                let s = if shown == 1 { "" } else { "s" };
                let asked = asked(query);
                if asked.is_empty() {
                    format!("{shown} channel{s}")
                } else {
                    format!("{shown} channel{s} matching “{asked}”")
                }
            }
        }
    }
}

fn asked(query: &str) -> String {
    query.trim().trim_start_matches('#').to_lowercase()
}

#[derive(Debug, Default)]
struct List {
    /// Each with its name and topic in lower case, to search in.
    channels: Vec<(ListedChannel, String)>,
    received: Option<Instant>,
    asked: Option<Instant>,
    failed: bool,
}

/// The channel lists of all networks. It sends nothing itself: `open` and `refresh`
/// say when to ask.
#[derive(Debug)]
pub struct Browser {
    pub max_age: Duration,
    pub timeout: Duration,
    lists: HashMap<NetworkId, List>,
}

impl Default for Browser {
    fn default() -> Self {
        Browser {
            max_age: MAX_AGE,
            timeout: TIMEOUT,
            lists: HashMap::new(),
        }
    }
}

impl Browser {
    /// The user wants to see the list. Returns `COMMAND` when there is none yet or it
    /// is too old; a caller that knows what the server supports sends `command_for`
    /// in its place. `None` as well while an answer is awaited.
    pub fn open(&mut self, network: NetworkId, now: Instant) -> Option<String> {
        let fresh = self
            .lists
            .get(&network)
            .and_then(|l| l.received)
            .is_some_and(|t| now.saturating_duration_since(t) <= self.max_age);
        if fresh {
            return None;
        }
        self.refresh(network, now)
    }

    /// Ask again, however new the list is, unless an answer is awaited.
    pub fn refresh(&mut self, network: NetworkId, now: Instant) -> Option<String> {
        self.poll(now);
        let list = self.lists.entry(network).or_default();
        if list.asked.is_some() {
            return None;
        }
        list.asked = Some(now);
        list.failed = false;
        Some(COMMAND.to_string())
    }

    /// The server's answer, from `Event::ChannelList`. An empty one means that it
    /// limits how often one may ask, so it does not replace a list we have.
    pub fn received(&mut self, network: NetworkId, channels: Vec<ListedChannel>, now: Instant) {
        let list = self.lists.entry(network).or_default();
        list.asked = None;
        list.failed = channels.is_empty() && list.channels.is_empty();
        if channels.is_empty() {
            return;
        }
        list.received = Some(now);
        list.channels = channels
            .into_iter()
            .map(|mut c| {
                c.topic = murk_proto::format::strip(&c.topic);
                let text = format!("{} {}", c.name, c.topic).to_lowercase();
                (c, text)
            })
            .collect();
    }

    /// Give up on answers that did not come. Call it about once a second while a list
    /// is loading. Returns whether the state of a network changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for list in self.lists.values_mut() {
            if list
                .asked
                .is_some_and(|t| now.saturating_duration_since(t) >= self.timeout)
            {
                list.asked = None;
                list.failed = list.channels.is_empty();
                changed = true;
            }
        }
        changed
    }

    pub fn state(&self, network: NetworkId) -> State {
        match self.lists.get(&network) {
            Some(l) if l.asked.is_some() => State::Loading,
            Some(l) if l.failed => State::Failed,
            _ => State::Ready,
        }
    }

    /// The channels with every word of `query` in their name or topic and at least
    /// `least_users` people, in the server's order: `murk_core` puts the busiest first.
    pub fn search(&self, network: NetworkId, query: &str, least_users: u32) -> Vec<&ListedChannel> {
        let asked = asked(query);
        let words: Vec<&str> = asked.split_whitespace().collect();
        self.lists
            .get(&network)
            .into_iter()
            .flat_map(|l| &l.channels)
            .filter(|(c, text)| c.users >= least_users && words.iter().all(|w| text.contains(w)))
            .map(|(c, _)| c)
            .collect()
    }
}
