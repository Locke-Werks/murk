//! Fetching what was said while we were away.
//!
//! What is missing is written down as a gap in the log before the first question,
//! and shrinks with every page, so that an interruption at any point leaves a gap
//! that says what still has to be fetched.

use super::App;
use murk_core::history;
use murk_core::{Anchor, Command, HistoryPage, HistoryQuery, NetworkId, Reason, Refusal};
use murk_store::{Gap, GapReason, SERVER_BUFFER};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

/// A question without an answer for this long is given up, or it would block others.
const PATIENCE: Duration = Duration::from_secs(120);
/// How far back to look for private messages when the log says nothing.
const FIRST_LOOK: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUp {
    /// Messages asked for at once. Servers may give fewer.
    pub page: u32,
    /// After this many pages the newest messages are fetched and what is between
    /// stays a gap, see `App::fill_gap`.
    pub max_pages: u32,
    /// Conversations of one network that are fetched at the same time.
    pub at_once: usize,
}

impl Default for CatchUp {
    fn default() -> Self {
        CatchUp {
            page: 100,
            max_pages: 20,
            at_once: 4,
        }
    }
}

/// How far a conversation is with catching up. `got` counts messages, also those
/// that were in the log already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Waiting,
    Asked { got: u32 },
    Done { got: u32 },
    Failed(Refusal),
}

impl Progress {
    fn over(&self) -> bool {
        matches!(self, Progress::Done { .. } | Progress::Failed(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing is known of this conversation: its last messages will do.
    First,
    /// Everything after a place, page by page.
    Forward,
    /// Too much was missed. The newest page, with a gap before it.
    Newest,
    /// What is missing between two places.
    Between(SystemTime),
}

#[derive(Debug)]
struct Job {
    network: NetworkId,
    name: String,
    step: Step,
    from: Anchor,
    gap: Option<i64>,
    pages: u32,
    got: u32,
    progress: Progress,
    asked: Option<Instant>,
}

#[derive(Debug)]
struct Targets {
    since: SystemTime,
    after: SystemTime,
    gap: Option<i64>,
    asked: Instant,
}

#[derive(Debug, Default)]
pub(super) struct Catching {
    jobs: Vec<Job>,
    order: Vec<(NetworkId, String)>,
    /// Networks that have said what they support.
    ready: HashSet<NetworkId>,
    /// Networks that are up only to be looked at.
    visits: HashSet<NetworkId>,
    targets: HashMap<NetworkId, Targets>,
    /// When a connection ended.
    left: HashMap<NetworkId, SystemTime>,
}

pub(super) fn is_channel(name: &str) -> bool {
    name.starts_with(['#', '&', '!', '+'])
}

impl App {
    /// The conversations to catch up on first, most important first. The others
    /// follow, private ones before channels.
    pub fn prefer(&mut self, order: Vec<(NetworkId, String)>) {
        self.catching.order = order;
    }

    /// How far a conversation is. `None` when there was nothing to do since the
    /// network connected.
    pub fn progress(&self, network: NetworkId, name: &str) -> Option<&Progress> {
        let mine = |j: &&Job| j.network == network && j.name.eq_ignore_ascii_case(name);
        let mut jobs = self.catching.jobs.iter().filter(mine);
        jobs.clone()
            .find(|j| !j.progress.over())
            .or_else(|| jobs.next_back())
            .map(|j| &j.progress)
    }

    /// Whether something is still being fetched, on one network or on any.
    pub fn catching_up(&self, network: Option<NetworkId>) -> bool {
        let c = &self.catching;
        let mine = |n: NetworkId| network.is_none_or(|x| x == n);
        c.jobs.iter().any(|j| mine(j.network) && !j.progress.over())
            || c.targets.keys().any(|n| mine(*n))
            || c.visits.iter().any(|n| mine(*n) && !c.ready.contains(n))
    }

    /// What is known to be missing in a conversation, oldest first. Kept in the log.
    pub fn gaps(&self, idx: usize) -> Vec<Gap> {
        let (Some(store), Some(b)) = (&self.store, self.buffers.get(idx)) else {
            return Vec::new();
        };
        let Some(name) = &b.name else {
            return Vec::new();
        };
        store
            .gaps(&self.net_name(b.network), name)
            .unwrap_or_default()
    }

    /// Ask the server again for what is missing in a gap.
    pub fn fill_gap(&mut self, id: i64) {
        let Some((net, name, gap)) = self.store.as_ref().and_then(|s| s.gap(id).ok().flatten())
        else {
            return;
        };
        let Some(network) = self.network_named(&net) else {
            return;
        };
        if !self.registered(network) || !self.keeps_history(network) {
            return;
        }
        self.queue_gap(network, &name, &gap);
        self.next_jobs(network);
    }

    /// Connect these suspended networks only to fetch what was missed, without
    /// entering their channels, and leave the others alone. It is over when
    /// `catching_up` says so for each of them; then `suspend`, or `resume` to stay.
    ///
    /// Many servers give the history of a channel only to people in it. Such a
    /// conversation ends as `Progress::Failed`, and its gap waits for the next join.
    pub fn refresh(&mut self, networks: &[NetworkId]) {
        for id in networks {
            self.catching.ready.remove(id);
            self.catching.visits.insert(*id);
        }
        self.engine.resume_only(networks, false);
    }

    pub(super) fn visiting(&self, network: NetworkId) -> bool {
        self.catching.visits.contains(&network)
    }

    /// Networks that were up only to be looked at and now stay.
    pub(super) fn end_visits(&mut self) -> Vec<NetworkId> {
        self.catching.visits.drain().collect()
    }

    pub(super) fn network_named(&self, name: &str) -> Option<NetworkId> {
        self.networks
            .iter()
            .find(|(_, n)| n.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    }

    pub(super) fn keeps_history(&self, network: NetworkId) -> bool {
        self.engine.with_state(network, history::supported) == Some(true)
    }

    /// The newest message we have, to ask for what came after it.
    fn newest(&self, network: NetworkId, name: &str) -> Option<Anchor> {
        let store = self.store.as_ref()?;
        let (time, msgid) = store
            .newest_chat(&self.net_name(network), name)
            .ok()
            .flatten()?;
        Some(Anchor { msgid, time })
    }

    fn open_gaps(&self, network: NetworkId, name: &str) -> Vec<Gap> {
        let gaps = self
            .store
            .as_ref()
            .and_then(|s| s.gaps(&self.net_name(network), name).ok());
        let mut gaps = gaps.unwrap_or_default();
        gaps.retain(|g| g.reason == GapReason::Open);
        gaps
    }

    fn add_gap(
        &self,
        network: NetworkId,
        name: &str,
        from: SystemTime,
        to: SystemTime,
        reason: GapReason,
    ) -> Option<i64> {
        let store = self.store.as_ref()?;
        store
            .add_gap(&self.net_name(network), name, from, to, reason)
            .ok()
    }

    fn remove_gap(&self, id: Option<i64>) {
        if let (Some(store), Some(id)) = (&self.store, id) {
            let _ = store.remove_gap(id);
        }
    }

    /// The server has said all it has to say about itself.
    pub(super) fn catch_up_ready(&mut self, network: NetworkId) {
        if self.options.catch_up.is_none() || !self.catching.ready.insert(network) {
            return;
        }
        let visit = self.visiting(network);
        let names: Vec<String> = self
            .buffers
            .iter()
            .filter(|b| b.network == network)
            .filter_map(|b| b.name.clone())
            .collect();
        if !self.keeps_history(network) {
            return;
        }
        for name in &names {
            if visit && is_channel(name) {
                self.catch_up_on(network, name);
            } else if !is_channel(name) {
                for g in self.open_gaps(network, name) {
                    self.queue_gap(network, name, &g);
                }
            }
        }
        // Private messages come from people we may have no conversation with yet.
        let now = SystemTime::now();
        let left = self.open_gaps(network, SERVER_BUFFER);
        let since = match left.first() {
            Some(g) => g.from,
            None => self.last_heard(network).unwrap_or(now - FIRST_LOOK),
        };
        for g in &left {
            self.remove_gap(Some(g.id));
        }
        let gap = self.add_gap(network, SERVER_BUFFER, since, now, GapReason::Open);
        self.catching.targets.insert(
            network,
            Targets {
                since,
                after: since,
                gap,
                asked: Instant::now(),
            },
        );
        self.ask_targets(network);
        self.next_jobs(network);
    }

    /// Time of the last message logged on a network.
    fn last_heard(&self, network: NetworkId) -> Option<SystemTime> {
        let store = self.store.as_ref()?;
        let net = self.net_name(network);
        let known = store.buffers(&net).ok()?;
        known
            .iter()
            .filter_map(|b| store.newest_chat(&net, b).ok().flatten())
            .map(|(t, _)| t)
            .max()
    }

    fn ask_targets(&mut self, network: NetworkId) {
        let Some(limit) = self.options.catch_up.as_ref().map(|c| c.page) else {
            return;
        };
        let Some(t) = self.catching.targets.get_mut(&network) else {
            return;
        };
        t.asked = Instant::now();
        let query = HistoryQuery::Targets {
            after: t.after,
            // Their clock may be ahead of ours.
            before: SystemTime::now() + Duration::from_secs(3600),
            limit,
        };
        self.engine.send(network, Command::Chathistory(query));
    }

    fn targets_page(&mut self, network: NetworkId, page: HistoryPage) {
        let Some(t) = self.catching.targets.get_mut(&network) else {
            return;
        };
        let since = t.since;
        let gap = t.gap;
        let newest = page.targets.iter().map(|(_, t)| *t).max();
        let more = !page.complete() && newest.is_some_and(|n| n > t.after);
        if let Some(n) = newest {
            t.after = n;
        }
        for (name, time) in page.targets {
            let me = self.networks.get(&network).map(|n| n.nick.as_str());
            if is_channel(&name) || me.is_some_and(|m| m.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let known = self.newest(network, &name);
            if known.as_ref().is_none_or(|a| a.time < time) {
                self.catch_up_from(network, &name, known.unwrap_or(Anchor::at(since)));
            }
        }
        if more {
            self.ask_targets(network);
        } else {
            self.catching.targets.remove(&network);
            self.remove_gap(gap);
        }
        self.next_jobs(network);
    }

    /// Without a list, everybody we have a conversation with is asked about.
    fn targets_failed(&mut self, network: NetworkId, unsupported: bool) {
        let Some(t) = self.catching.targets.remove(&network) else {
            return;
        };
        if unsupported {
            self.remove_gap(t.gap);
        }
        let names: Vec<String> = self
            .buffers
            .iter()
            .filter(|b| b.network == network)
            .filter_map(|b| b.name.clone())
            .filter(|n| !is_channel(n))
            .collect();
        for name in names {
            self.catch_up_on(network, &name);
        }
        self.next_jobs(network);
    }

    /// We are in a channel, or look at a conversation, after having been away.
    pub(super) fn catch_up_on(&mut self, network: NetworkId, name: &str) {
        if self.options.catch_up.is_none() {
            return;
        }
        let deleted = || {
            let i = self.find(network, Some(name))?;
            self.buffers[i].deleted().map(Anchor::at)
        };
        let anchor = self.newest(network, name).or_else(deleted);
        if !self.keeps_history(network) {
            self.note_lost(network, name, anchor.map(|a| a.time));
            return;
        }
        match anchor {
            Some(a) => self.catch_up_from(network, name, a),
            None => self.push_job(
                network,
                name,
                Step::First,
                Anchor::at(SystemTime::now()),
                None,
            ),
        }
        self.next_jobs(network);
    }

    fn catch_up_from(&mut self, network: NetworkId, name: &str, from: Anchor) {
        let busy = self.catching.jobs.iter().any(|j| {
            j.network == network
                && j.name.eq_ignore_ascii_case(name)
                && matches!(j.step, Step::Forward | Step::Newest)
                && !j.progress.over()
        });
        if busy {
            return;
        }
        for g in self.open_gaps(network, name) {
            if g.from >= from.time {
                // Nothing came after it, so the new question covers it.
                self.remove_gap(Some(g.id));
            } else {
                self.queue_gap(network, name, &g);
            }
        }
        let gap = self.add_gap(network, name, from.time, SystemTime::now(), GapReason::Open);
        self.push_job(network, name, Step::Forward, from, gap);
    }

    fn queue_gap(&mut self, network: NetworkId, name: &str, gap: &Gap) {
        let queued = |j: &Job| j.gap == Some(gap.id) && !j.progress.over();
        if !self.catching.jobs.iter().any(queued) {
            let from = Anchor::at(gap.from);
            self.push_job(network, name, Step::Between(gap.to), from, Some(gap.id));
        }
    }

    fn push_job(
        &mut self,
        network: NetworkId,
        name: &str,
        step: Step,
        from: Anchor,
        gap: Option<i64>,
    ) {
        self.catching.jobs.retain(|j| {
            !(j.progress.over() && j.network == network && j.name.eq_ignore_ascii_case(name))
        });
        self.catching.jobs.push(Job {
            network,
            name: name.to_string(),
            step,
            from,
            gap,
            pages: 0,
            got: 0,
            progress: Progress::Waiting,
            asked: None,
        });
    }

    /// The server keeps nothing: what was said in a channel meanwhile is lost.
    fn note_lost(&mut self, network: NetworkId, name: &str, newest: Option<SystemTime>) {
        let was_there = self
            .find(network, Some(name))
            .is_some_and(|i| self.buffers[i].was_joined);
        let left = self.catching.left.get(&network).filter(|_| was_there);
        let Some(from) = left.copied().or(newest) else {
            return;
        };
        let now = SystemTime::now();
        if now <= from || !is_channel(name) {
            return;
        }
        let net = self.net_name(network);
        let Some(store) = &self.store else { return };
        let last = store.gaps(&net, name).unwrap_or_default().pop();
        // Away again before anybody spoke: that is one gap, not two.
        match last {
            Some(g) if g.reason == GapReason::NotKept && newest.is_none_or(|n| n <= g.to) => {
                let _ = store.set_gap(g.id, g.from, now, g.reason);
            }
            _ => {
                let _ = store.add_gap(&net, name, from, now, GapReason::NotKept);
            }
        }
    }

    /// Ask the next questions of a network, as many as may be open at once.
    fn next_jobs(&mut self, network: NetworkId) {
        let Some(c) = self.options.catch_up.clone() else {
            return;
        };
        loop {
            let jobs = &self.catching.jobs;
            let active = |j: &&Job| j.network == network && j.asked.is_some();
            if jobs.iter().filter(active).count() >= c.at_once.max(1) {
                return;
            }
            let order = &self.catching.order;
            let rank = |j: &Job| {
                let place = order
                    .iter()
                    .position(|(n, name)| *n == network && name.eq_ignore_ascii_case(&j.name));
                (place.unwrap_or(usize::MAX), is_channel(&j.name))
            };
            // Answers name the conversation only, so one question each at a time.
            let free = |j: &Job| {
                !jobs
                    .iter()
                    .any(|o| active(&o) && o.name.eq_ignore_ascii_case(&j.name))
            };
            let next = jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| {
                    j.network == network && !j.progress.over() && j.asked.is_none() && free(j)
                })
                .min_by_key(|(_, j)| rank(j))
                .map(|(i, _)| i);
            let Some(i) = next else { return };
            self.ask(i, c.page);
        }
    }

    fn ask(&mut self, i: usize, limit: u32) {
        let j = &mut self.catching.jobs[i];
        j.asked = Some(Instant::now());
        j.progress = Progress::Asked { got: j.got };
        let target = j.name.clone();
        let query = match j.step {
            Step::First => HistoryQuery::Latest {
                target,
                after: None,
                limit,
            },
            Step::Newest => HistoryQuery::Latest {
                target,
                after: Some(j.from.clone()),
                limit,
            },
            Step::Forward => HistoryQuery::After {
                target,
                after: j.from.clone(),
                limit,
            },
            Step::Between(to) => HistoryQuery::Between {
                target,
                after: j.from.clone(),
                before: Anchor::at(to),
                limit,
            },
        };
        self.engine.send(j.network, Command::Chathistory(query));
    }

    fn asked_job(&self, network: NetworkId, query: &HistoryQuery) -> Option<usize> {
        let target = query.target()?;
        self.catching.jobs.iter().position(|j| {
            j.network == network && j.asked.is_some() && j.name.eq_ignore_ascii_case(target)
        })
    }

    pub(super) fn history_page(&mut self, network: NetworkId, page: HistoryPage) {
        let Some(c) = self.options.catch_up.clone() else {
            return;
        };
        if page.query.target().is_none() {
            return self.targets_page(network, page);
        }
        let Some(i) = self.asked_job(network, &page.query) else {
            return;
        };
        let complete = page.complete();
        let j = &mut self.catching.jobs[i];
        j.asked = None;
        j.pages += 1;
        j.got += page.count;
        let gap = j.gap;
        let done = match (j.step, page.newest) {
            (Step::First, _) => true,
            (Step::Newest, _) => {
                if !complete && let Some(o) = &page.oldest {
                    let from = j.from.time;
                    if let (Some(store), Some(id)) = (&self.store, gap) {
                        let _ = store.set_gap(id, from, o.time, GapReason::Open);
                    }
                    // The gap stays, only smaller.
                    j.gap = None;
                }
                true
            }
            (step, Some(newest)) if !complete && newest != j.from => {
                let to = match step {
                    Step::Between(to) => to,
                    _ => SystemTime::now(),
                };
                j.from = newest;
                if let (Some(store), Some(id)) = (&self.store, gap) {
                    let _ = store.set_gap(id, j.from.time, to, GapReason::Open);
                }
                let spent = j.pages >= c.max_pages.max(1);
                if spent && step == Step::Forward {
                    j.step = Step::Newest;
                }
                if spent && step != Step::Forward {
                    j.gap = None;
                }
                spent && step != Step::Forward
            }
            _ => true,
        };
        if done {
            j.progress = Progress::Done { got: j.got };
            let gap = j.gap;
            self.remove_gap(gap);
        } else {
            j.progress = Progress::Asked { got: j.got };
        }
        self.next_jobs(network);
    }

    pub(super) fn history_failed(
        &mut self,
        network: NetworkId,
        query: HistoryQuery,
        refusal: Refusal,
    ) {
        if query.target().is_none() {
            let unsupported = refusal.reason == Reason::Missing;
            return self.targets_failed(network, unsupported);
        }
        if let Some(i) = self.asked_job(network, &query) {
            self.job_failed(i, refusal);
        }
        self.next_jobs(network);
    }

    fn job_failed(&mut self, i: usize, refusal: Refusal) {
        let j = &mut self.catching.jobs[i];
        j.asked = None;
        // The server may have forgotten the message we refer to, but not its time.
        if refusal.reason == Reason::Other && j.from.msgid.take().is_some() {
            return;
        }
        let final_answer = matches!(
            refusal.reason,
            Reason::Account | Reason::Missing | Reason::NotAllowed | Reason::Banned
        );
        j.progress = Progress::Failed(refusal);
        let (network, gap) = (j.network, j.gap);
        // From outside the channel it says nothing about what we get inside.
        if final_answer
            && !self.visiting(network)
            && let (Some(store), Some(id)) = (&self.store, gap)
            && let Ok(Some((_, _, g))) = store.gap(id)
        {
            let _ = store.set_gap(id, g.from, g.to, GapReason::Refused);
        }
    }

    /// Stop fetching a conversation, or with `None` all of a network.
    pub(super) fn forget_jobs(&mut self, network: NetworkId, name: Option<&str>) {
        self.catching.jobs.retain(|j| {
            j.network != network || name.is_some_and(|n| !j.name.eq_ignore_ascii_case(n))
        });
    }

    /// The connection is gone, and with it the answers it owed us.
    pub(super) fn catch_up_stopped(&mut self, network: NetworkId, was_up: bool) {
        let c = &mut self.catching;
        c.jobs.retain(|j| j.network != network);
        c.targets.remove(&network);
        c.ready.remove(&network);
        if was_up {
            c.left.insert(network, SystemTime::now());
        }
    }

    pub(super) fn forget_catch_up(&mut self, network: NetworkId) {
        self.catch_up_stopped(network, false);
        self.catching.visits.remove(&network);
        self.catching.left.remove(&network);
    }

    pub(super) fn catch_up_tick(&mut self) {
        let late = |t: Instant| t.elapsed() > PATIENCE;
        let mut networks = HashSet::new();
        while let Some(i) = self
            .catching
            .jobs
            .iter()
            .position(|j| j.asked.is_some_and(late))
        {
            networks.insert(self.catching.jobs[i].network);
            self.catching.jobs[i].from.msgid = None;
            let refusal = Refusal {
                reason: Reason::Other,
                text: "The server did not answer".into(),
            };
            self.job_failed(i, refusal);
        }
        let stuck: Vec<NetworkId> = self
            .catching
            .targets
            .iter()
            .filter(|(_, t)| late(t.asked))
            .map(|(n, _)| *n)
            .collect();
        for n in stuck {
            self.targets_failed(n, false);
        }
        for n in networks {
            self.next_jobs(n);
        }
    }
}
