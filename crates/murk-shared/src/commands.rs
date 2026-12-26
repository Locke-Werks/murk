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

/// What can be offered to complete a command with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Argument {
    /// Somebody's nick.
    Nick,
    Channel,
    /// Anything else: a message, a word from a list, a new nick of our own.
    Text,
}

/// The built-in commands: whether they do nothing without an argument, and what they
/// take, in the order of their usage.
const ARGUMENTS: &[(&str, bool, &[Argument])] = {
    use Argument::*;
    &[
        ("join", true, &[Channel, Text]),
        ("list", false, &[Text]),
        ("part", false, &[Channel, Text]),
        ("msg", true, &[Nick, Channel, Text]),
        ("query", true, &[Nick, Text]),
        ("me", true, &[Text]),
        ("friend", false, &[Text, Nick]),
        ("notify", false, &[Text]),
        ("search", true, &[Text]),
        ("react", true, &[Text]),
        ("reply", true, &[Text]),
        ("dcc", false, &[Text, Nick]),
        ("theme", false, &[Text]),
        ("notice", true, &[Nick, Channel, Text]),
        ("nick", true, &[Text]),
        ("topic", false, &[Channel, Text]),
        ("mode", true, &[Nick, Channel, Text]),
        ("kick", true, &[Nick, Text]),
        ("op", true, &[Nick]),
        ("ban", true, &[Nick, Text]),
        ("invite", true, &[Nick, Channel]),
        ("whois", true, &[Nick]),
        ("away", false, &[Text]),
        ("quote", true, &[Text]),
        ("close", false, &[]),
        ("connect", false, &[Text]),
        ("disconnect", false, &[Text]),
        ("history", false, &[Text]),
        ("window", true, &[Nick, Channel, Text]),
        ("clear", false, &[]),
        ("quit", false, &[Text]),
        ("script", false, &[Text]),
    ]
};

impl Command {
    fn built_in(&self) -> Option<&'static (&'static str, bool, &'static [Argument])> {
        ARGUMENTS.iter().find(|(n, ..)| *n == self.name)
    }

    /// The parts of `usage` in brackets: whether each can be left out, and its text.
    /// This is all there is to know about the command of a script.
    fn placeholders(&self) -> Vec<(bool, &str)> {
        let mut out = Vec::new();
        let mut rest = self.usage.as_str();
        while let Some(open) = rest.find(['<', '[']) {
            let optional = rest[open..].starts_with('[');
            let inner = &rest[open + 1..];
            let Some(close) = inner.find(if optional { ']' } else { '>' }) else {
                break;
            };
            out.push((optional, &inner[..close]));
            rest = &inner[close + 1..];
        }
        out
    }

    /// Whether the command does nothing useful alone, so that choosing it should put
    /// it in the message box instead of running it.
    pub fn needs_text(&self) -> bool {
        match self.built_in() {
            Some((_, needs, _)) => *needs,
            None => self.placeholders().iter().any(|(optional, _)| !optional),
        }
    }

    /// What the command takes. Empty when it takes nothing.
    pub fn arguments(&self) -> Vec<Argument> {
        if let Some((_, _, takes)) = self.built_in() {
            return takes.to_vec();
        }
        let mut out = Vec::new();
        for (_, what) in self.placeholders() {
            let what = what.to_lowercase();
            let one = if what.contains("nick") {
                Argument::Nick
            } else if what.contains("chan") {
                Argument::Channel
            } else {
                Argument::Text
            };
            if !out.contains(&one) {
                out.push(one);
            }
        }
        out
    }
}

/// `commands` without those a front end does not have, by name. They still work when
/// typed: this decides only what is offered.
pub fn without(commands: Vec<Command>, hidden: &[&str]) -> Vec<Command> {
    commands
        .into_iter()
        .filter(|c| !hidden.contains(&c.name.as_str()))
        .collect()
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
