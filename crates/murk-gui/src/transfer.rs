//! Settings to and from a file, for the window. What is a secret and what a file may
//! change is decided in murk-config.

use murk_client::App;
use murk_config::Import;
use serde_json::{Value, json};
use std::path::Path;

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
    let text = std::fs::read_to_string(file).map_err(|e| format!("Could not read it: {e}"))?;
    Import::read(&text, &app.config)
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
    app.config = config;
    Ok(())
}

pub fn shown(import: &Result<Import, String>) -> Value {
    match import {
        Ok(i) => json!({ "changes": i.changes, "leftOut": i.left_out }),
        Err(e) => json!({ "error": e }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use murk_config::{Config, Network, Secret};
    use murk_core::Engine;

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
}
