//! Networks from the settings: starting, bringing back, changing and renaming them.

use super::{App, Network, secret_keys};
use murk_config::SecretError;
use murk_core::{Command, ConnState, LineKind, NetworkConfig, NetworkId, Refusal};
use std::time::SystemTime;

/// Somebody wants us in a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub network: NetworkId,
    pub channel: String,
    pub by: String,
    pub time: SystemTime,
}

/// How many invitations and refusals are kept for a front end that does not look.
const KEPT: usize = 32;

pub(super) fn keep<T>(list: &mut Vec<T>, item: T) {
    if list.len() >= KEPT {
        list.remove(0);
    }
    list.push(item);
}

impl App {
    pub(super) fn engine_config(
        &self,
        net: &murk_config::Network,
    ) -> Result<NetworkConfig, String> {
        let mut cfg = self
            .config
            .engine_config(net, self.host.secrets.as_ref())
            .map_err(|e| e.to_string())?;
        cfg.name = net.name.clone();
        cfg.pacing = self.pacing.clone();
        cfg.history_on_join = self.options.catch_up.is_none();
        cfg.hold_untrusted = self.options.hold_untrusted;
        Ok(cfg)
    }

    pub(super) fn add_network(
        &mut self,
        net: &murk_config::Network,
        start: bool,
    ) -> Result<NetworkId, String> {
        let cfg = self.engine_config(net)?;
        let nick = cfg.nick.clone();
        let (id, state) = if start {
            (self.engine.add_network(cfg), ConnState::Connecting)
        } else {
            (
                self.engine.add_network_stopped(cfg),
                ConnState::Disconnected,
            )
        };
        self.networks.insert(
            id,
            Network {
                name: net.name.clone(),
                state,
                nick,
                detail: None,
            },
        );
        self.load_unsent(id);
        Ok(id)
    }

    /// Bring back a network from the settings with the conversations that were open
    /// when the program last ran (see `Options::open_views`), to be read without a
    /// connection. `connect` starts it later, and it keeps its id.
    pub fn restore(&mut self, name: &str) -> Result<NetworkId, String> {
        if let Some(id) = self.network_named(name) {
            return Ok(id);
        }
        let net = self
            .config
            .network(name)
            .cloned()
            .ok_or_else(|| format!("No network named {name}"))?;
        let id = self.add_network(&net, false)?;
        let idx = self.buffer_index(id, None);
        let open = match &self.store {
            Some(s) if self.options.open_views => s.open_buffers(&net.name).unwrap_or_default(),
            _ => Vec::new(),
        };
        for b in open {
            let i = self.buffer_index(id, Some(&b));
            // Its messages wait for us to be in it again.
            self.buffers[i].was_joined = self.buffers[i].is_channel_like();
        }
        self.active = idx;
        self.sync_draft();
        Ok(id)
    }

    /// Put changed settings of a running network into effect. Its conversations
    /// stay, and it reconnects only if the connection itself is set up differently.
    pub fn apply_network(&mut self, name: &str) -> Result<(), String> {
        let Some(id) = self.network_named(name) else {
            return Ok(());
        };
        let net = self
            .config
            .network(name)
            .cloned()
            .ok_or_else(|| format!("No network named {name}"))?;
        let cfg = self.engine_config(&net)?;
        self.engine.reconfigure(id, cfg);
        Ok(())
    }

    /// Rename a network with its log, its settings and its passwords, and save the
    /// settings if `config_path` is set. After an error everything is as before.
    pub fn rename_network(&mut self, from: &str, to: &str) -> Result<(), String> {
        let to = to.trim();
        let same = from.eq_ignore_ascii_case(to);
        if to.is_empty() {
            return Err("A network needs a name".into());
        }
        if !same && (self.config.network(to).is_some() || self.network_named(to).is_some()) {
            return Err(format!("There is a network named {to} already"));
        }
        let Some(i) = self
            .config
            .networks
            .iter()
            .position(|n| n.name.eq_ignore_ascii_case(from))
        else {
            return Err(format!("No network named {from}"));
        };
        let old = self.config.networks[i].clone();
        if old.name == to {
            return Ok(());
        }
        let secrets = std::sync::Arc::clone(&self.host.secrets);
        let explain = |e: SecretError| format!("Could not move the password: {e}");
        // Some keyrings do not tell upper from lower case, so there the entry stays.
        let (net, mut old_keys) = if same {
            let mut n = old.clone();
            n.name = to.to_string();
            (n, Vec::new())
        } else {
            old.copy_secrets(secrets.as_ref(), to).map_err(explain)?
        };
        let was: Vec<String> = secret_keys(&old).into_iter().map(str::to_string).collect();
        let new_keys: Vec<String> = secret_keys(&net)
            .into_iter()
            .map(str::to_string)
            .filter(|k| !was.contains(k))
            .collect();
        let others = self.config.networks.iter().enumerate();
        let kept: Vec<&str> = others
            .filter(|(n, _)| *n != i)
            .flat_map(|(_, n)| secret_keys(n))
            .collect();
        old_keys.retain(|k| !kept.contains(&k.as_str()));

        let forget_new = || {
            for k in &new_keys {
                let _ = secrets.remove(k);
            }
        };
        if let Some(store) = &self.store
            && let Err(e) = store.rename_network(&old.name, to)
        {
            forget_new();
            return Err(format!("Could not rename the log: {e}"));
        }
        let before = self.config.clone();
        self.config.networks[i] = net;
        self.rename_in_settings(&old.name, to);
        let mut result = match &self.config_path {
            Some(p) => self
                .config
                .save(p)
                .map_err(|e| format!("Could not save the settings: {e}")),
            None => Ok(()),
        };
        // Last, as only this cannot be repeated from what is left.
        let mut removed: Vec<(String, String)> = Vec::new();
        for k in &old_keys {
            if result.is_err() {
                break;
            }
            let value = secrets.get(k);
            match secrets.remove(k) {
                Ok(()) => removed.extend(value.ok().map(|v| (k.clone(), v))),
                Err(e) => result = Err(explain(e)),
            }
        }
        if let Err(e) = result {
            for (k, v) in removed {
                let _ = secrets.set(&k, &v);
            }
            self.config = before;
            if let Some(p) = &self.config_path {
                let _ = self.config.save(p);
            }
            if let Some(store) = &self.store {
                let _ = store.rename_network(to, &old.name);
            }
            forget_new();
            return Err(e);
        }
        if let Some(id) = self.network_named(&old.name) {
            if let Some(n) = self.networks.get_mut(&id) {
                n.name = to.to_string();
            }
            // The next connection is made under the new name.
            let _ = self.apply_network(to);
        }
        Ok(())
    }

    /// Settings for single conversations name their network.
    fn rename_in_settings(&mut self, from: &str, to: &str) {
        let ui = &mut self.config.ui;
        for list in [&mut ui.muted, &mut ui.notify_all, &mut ui.silenced] {
            for key in list {
                let (net, rest) = match key.split_once('/') {
                    Some((n, r)) => (n, Some(r)),
                    None => (key.as_str(), None),
                };
                if net.eq_ignore_ascii_case(from) {
                    *key = match rest {
                        Some(r) => format!("{to}/{r}"),
                        None => to.to_string(),
                    };
                }
            }
        }
        let limits = &mut self.config.log.network;
        let key = limits.keys().find(|k| k.eq_ignore_ascii_case(from));
        if let Some(l) = key.cloned().and_then(|k| limits.remove(&k)) {
            limits.insert(to.to_string(), l);
        }
    }

    /// Try again to get into a channel, with a key if it needs one.
    pub fn rejoin(&mut self, idx: usize, key: Option<String>) {
        let Some(b) = self.buffers.get_mut(idx) else {
            return;
        };
        let Some(channel) = b.name.clone() else {
            return;
        };
        b.refusal = None;
        let network = b.network;
        for q in &mut self.outbox {
            if q.network == network && !q.expired && q.target.eq_ignore_ascii_case(&channel) {
                q.refused = None;
            }
        }
        self.engine.send(network, Command::Join { channel, key });
    }

    /// Say which channels somebody asked for that the server did not answer about.
    /// Those we were in are joined again by themselves.
    pub(super) fn joins_cut_off(&mut self, network: NetworkId) {
        let (asked, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending_focus)
            .into_iter()
            .partition(|(n, _)| *n == network);
        self.pending_focus = others;
        for (_, channel) in asked {
            let i = self.find(network, Some(&channel));
            if !i.is_some_and(|i| self.buffers[i].was_joined) {
                let text = format!("The connection ended before {channel} was joined");
                self.local_line(network, None, LineKind::Server, &text);
            }
        }
    }

    pub(super) fn join_refused(&mut self, network: NetworkId, channel: String, refusal: Refusal) {
        self.pending_focus
            .retain(|(n, c)| !(*n == network && c.eq_ignore_ascii_case(&channel)));
        self.hold_queued(network, &channel, &refusal);
        if let Some(i) = self.find(network, Some(&channel)) {
            self.buffers[i].refusal = Some(refusal.clone());
        }
        keep(&mut self.refused_joins, (network, channel, refusal));
    }

    /// Keep what is being written in buffer `idx`, over a restart too with
    /// `Options::keep_unsent`.
    pub fn set_draft(&mut self, idx: usize, text: &str) {
        if let Some(b) = self.buffers.get_mut(idx) {
            b.draft = text.to_string();
            self.keep_draft(idx, text);
        }
    }

    pub(super) fn keep_draft(&self, idx: usize, text: &str) {
        if self.options.keep_unsent
            && !self.options.log_shared
            && let (Some(store), Some(b)) = (&self.store, self.buffers.get(idx))
            && let Some(name) = &b.name
        {
            // A command that logs in, or a message to a service that does.
            let command = text.starts_with('/') && murk_config::mentions_login(text);
            let text = match command || self.is_private(b.network, name, text) {
                true => "",
                false => text,
            };
            let _ = store.set_draft(&self.net_name(b.network), name, text);
        }
    }

    pub(super) fn kept_draft(&self, network: NetworkId, name: Option<&str>) -> String {
        let (Some(store), Some(name)) = (&self.store, name) else {
            return String::new();
        };
        if !self.options.keep_unsent || self.options.log_shared {
            return String::new();
        }
        let drafts = store.drafts(&self.net_name(network)).unwrap_or_default();
        let mine = |(n, _): &(String, String)| n.eq_ignore_ascii_case(name);
        drafts
            .into_iter()
            .find(mine)
            .map(|(_, d)| d)
            .unwrap_or_default()
    }

    pub(super) fn keep_open(&self, network: NetworkId, name: Option<&str>, open: bool) {
        if self.options.open_views
            && let (Some(store), Some(name)) = (&self.store, name)
        {
            let _ = store.set_open(&self.net_name(network), name, open);
        }
    }
}
