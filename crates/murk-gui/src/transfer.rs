//! Settings to and from a file, for the window. What is a secret and what a file may
//! change is decided in murk-config.

use murk_client::App;
use murk_config::{Config, Import, SaslConfig, Secret, SecretError};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

/// No settings file is that large.
const LARGEST: u64 = 1_000_000;

/// Write the settings without secrets to `file`. Returns what is missing from it.
pub fn export(app: &App, file: &Path) -> Result<Vec<String>, String> {
    // Over our own settings it would delete every password in them.
    let own = app.config_path.as_deref().map(std::fs::canonicalize);
    if let (Some(Ok(own)), Ok(file)) = (own, std::fs::canonicalize(file))
        && own == file
    {
        return Err("This is the file Murk keeps its settings in. Choose another one".into());
    }
    let (config, left_out) = app.config.without_secrets();
    config
        .save(file)
        .map_err(|e| format!("Could not save: {e}"))?;
    Ok(left_out)
}

/// Read a settings file to show what it would change.
pub fn read(app: &App, file: &Path) -> Result<Import, String> {
    let cannot = |e: std::io::Error| format!("Could not read it: {e}");
    let mut text = String::new();
    let mut from = std::fs::File::open(file).map_err(cannot)?.take(LARGEST + 1);
    from.read_to_string(&mut text).map_err(cannot)?;
    if text.len() as u64 > LARGEST {
        return Err("The file is larger than 1 MB. No settings file is that large".into());
    }
    // Some editors on Windows put a byte order mark before the text.
    Import::read(text.trim_start_matches('\u{feff}'), &app.config)
}

/// Carry out the changes with these ids and save. It connects nowhere: a network that
/// is loaded already keeps its connection, and its new settings count from the next
/// start.
pub fn apply(app: &mut App, import: &Import, ids: &[String]) -> Result<(), String> {
    let config = import.apply(&app.config, |c| ids.contains(&c.id));
    if let Some(path) = &app.config_path {
        config
            .save(path)
            .map_err(|e| format!("Could not save: {e}"))?;
    }
    let old = std::mem::replace(&mut app.config, config);
    // Only now, or a file that cannot be written would cost the passwords.
    for key in keys(&old).difference(&keys(&app.config)) {
        if let Err(SecretError::Failed(e)) = app.host.secrets.remove(key) {
            app.set_status(format!(
                "Could not delete the password {key} from the keyring: {e}"
            ));
        }
    }
    let friends = app.config.ui.friends.clone();
    for f in friends.iter().filter(|f| !old.ui.friends.contains(f)) {
        // Asks the servers about them, too.
        app.set_friend(f, true);
    }
    app.apply_hidden_words();
    Ok(())
}

/// Where the settings say that passwords are.
fn keys(c: &Config) -> HashSet<String> {
    let networks = c.networks.iter().flat_map(|n| {
        let login = match &n.sasl {
            Some(SaslConfig::Plain { password, .. }) => Some(password),
            _ => None,
        };
        n.password.iter().chain(login)
    });
    let all = networks.chain(&c.upload.token);
    all.filter_map(|s| match s {
        Secret::Keyring { keyring } => Some(keyring.clone()),
        Secret::Inline(_) => None,
    })
    .collect()
}

/// Signs that are not seen or change the order of letters would show another address
/// than the one that is taken over.
fn seen(s: &str) -> String {
    let hidden = |c: char| {
        matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}')
    };
    s.replace(hidden, "\u{fffd}")
}

pub fn shown(import: &Result<Import, String>) -> Value {
    match import {
        Ok(i) => {
            let list = |l: &[String]| l.iter().map(|s| seen(s)).collect::<Vec<_>>();
            let changes = i.changes.iter().map(|c| {
                json!({
                    "id": c.id,
                    "title": seen(&c.title),
                    "from": c.from.as_deref().map(seen),
                    "to": seen(&c.to),
                    "notes": list(&c.notes),
                })
            });
            json!({ "changes": changes.collect::<Vec<_>>(), "leftOut": list(&i.left_out) })
        }
        Err(e) => json!({ "error": e }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use murk_config::{Network, Secrets};
    use murk_core::Engine;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn settings_go_out_and_come_back_when_agreed_to() {
        let dir = std::env::temp_dir().join(format!("murk-transfer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (own, file) = (dir.join("murk.toml"), dir.join("out.toml"));
        let net = Network {
            name: "Test".into(),
            host: "irc.example".into(),
            password: Some(Secret::Inline("hunter2".into())),
            ..Default::default()
        };
        let config = Config {
            networks: vec![net],
            ..Default::default()
        };
        config.save(&own).unwrap();
        let mut app = App::bare(Engine::new(), None, config);
        app.config_path = Some(own.clone());
        assert!(export(&app, &own).is_err());
        assert_eq!(export(&app, &file).unwrap().len(), 1);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("irc.example") && !text.contains("hunter2"));

        let mut other = App::bare(Engine::new(), None, Config::empty());
        other.config_path = Some(own.clone());
        let import = read(&other, &file);
        let all = shown(&import);
        assert_eq!(all["changes"][0]["id"], "network.Test");
        let import = import.unwrap();
        apply(&mut other, &import, &[]).unwrap();
        assert!(other.config.networks.is_empty());
        apply(&mut other, &import, &["network.Test".into()]).unwrap();
        assert_eq!(other.config.networks.len(), 1);
        assert_eq!(Config::load(&own).unwrap(), other.config);
        // Though it is one to connect to at the start.
        assert!(other.networks.is_empty());
        assert!(shown(&read(&other, &dir))["error"].is_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[derive(Default)]
    struct Removed(Mutex<Vec<String>>);

    impl Secrets for Removed {
        fn get(&self, _: &str) -> Result<String, SecretError> {
            Err(SecretError::Missing)
        }
        fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
        fn remove(&self, key: &str) -> Result<(), SecretError> {
            self.0.lock().unwrap().push(key.into());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_password_that_nothing_uses_any_more_leaves_the_keyring() {
        let named = |name: &str| Network {
            name: name.into(),
            host: "irc.example".into(),
            password: Some(Secret::Keyring {
                keyring: format!("{name}-password"),
            }),
            ..Default::default()
        };
        let config = Config {
            networks: vec![named("Moved"), named("Kept")],
            ..Default::default()
        };
        let mut app = App::bare(Engine::new(), None, config);
        let removed = Arc::new(Removed::default());
        app.host.secrets = removed.clone();
        let file = "[[network]]\nname = 'Moved'\nhost = 'other.example'\n\
            [[network]]\nname = 'Kept'\nhost = 'irc.example'\nautojoin = ['#a']\n";
        let import = Import::read(file, &app.config).unwrap();
        let ids: Vec<_> = import.changes.iter().map(|c| c.id.clone()).collect();

        // It cannot be saved, so all stays as it was.
        app.config_path = Some(std::env::temp_dir());
        assert!(apply(&mut app, &import, &ids).is_err());
        assert_eq!(app.config.networks[0].host, "irc.example");
        assert!(removed.0.lock().unwrap().is_empty());

        app.config_path = None;
        apply(&mut app, &import, &ids).unwrap();
        assert_eq!(*removed.0.lock().unwrap(), ["Moved-password"]);
        assert!(app.config.networks[1].password.is_some());
    }

    #[test]
    fn hidden_signs_are_seen() {
        assert_eq!(
            seen("irc.\u{202e}example\u{200b}"),
            "irc.\u{fffd}example\u{fffd}"
        );
        assert_eq!(seen("#caf\u{e9} \u{1f600}"), "#caf\u{e9} \u{1f600}");
    }

    #[tokio::test]
    async fn a_file_that_is_no_settings_file_is_not_read_whole() {
        let app = App::bare(Engine::new(), None, Config::empty());
        let file = std::env::temp_dir().join(format!("murk-large-{}", std::process::id()));
        std::fs::write(&file, " ".repeat(LARGEST as usize + 1)).unwrap();
        let large = read(&app, &file);
        std::fs::write(&file, "\u{feff}[identity]\nnick = 'other'\n").unwrap();
        let marked = read(&app, &file);
        std::fs::remove_file(&file).unwrap();
        assert!(large.is_err_and(|e| e.contains("1 MB")));
        assert_eq!(marked.unwrap().changes.len(), 1);
    }
}
