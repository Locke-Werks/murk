//! Deleting from the log. Nothing here happens by itself: only call these for a
//! person who asked for it. In a large log they take a while.

use super::App;
use murk_core::{Line, NetworkId};
use murk_store::{Deleted, Limit};
use std::time::{Duration, SystemTime};

const NO_LOG: &str = "The message log is not open";

impl App {
    /// Delete what the log has of a conversation, with its waiting messages and its
    /// draft, open or not. An open one stays open and is empty. For what a network
    /// itself says the name is `murk_store::SERVER_BUFFER`. Either everything is
    /// deleted or, on an error, nothing.
    ///
    /// What the server still has from before does not come back while the program runs.
    /// Later it may.
    pub fn delete_log(&mut self, network: &str, name: &str) -> Result<Deleted, String> {
        self.delete_from_log(network, Some(name))
    }

    /// `delete_log` for everything of a network, also one that was removed.
    pub fn delete_network_log(&mut self, network: &str) -> Result<Deleted, String> {
        self.delete_from_log(network, None)
    }

    fn delete_from_log(&mut self, network: &str, name: Option<&str>) -> Result<Deleted, String> {
        let store = self.store.as_ref().ok_or(NO_LOG)?;
        let done = match name {
            Some(n) => store.delete_buffer(network, n),
            None => store.delete_network(network),
        };
        let done = done.map_err(|e| format!("Could not delete from the log: {e}"))?;
        // Names in the log that differ only in case are different networks.
        let running: Vec<NetworkId> = self
            .networks
            .iter()
            .filter(|(_, n)| n.name == network)
            .map(|(id, _)| *id)
            .collect();
        for id in running {
            self.forget_deleted(id, name);
        }
        Ok(done)
    }

    /// Whether a line is from before its conversation was deleted.
    pub(super) fn was_deleted(&self, line: &Line) -> bool {
        let name = line.buffer.as_deref().unwrap_or(murk_store::SERVER_BUFFER);
        self.deletions.iter().any(|(network, deleted, at)| {
            *network == line.network
                && line.time <= *at
                && deleted.as_ref().is_none_or(|d| *d == name.to_lowercase())
        })
    }

    fn forget_deleted(&mut self, network: NetworkId, name: Option<&str>) {
        let is = |n: &str| name.is_none_or(|x| x.eq_ignore_ascii_case(n));
        let what = name.map(str::to_lowercase);
        self.deletions
            .retain(|(n, w, _)| *n != network || *w != what);
        self.deletions.push((network, what, SystemTime::now()));
        self.forget_jobs(network, name);
        self.forget_unsent(|q| q.network == network && is(&q.target));
        for i in 0..self.buffers.len() {
            let b = &mut self.buffers[i];
            if b.network != network || !is(b.name.as_deref().unwrap_or(murk_store::SERVER_BUFFER)) {
                continue;
            }
            b.log_deleted();
            let name = b.name.clone();
            self.keep_open(network, name.as_deref(), true);
            if self.views.is_none() && i == self.active {
                self.editor.set(String::new());
            }
        }
    }

    /// Delete the oldest lines over the limits in the settings, and return how many.
    /// Does nothing where no limit is set, which is how the settings start. What is
    /// shown stays until it is loaded again.
    pub fn apply_log_limits(&mut self) -> Result<u64, String> {
        let store = self.store.as_ref().ok_or(NO_LOG)?;
        let explain = |e| format!("Could not shorten the log: {e}");
        let mut lines = 0;
        for network in store.networks().map_err(explain)? {
            let set = self.config.log.limit_for(&network);
            let limit = Limit {
                max_age: set.max_days.map(|d| Duration::from_secs(d as u64 * 86400)),
                max_bytes: set.max_mb.map(|m| m as u64 * 1024 * 1024),
            };
            lines += store.prune(&network, &limit).map_err(explain)?;
        }
        if lines > 0 {
            // The lines are gone either way; the next time gets another chance.
            let _ = store.compact();
        }
        Ok(lines)
    }
}
