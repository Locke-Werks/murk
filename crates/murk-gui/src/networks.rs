//! Storing what the network editor sends, and putting it into effect.

use murk_client::App;
use murk_config::{Network, SaslConfig, Secret};
use murk_core::{Command, ConnState, NetworkConfig};
use serde_json::Value;

/// Store the network in `v`. One that is running takes the changes over at once; with
/// `connect` one that is not running is started.
pub fn save(app: &mut App, v: &Value, connect: bool) -> Result<(), String> {
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let name = s("name");
    let host = s("host");
    if name.is_empty() || host.is_empty() {
        return Err("A network needs a name and a server address".into());
    }
    let at = |app: &App, name: &str| {
        let mut all = app.config.networks.iter();
        all.position(|n| n.name.eq_ignore_ascii_case(name))
    };
    // The editor stays open after an error and does not learn that the network has its
    // new name already.
    let existing = at(app, &s("original")).or_else(|| at(app, &name));
    let before = existing
        .map(|i| app.config.networks[i].clone())
        .unwrap_or_default();
    let sasl_user = s("saslUser");
    let sasl_pass = s("saslPassword");
    let has_login = matches!(before.sasl, Some(SaslConfig::Plain { .. }));
    if !sasl_user.is_empty() && sasl_pass.is_empty() && !has_login {
        return Err("Enter the account password to log in with SASL".into());
    }
    // Read before a new password takes the place of the old one.
    let was = resolved(app, &before);

    let renamed = existing.is_some() && before.name != name;
    if renamed {
        app.rename_network(&before.name, &name)?;
    }
    // Once more, since a rename moves the passwords.
    let mut n = existing
        .map(|i| app.config.networks[i].clone())
        .unwrap_or_default();
    if let Err(e) = store_passwords(app, existing, &mut n, &name, &s("password"), &sasl_pass) {
        if renamed {
            let _ = app.rename_network(&name, &before.name);
        }
        return Err(format!(
            "Could not save the password to the system keyring: {e}"
        ));
    }
    n.name = name.clone();
    n.host = host;
    n.port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(6697) as u16;
    n.tls = v.get("tls").and_then(|x| x.as_bool()).unwrap_or(true);
    let nick = s("nick");
    n.nick = (!nick.is_empty()).then_some(nick);
    n.autojoin = s("autojoin")
        .split([' ', ','])
        .filter(|c| !c.is_empty())
        .map(|c| {
            if c.starts_with(['#', '&']) {
                c.to_string()
            } else {
                format!("#{c}")
            }
        })
        .collect();
    n.autoconnect = v
        .get("autoconnect")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    if sasl_user.is_empty() {
        // The editor does not know of logging in with a certificate.
        n.sasl = n.sasl.filter(|s| *s == SaslConfig::External);
    } else if let Some(SaslConfig::Plain { username, .. }) = &mut n.sasl {
        *username = sasl_user;
    }

    match existing {
        Some(i) => app.config.networks[i] = n.clone(),
        None => app.config.networks.push(n.clone()),
    }
    if let Some(path) = &app.config_path {
        app.config
            .save(path)
            .map_err(|e| format!("Could not save: {e}"))?;
    }
    app.apply_network(&name)?;

    let running = app
        .networks
        .iter()
        .find(|(_, x)| x.name.eq_ignore_ascii_case(&name))
        .map(|(id, x)| (*id, x.state));
    match running {
        // A new connection enters the channels on the list by itself.
        Some((id, ConnState::Connected)) if same_server(&was, &resolved(app, &n)) => {
            for channel in n.autojoin {
                let listed = before.autojoin.iter();
                let mut known = listed.map(String::as_str).chain(
                    app.buffers
                        .iter()
                        .filter(|b| b.network == id && b.joined)
                        .filter_map(|b| b.name.as_deref()),
                );
                if !known.any(|c| c.eq_ignore_ascii_case(&channel)) {
                    let join = Command::Join { channel, key: None };
                    app.engine.send(id, join);
                }
            }
        }
        Some((_, state)) if state != ConnState::Disconnected => {}
        _ if connect => {
            app.connect(&name)?;
        }
        _ => {}
    }
    Ok(())
}

fn resolved(app: &App, n: &Network) -> Option<NetworkConfig> {
    app.config.engine_config(n, app.host.secrets.as_ref()).ok()
}

/// Whether a connection stays up when `a` becomes `b`. Compares what the editor can
/// change; the engine decides, see `Engine::reconfigure`.
fn same_server(a: &Option<NetworkConfig>, b: &Option<NetworkConfig>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    (&a.host, a.port, a.tls) == (&b.host, b.port, b.tls)
        && (&a.password, &a.sasl) == (&b.password, &b.sasl)
}

/// Passwords go to the OS keyring (Credential Manager on Windows), never the config
/// file. Empty ones are left as they are.
fn store_passwords(
    app: &App,
    existing: Option<usize>,
    n: &mut Network,
    name: &str,
    server: &str,
    sasl: &str,
) -> Result<(), murk_config::Error> {
    // A network that was renamed or edited by hand may use an entry with our name.
    let others = app.config.networks.iter().enumerate();
    let taken: Vec<&str> = others
        .filter(|(i, _)| Some(*i) != existing)
        .flat_map(|(_, n)| {
            let login = match &n.sasl {
                Some(SaslConfig::Plain { password, .. }) => Some(password),
                _ => None,
            };
            n.password.iter().chain(login).filter_map(entry)
        })
        .collect();
    let store = |old: Option<&Secret>, kind: &str, value: &str| {
        let base = format!("{name}/{kind}");
        let numbered = (2..).map(|i| format!("{base}-{i}"));
        let key = old
            .and_then(entry)
            .map(str::to_string)
            .into_iter()
            .chain([base.clone()])
            .chain(numbered)
            .find(|k| !taken.iter().any(|t| t.eq_ignore_ascii_case(k)))
            .unwrap_or(base.clone());
        Secret::store(app.host.secrets.as_ref(), &key, value)
    };
    if !server.is_empty() {
        n.password = Some(store(n.password.as_ref(), "server", server)?);
    }
    if !sasl.is_empty() {
        let old = match &n.sasl {
            Some(SaslConfig::Plain { password, .. }) => Some(password),
            _ => None,
        };
        n.sasl = Some(SaslConfig::Plain {
            username: String::new(),
            password: store(old, "sasl", sasl)?,
        });
    }
    Ok(())
}

fn entry(s: &Secret) -> Option<&str> {
    match s {
        Secret::Keyring { keyring } => Some(keyring),
        Secret::Inline(_) => None,
    }
}

#[cfg(test)]
#[path = "networks_tests.rs"]
mod tests;
