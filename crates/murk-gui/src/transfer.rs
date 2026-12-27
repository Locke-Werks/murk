//! Settings to and from a file, for the window. What is a secret and what a file may
//! change is decided in murk-config.

use murk_client::App;
use murk_config::{Config, Import, SaslConfig, Secret, SecretError};
use serde_json::{Value, json};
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
    // As when a network is removed or its password cleared. Only now, or a file that
    // cannot be written would cost the passwords.
    for key in detached(&old, &app.config) {
        if let Err(SecretError::Failed(e)) = app.host.secrets.remove(&key) {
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

/// The keyring entries that `old` refers to and `new` no longer does. Never any other:
/// they may belong to another Murk or to other settings on this computer. The token of
/// the file host stays, as nothing in Murk deletes that one.
fn detached(old: &Config, new: &Config) -> Vec<String> {
    let mut used = keys(new);
    used.extend(
        old.upload
            .token
            .iter()
            .chain(&new.upload.token)
            .filter_map(key),
    );
    let mut gone: Vec<String> = Vec::new();
    for key in keys(old) {
        // Some keyrings do not tell upper and lower case apart.
        let same = |k: &String| k.eq_ignore_ascii_case(&key);
        if !used.iter().any(same) && !gone.iter().any(same) {
            gone.push(key);
        }
    }
    gone
}

fn key(s: &Secret) -> Option<String> {
    match s {
        Secret::Keyring { keyring } => Some(keyring.clone()),
        Secret::Inline(_) => None,
    }
}

/// Where the networks say that their passwords are, once for each place that says so.
fn keys(c: &Config) -> Vec<String> {
    let networks = c.networks.iter().flat_map(|n| {
        let login = match &n.sasl {
            Some(SaslConfig::Plain { password, .. }) => Some(password),
            _ => None,
        };
        n.password.iter().chain(login)
    });
    networks.filter_map(key).collect()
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

const DELETED: &str = "The password saved for it is deleted from this computer for good, unless \
                       another setting uses it too";

/// What would change in `now`, for the page.
pub fn shown(import: &Import, now: &Config) -> Value {
    let list = |l: &[String]| l.iter().map(|s| seen(s)).collect::<Vec<_>>();
    let saved = keys(now).len();
    let changes = import.changes.iter().map(|c| {
        let mut notes = list(&c.notes);
        // Two networks can share an entry, which goes only when both let go of it. Each
        // of them says so.
        if keys(&import.apply(now, |other| other.id == c.id)).len() < saved {
            notes.push(DELETED.into());
        }
        json!({
            "id": c.id,
            "title": seen(&c.title),
            "from": c.from.as_deref().map(seen),
            "to": seen(&c.to),
            "notes": notes,
        })
    });
    json!({ "changes": changes.collect::<Vec<_>>(), "leftOut": list(&import.left_out) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use murk_config::{Network, Secrets, Upload};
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
        let import = read(&other, &file).unwrap();
        let all = shown(&import, &other.config);
        assert_eq!(all["changes"][0]["id"], "network.Test");
        apply(&mut other, &import, &[]).unwrap();
        assert!(other.config.networks.is_empty());
        apply(&mut other, &import, &["network.Test".into()]).unwrap();
        assert_eq!(other.config.networks.len(), 1);
        assert_eq!(Config::load(&own).unwrap(), other.config);
        // Though it is one to connect to at the start.
        assert!(other.networks.is_empty());
        assert!(read(&other, &dir).is_err());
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
    async fn only_passwords_that_the_import_detached_leave_the_keyring() {
        let named = |name: &str, key: &str| Network {
            name: name.into(),
            host: "irc.example".into(),
            password: Some(Secret::Keyring {
                keyring: key.into(),
            }),
            ..Default::default()
        };
        let config = Config {
            networks: vec![
                named("Moved", "Moved-password"),
                named("Kept", "Kept-password"),
                named("Declined", "Declined-password"),
                named("Sharing", "Shared"),
                named("Shared", "shared"),
            ],
            upload: Upload {
                url: Some("https://files.example".into()),
                token: Some(Secret::Keyring {
                    keyring: "Token".into(),
                }),
            },
            ..Default::default()
        };
        let mut app = App::bare(Engine::new(), None, config);
        let removed = Arc::new(Removed::default());
        app.host.secrets = removed.clone();
        let file = "[upload]\nurl = 'https://other.example'\n\
            [[network]]\nname = 'Moved'\nhost = 'other.example'\n\
            [[network]]\nname = 'Kept'\nhost = 'irc.example'\nautojoin = ['#a']\n\
            [[network]]\nname = 'Declined'\nhost = 'other.example'\n\
            [[network]]\nname = 'Sharing'\nhost = 'other.example'\n";
        let import = Import::read(file, &app.config).unwrap();

        // It is said before anybody agrees, and only where it is so.
        let page = shown(&import, &app.config);
        let warned = page["changes"].as_array().unwrap().iter().filter(|c| {
            let notes = c["notes"].as_array().unwrap();
            notes.iter().any(|n| n == DELETED)
        });
        let warned: Vec<_> = warned.map(|c| c["id"].as_str().unwrap()).collect();
        let hosts = ["Moved", "Declined", "Sharing"].map(|n| format!("network.{n}.host"));
        assert_eq!(warned, hosts);

        let ids = import.changes.iter().map(|c| c.id.clone());
        let ids: Vec<_> = ids.filter(|id| !id.contains("Declined")).collect();

        // It cannot be saved, so all stays as it was.
        app.config_path = Some(std::env::temp_dir());
        assert!(apply(&mut app, &import, &ids).is_err());
        assert_eq!(app.config.networks[0].host, "irc.example");
        assert!(removed.0.lock().unwrap().is_empty());

        app.config_path = None;
        apply(&mut app, &import, &ids).unwrap();
        assert_eq!(*removed.0.lock().unwrap(), ["Moved-password"]);
        assert!(app.config.networks[1].password.is_some());
        // The token is let go of, and its entry stays.
        assert!(app.config.upload.token.is_none());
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
