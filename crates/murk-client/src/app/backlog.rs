//! Which lines a conversation shows, and where older ones go.
//!
//! The log is read backwards by time, but lines are not always shown in that order:
//! a live line stands last whatever its clock says. So every shown line knows its
//! place in the log, and a page brings only what is not shown already.

use super::{App, Buffer};
use murk_core::session::contains_any;
use murk_core::{Command, Line, NetworkId};
use murk_store::{Position, Stored};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How long the server gets before the same question is asked again.
const ASK_AGAIN: Duration = Duration::from_secs(60);
/// A line dated further ahead than this has a wrong clock.
const CLOCK_SLACK: Duration = Duration::from_secs(24 * 3600);

/// Whether a time is too far ahead to be true. Such a line never moves the read mark,
/// so it must not count as unread by its time either.
pub fn is_wrong_clock(t: SystemTime) -> bool {
    t > SystemTime::now() + CLOCK_SLACK
}

/// What is known about the line at the same index of `Buffer::lines`.
#[derive(Debug, Clone, Copy)]
struct Key {
    serial: u64,
    logged: Option<Position>,
}

fn key(logged: Option<Position>) -> Key {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Key {
        serial: NEXT.fetch_add(1, Ordering::Relaxed),
        logged,
    }
}

fn logged_line(buf: &Buffer, s: Stored) -> Line {
    Line {
        network: buf.network,
        buffer: buf.name.clone(),
        kind: s.kind,
        sender: s.sender,
        sender_host: None,
        text: s.text,
        time: s.time,
        msgid: s.msgid,
        own: s.own,
        highlight: s.highlight,
        history: true,
        reply_to: s.reply_to,
    }
}

#[derive(Debug, Default)]
pub(super) struct Backlog {
    keys: VecDeque<Key>,
    /// Every line in the log that is not shown sorts before this. `None` until
    /// something was loaded.
    bound: Option<Position>,
    /// The last question to the server, by what it was anchored to.
    asked: Option<(Option<String>, Instant)>,
    /// When the log of the conversation was deleted. What the server still has from
    /// before is not fetched again.
    deleted: Option<SystemTime>,
}

impl Buffer {
    /// Numbers that stay with the lines, in the order of `lines`: the same number is
    /// the same line, wherever it moved. `None` when `lines` was changed from outside.
    pub fn serials(&self) -> Option<impl Iterator<Item = u64> + '_> {
        (self.backlog.keys.len() == self.lines.len())
            .then(|| self.backlog.keys.iter().map(|k| k.serial))
    }

    /// `lines` is public, and may have been cleared or cut short.
    fn sync_keys(&mut self) {
        let n = self.lines.len();
        self.backlog.keys.resize_with(n, || key(None));
    }

    /// Show a line below all others.
    pub(super) fn push(&mut self, line: Line, logged: Option<Position>) {
        self.sync_keys();
        self.rev += 1;
        self.lines.push_back(line);
        self.backlog.keys.push_back(key(logged));
    }

    /// Drop the oldest line when there are too many, unless somebody is reading back
    /// and may be looking at it. It can be paged in again.
    pub(super) fn trim(&mut self, cap: usize) {
        self.sync_keys();
        if self.lines.len() <= cap || self.scroll > 0 {
            return;
        }
        self.lines.pop_front();
        if let Some(Key {
            logged: Some(p), ..
        }) = self.backlog.keys.pop_front()
        {
            let after = Position { id: p.id + 1, ..p };
            self.backlog.bound = self.backlog.bound.max(Some(after));
            self.oldest_id = Some(p.id);
            self.history_exhausted = false;
        }
    }

    /// Show a line the server replayed, where its time puts it. One that belongs
    /// further up than what is loaded is left out: it comes with its page of the log.
    pub(super) fn insert(&mut self, line: Line, logged: Option<Position>) {
        self.sync_keys();
        // The place that fits most of the lines, so that one with a wrong clock does
        // not draw everything to it. At the end, that is every line not newer.
        let mut misfits = self.lines.iter().filter(|l| l.time > line.time).count();
        let (mut at, mut fewest) = (self.lines.len(), misfits);
        for (i, l) in self.lines.iter().enumerate().rev() {
            if l.time > line.time {
                misfits -= 1;
            } else {
                misfits += 1;
            }
            if misfits < fewest {
                (at, fewest) = (i, misfits);
            }
        }
        // Above everything, there may be lines in between that are not loaded.
        if at == 0
            && !self.history_exhausted
            && let Some(p) = logged
            && self.backlog.bound.is_none_or(|bound| p < bound)
        {
            return;
        }
        self.rev += 1;
        self.lines.insert(at, line);
        self.backlog.keys.insert(at, key(logged));
    }

    /// Show a line of the log among the ones loaded, at the place that fits most of
    /// those that are in the log as well.
    fn insert_logged(&mut self, line: Line, at: Position) {
        self.sync_keys();
        let places = self.backlog.keys.iter().map(|k| k.logged);
        let later = |p: &Position| *p > at;
        let mut misfits = places.clone().flatten().filter(later).count();
        let (mut place, mut fewest) = (self.lines.len(), misfits);
        for (i, p) in places.enumerate().rev() {
            match p {
                Some(p) if later(&p) => misfits -= 1,
                Some(_) => misfits += 1,
                None => {}
            }
            if misfits < fewest {
                (place, fewest) = (i, misfits);
            }
        }
        self.rev += 1;
        self.lines.insert(place, line);
        self.backlog.keys.insert(place, key(Some(at)));
    }

    /// Whether a replayed line is shown already, for when there is no log to tell.
    pub(super) fn shows(&self, line: &Line) -> bool {
        self.lines.iter().any(|l| match (&l.msgid, &line.msgid) {
            (Some(a), Some(b)) => a == b,
            (None, None) => {
                l.time == line.time
                    && l.kind == line.kind
                    && l.sender == line.sender
                    && l.text == line.text
            }
            _ => false,
        })
    }

    fn drop_hidden(&mut self, words: &[String]) {
        self.sync_keys();
        let hidden: Vec<bool> = self.lines.iter().map(|l| hides(words, l)).collect();
        if !hidden.contains(&true) {
            return;
        }
        let mut at = hidden.iter();
        self.lines.retain(|_| !at.next().unwrap());
        let mut at = hidden.iter();
        self.backlog.keys.retain(|_| !at.next().unwrap());
        self.rev += 1;
    }

    /// Forget what was shown, so that paging starts at the newest line again.
    pub(super) fn clear(&mut self) {
        self.lines.clear();
        self.backlog = Backlog {
            deleted: self.backlog.deleted,
            ..Backlog::default()
        };
        self.oldest_id = None;
        self.history_exhausted = false;
        self.scroll = 0;
        self.rev += 1;
    }

    pub(super) fn log_deleted(&mut self) {
        self.clear();
        self.reactions.clear();
        self.draft.clear();
        self.reply = None;
        self.seen();
        let now = SystemTime::now();
        self.read_marker = Some(now);
        self.marker_guessed = false;
        self.backlog.deleted = Some(now);
    }

    pub(super) fn deleted(&self) -> Option<SystemTime> {
        self.backlog.deleted
    }

    /// The connection is gone, and with it the answers it owed us.
    pub(super) fn forget_asked(&mut self) {
        self.backlog.asked = None;
    }

    /// How far somebody has read who has seen every line: up to the newest message
    /// from someone else, as only those can be missed. Not simply the last line,
    /// whose clock may be wrong, or our own and ahead of the server's.
    pub(super) fn newest_time(&self) -> Option<SystemTime> {
        let now = SystemTime::now();
        self.newest_of_others()
            .or(self.lines.back().map(|l| l.time.min(now)))
    }

    /// The same, if somebody else said anything.
    pub(super) fn newest_of_others(&self) -> Option<SystemTime> {
        self.lines
            .iter()
            .filter(|l| !l.own && l.is_chat())
            .map(|l| l.time)
            .filter(|t| !is_wrong_clock(*t))
            .max()
    }

    /// What to ask the server for older messages than: a msgid or a timestamp.
    fn anchor(&self) -> Option<String> {
        let chat = self.lines.iter().find(|l| l.is_chat());
        if let Some(id) = chat.and_then(|l| l.msgid.clone()) {
            return Some(id);
        }
        // Others may have been said in the same millisecond; what we have is not
        // shown twice.
        let first = self.lines.front()?.time + Duration::from_millis(1);
        Some(murk_core::time::format(first))
    }
}

/// Whether a message is not to be shown. Like the log, it hides only what others
/// wrote in a conversation.
pub(super) fn hides(words: &[String], l: &Line) -> bool {
    !l.own && l.is_chat() && l.buffer.is_some() && contains_any(&l.text, words)
}

impl App {
    /// Take over `hidden_words` after the settings changed: messages with a new word go
    /// from the conversations, and those of a word that was taken out come back from the
    /// log. `tick` does it too, and so does the next message.
    pub fn apply_hidden_words(&mut self) {
        if self.hidden == self.config.ui.hidden_words {
            return;
        }
        let words = self.config.ui.hidden_words.clone();
        let before = std::mem::replace(&mut self.hidden, words);
        if let Some(store) = &self.store {
            let _ = store.hide(&self.hidden);
        }
        for i in 0..self.buffers.len() {
            let mut b = self.buffers.remove(i);
            b.drop_hidden(&self.hidden);
            self.bring_back(&mut b, &before);
            self.buffers.insert(i, b);
            if self.options.count_missed {
                self.recount(i);
            }
        }
    }

    /// Show the messages that only the words `before` kept out, as far up as is loaded.
    fn bring_back(&self, buf: &mut Buffer, before: &[String]) {
        let Some(store) = &self.store else { return };
        // Without a bound there was nothing in the log yet to load.
        let start = Position { time_ms: 0, id: 0 };
        let bound = buf.backlog.bound.unwrap_or(start);
        let Some(name) = buf.name.clone().filter(|_| !before.is_empty()) else {
            return;
        };
        let net = self.net_name(buf.network);
        let mut end = None;
        while let Ok(page) = store.page_before(&net, &name, end, 500) {
            let Some(first) = page.first() else { return };
            end = Some(Position::new(first.time, first.id));
            for s in page {
                let at = Position::new(s.time, s.id);
                let line = logged_line(buf, s);
                if at >= bound && hides(before, &line) {
                    buf.insert_logged(line, at);
                }
            }
            if end < Some(bound) {
                return;
            }
        }
    }

    /// Bring the next page of the log into `buf`. Returns whether it had any lines.
    pub(super) fn load_history(&self, buf: &mut Buffer) -> bool {
        let Some(store) = &self.store else {
            buf.history_exhausted = true;
            return false;
        };
        buf.sync_keys();
        let net = self.net_name(buf.network);
        let name = buf.name.as_deref().unwrap_or(murk_store::SERVER_BUFFER);
        let shown: HashSet<i64> = buf
            .backlog
            .keys
            .iter()
            .filter_map(|k| k.logged)
            .map(|p| p.id)
            .chain(self.adding)
            .collect();
        let limit = self.config.ui.scrollback_page.max(1);
        let page = loop {
            let Ok(mut page) = store.page_before(&net, name, buf.backlog.bound, limit) else {
                return false;
            };
            buf.history_exhausted = (page.len() as u32) < limit;
            if let Some(first) = page.first() {
                buf.oldest_id = Some(first.id);
                buf.backlog.bound = Some(Position::new(first.time, first.id));
            }
            page.retain(|s| !shown.contains(&s.id));
            if !page.is_empty() || buf.history_exhausted {
                break page;
            }
        };
        let ids: Vec<&str> = page.iter().filter_map(|s| s.msgid.as_deref()).collect();
        if let Ok(rs) = store.reactions(&net, name, &ids) {
            for (msgid, emoji, nick) in rs {
                buf.add_reaction(msgid, emoji, nick);
            }
        }
        let any = !page.is_empty();
        for s in page.into_iter().rev() {
            buf.rev += 1;
            let at = Position::new(s.time, s.id);
            buf.backlog.keys.push_front(key(Some(at)));
            let line = logged_line(buf, s);
            buf.lines.push_front(line);
        }
        any
    }

    /// Page older lines into the active buffer when scrolled to the top.
    pub fn load_older(&mut self) {
        self.load_older_in(self.active);
    }

    /// The next page from the log, or once that has no more, from the server.
    pub fn load_older_in(&mut self, idx: usize) {
        if idx >= self.buffers.len() {
            return;
        }
        let mut buf = self.buffers.remove(idx);
        let more = !buf.history_exhausted && self.load_history(&mut buf);
        if !more && buf.history_exhausted {
            self.ask_older(&mut buf);
        }
        self.buffers.insert(idx, buf);
    }

    fn ask_older(&self, buf: &mut Buffer) {
        let Some(target) = buf.name.clone() else {
            return;
        };
        if buf.backlog.deleted.is_some() {
            return;
        }
        let before = buf.anchor();
        // Scrolling against the top asks again and again.
        if let Some((anchor, when)) = &buf.backlog.asked
            && *anchor == before
            && when.elapsed() < ASK_AGAIN
        {
            return;
        }
        if !self.registered(buf.network) {
            return;
        }
        buf.backlog.asked = Some((before.clone(), Instant::now()));
        self.engine.send(
            buf.network,
            Command::History {
                target,
                before,
                limit: 100,
            },
        );
    }

    pub(super) fn registered(&self, network: NetworkId) -> bool {
        self.engine.with_state(network, |s| s.registered) == Some(true)
    }
}
