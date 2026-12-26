//! Slash commands to offer while one is typed.

use murk_client::App;
use serde::Serialize;

/// Suggestions shown at once.
const SHOWN: usize = 7;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Command {
    pub name: String,
    pub usage: String,
}

/// Every command: the built-in ones, `extra` ones only this front end has, and those
/// of the loaded scripts.
pub fn all(app: Option<&App>, extra: &[(&str, &str)]) -> Vec<Command> {
    let command = |n: &str, u: &str| Command {
        name: n.to_string(),
        usage: u.to_string(),
    };
    let mut v: Vec<Command> = murk_core::input::HELP
        .iter()
        .map(|(n, u)| command(n, u))
        .collect();
    v.push(command("script", "/script [list|reload]"));
    v.extend(extra.iter().map(|(n, u)| command(n, u)));
    if let Some(s) = app.and_then(|a| a.scripts.as_ref()) {
        for (n, u) in s.commands() {
            v.push(command(&n, &format!("{u}  (script)")));
        }
    }
    v
}

/// Commands to suggest for what is in the message box: only while the command name
/// itself is being typed.
pub fn hints(text: &str, commands: Vec<Command>) -> Vec<Command> {
    let Some(typed) = text.strip_prefix('/') else {
        return Vec::new();
    };
    if typed.contains([' ', '\n']) {
        return Vec::new();
    }
    let typed = typed.to_lowercase();
    commands
        .into_iter()
        .filter(|c| c.name.starts_with(&typed))
        .take(SHOWN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_while_the_name_is_typed() {
        let all = || all(None, &[("update", "/update [check|install]")]);
        let names =
            |t: &str| -> Vec<String> { hints(t, all()).into_iter().map(|c| c.name).collect() };
        assert_eq!(names("/").len(), 7);
        assert_eq!(names("/UPD"), ["update"]);
        assert_eq!(names("/script"), ["script"]);
        for none in ["", "update", " /update", "/update ", "/update\n", "/nope"] {
            assert!(names(none).is_empty(), "{none:?}");
        }
        assert_eq!(all().last().unwrap().name, "update");
    }
}
