//! What has been read and what has not, here and on other devices.

use super::{App, Buffer, NotifyLevel};
use murk_core::{Command, NetworkId};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Servers keep milliseconds. Comparing anything finer would never settle.
fn whole_ms(t: SystemTime) -> SystemTime {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH + Duration::from_millis(d.as_millis() as u64)
}

impl Buffer {
    pub(super) fn seen(&mut self) {
        self.unread = 0;
        self.mentions = 0;
        self.highlighted = false;
    }
}

impl App {
    pub(super) fn mark_place(&mut self, idx: usize) {
        let Some(b) = self.buffers.get_mut(idx) else {
            return;
        };
        // Never back: the view may have been cleared.
        b.read_marker = b.read_marker.max(b.newest_time());
        b.marker_guessed = false;
        self.keep_marker(idx);
    }

    /// In a channel that is new to us, what was said before we came is not missed.
    pub(super) fn start_reading(&mut self, idx: usize) {
        let b = &mut self.buffers[idx];
        if b.read_marker.is_none() && b.newest_time().is_none() {
            b.read_marker = Some(SystemTime::now());
            // Another device may know better, and must not lose its place to this.
            let network = b.network;
            self.buffers[idx].marker_guessed = self.options.sync_read
                && self
                    .engine
                    .with_state(network, |s| s.has_cap("draft/read-marker"))
                    == Some(true);
            if !self.buffers[idx].marker_guessed {
                self.keep_marker(idx);
            }
        }
    }

    /// Everything up to `time` has been read, and what came later has not.
    pub fn mark_read_to(&mut self, idx: usize, time: SystemTime) {
        let Some(b) = self.buffers.get_mut(idx) else {
            return;
        };
        b.read_marker = b.read_marker.max(Some(time));
        b.marker_guessed = false;
        self.keep_marker(idx);
        self.recount(idx);
    }

    /// Write the marker of a conversation down and tell the server.
    fn keep_marker(&mut self, idx: usize) {
        let b = &self.buffers[idx];
        let Some(time) = b.read_marker else { return };
        if let Some(store) = &self.store {
            let net = self.net_name(b.network);
            let name = b.name.as_deref().unwrap_or(murk_store::SERVER_BUFFER);
            let _ = store.set_read_marker(&net, name, time);
        }
        let time = whole_ms(time);
        if self.options.sync_read
            && self.registered(b.network)
            && b.server_marker.is_none_or(|t| t < time)
            && let Some(target) = b.name.clone()
        {
            self.engine
                .send(b.network, Command::MarkRead { target, time });
            self.buffers[idx].server_marker = Some(time);
        }
    }

    /// Another device has read up to here, or the server repeats what we told it.
    pub(super) fn marker_from_server(
        &mut self,
        network: NetworkId,
        target: &str,
        time: Option<SystemTime>,
    ) {
        if !self.options.sync_read {
            return;
        }
        let Some(idx) = self.find(network, Some(target)) else {
            if let (Some(store), Some(t)) = (&self.store, time) {
                let _ = store.set_read_marker(&self.net_name(network), target, t);
            }
            return;
        };
        let b = &mut self.buffers[idx];
        b.server_marker = time.map(whole_ms);
        if std::mem::take(&mut b.marker_guessed) && time.is_some() {
            b.read_marker = None;
        }
        let ours = b.read_marker.map(whole_ms);
        if ours < b.server_marker {
            b.read_marker = time;
            self.keep_marker(idx);
            self.recount(idx);
        } else if ours > b.server_marker {
            // Read here without a connection, which the server does not know yet.
            self.keep_marker(idx);
        }
    }

    /// Count again what is unread, from the log or else from what is loaded.
    pub(super) fn recount(&mut self, idx: usize) {
        let b = &self.buffers[idx];
        let after = b.read_marker;
        let logged = self.store.as_ref().and_then(|s| {
            let name = b.name.as_deref().unwrap_or(murk_store::SERVER_BUFFER);
            s.missed(&self.net_name(b.network), name, after).ok()
        });
        let (all, mentions) = logged.unwrap_or_else(|| {
            let missed =
                |l: &&murk_core::Line| !l.own && l.is_chat() && after.is_none_or(|t| l.time > t);
            let lines = b.lines.iter().filter(missed);
            let named = lines.clone().filter(|l| l.highlight).count();
            (lines.count() as u32, named as u32)
        });
        let query = b.name.is_some() && !b.is_channel_like();
        let on_screen = self.viewed().contains(&idx);
        let level = self.notify_level(idx);
        let b = &mut self.buffers[idx];
        b.seen();
        b.unread = match level {
            _ if on_screen => 0,
            NotifyLevel::None => 0,
            NotifyLevel::Mentions => mentions,
            _ => all,
        };
        if b.unread > 0 {
            b.mentions = if query { all } else { mentions };
            b.highlighted = b.mentions > 0 || level == NotifyLevel::All;
        }
    }
}
