//! File transfers as a list shows them.

use murk_client::App;
use murk_client::dcc::{State, Transfer, Unreachable, human_size};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: u32,
    pub network: String,
    pub nick: String,
    pub filename: String,
    /// incoming or outgoing.
    pub direction: &'static str,
    /// offered, waiting, active, done, failed, declined or cancelled. Waiting
    /// is any transfer under way that has no connection yet.
    pub state: &'static str,
    /// 0 to 1; stays 0 while the size is unknown.
    pub progress: f64,
    pub done: u64,
    pub total: Option<u64>,
    pub bytes_per_second: Option<u64>,
    pub seconds_left: Option<u64>,
    /// What there is to say about the state, in words.
    pub detail: String,
    /// Where the file is, once the transfer is done.
    pub path: Option<String>,
    /// An ended download whose next offer would go on where it stopped.
    pub resumable: bool,
    pub actions: Actions,
    /// us or them, when a transfer failed because that side could not be reached.
    pub unreachable: Option<&'static str>,
}

/// What the user can do with a transfer now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Actions {
    pub accept: bool,
    pub decline: bool,
    pub cancel: bool,
    pub retry: bool,
    /// Open the received file.
    pub open: bool,
}

/// Every transfer on the list, newest first.
pub fn items(app: &App) -> Vec<Item> {
    app.transfers
        .list
        .iter()
        .rev()
        .map(|t| {
            let network = app
                .networks
                .get(&t.network)
                .map(|n| n.name.clone())
                .unwrap_or_default();
            item(t, network)
        })
        .collect()
}

/// How many transfers are under way, waiting for a connection included. Offers
/// the user has yet to answer do not count.
pub fn active(app: &App) -> usize {
    app.transfers.list.iter().filter(|t| under_way(t)).count()
}

fn under_way(t: &Transfer) -> bool {
    matches!(t.state, State::Waiting | State::Active)
}

fn item(t: &Transfer, network: String) -> Item {
    let state = match &t.state {
        State::Offered => "offered",
        State::Active if t.connected => "active",
        State::Waiting | State::Active => "waiting",
        State::Done => "done",
        State::Failed(_) if t.cancelled => "cancelled",
        State::Failed(_) => "failed",
        State::Declined => "declined",
    };
    let done = t.state == State::Done;
    let offered = t.state == State::Offered;
    let resumable = t.resumable();
    Item {
        id: t.id,
        network,
        nick: t.peer.clone(),
        filename: t.filename.clone(),
        direction: if t.outgoing { "outgoing" } else { "incoming" },
        state,
        progress: match t.size {
            _ if done => 1.0,
            Some(size) if size > 0 => (t.done as f64 / size as f64).min(1.0),
            _ => 0.0,
        },
        done: t.done,
        total: t.size,
        bytes_per_second: t.speed().map(|s| s as u64),
        seconds_left: t.seconds_left(),
        detail: detail(t, state, resumable),
        path: t
            .path
            .as_ref()
            .filter(|_| done)
            .map(|p| p.display().to_string()),
        resumable,
        actions: Actions {
            accept: offered,
            decline: offered,
            cancel: under_way(t),
            retry: t.can_retry(),
            open: done && !t.outgoing,
        },
        unreachable: t.unreachable.map(|u| match u {
            Unreachable::Us => "us",
            Unreachable::Them => "them",
        }),
    }
}

fn detail(t: &Transfer, state: &str, resumable: bool) -> String {
    let size = t
        .size
        .map(human_size)
        .unwrap_or_else(|| "size unknown".into());
    let mut text = match state {
        "waiting" => format!("{size}, waiting for {}", t.peer),
        "active" => {
            let mut s = match t.size {
                Some(_) => format!("{} of {size}", human_size(t.done)),
                None => human_size(t.done),
            };
            if let Some(speed) = t.speed() {
                s.push_str(&format!(", {}/s", human_size(speed as u64)));
            }
            if let Some(left) = t.seconds_left() {
                s.push_str(&format!(", {} left", span(left)));
            }
            s
        }
        "done" => human_size(t.done),
        "cancelled" => "Cancelled".into(),
        "declined" => "Declined".into(),
        _ => match &t.state {
            State::Failed(e) => e.clone(),
            _ => size,
        },
    };
    if resumable {
        text.push_str("; the part received is kept to resume from");
    }
    text
}

fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::span;

    #[test]
    fn spans() {
        assert_eq!(span(59), "59 s");
        assert_eq!(span(61), "2 min");
        assert_eq!(span(3700), "1 h 1 min");
    }
}
