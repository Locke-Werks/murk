//! What each script does and what went wrong in it, for a list of scripts.

/// One script, as far as it got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptInfo {
    pub name: String,
    /// False when the file could not be read or its code failed while loading. What it
    /// registered before the mistake is in force all the same.
    pub loaded: bool,
    /// What it listens to, in the order of [`EVENTS`].
    pub events: Vec<String>,
    /// Its commands with their help, sorted. A command that a later script defined
    /// again belongs to that one.
    pub commands: Vec<(String, String)>,
    /// Timers still to fire.
    pub timers: usize,
    /// Why a call of it was cut short, if that ever happened. The script is called
    /// again on the next occasion; only a timer is dropped.
    pub stopped: Option<String>,
    pub last_error: Option<ScriptError>,
}

/// A Lua error, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// The script the line is in. Scripts share their globals, so this may be another
    /// than the one that was called.
    pub script: String,
    pub line: Option<u32>,
    /// Without the kind of error and the place.
    pub message: String,
}

/// Every event `murk.on` takes.
pub const EVENTS: [&str; 6] = ["message", "input", "join", "part", "connect", "disconnect"];

/// What is remembered of a script besides what it registered.
#[derive(Default)]
pub(crate) struct Record {
    pub name: String,
    pub loaded: bool,
    pub stopped: Option<String>,
    pub last_error: Option<ScriptError>,
}

impl ScriptError {
    /// Take apart what Lua says: the error on the first line, the calls that led to it
    /// on the others. `running` is the script that was called, `known` all of them.
    pub(crate) fn parse(running: &str, known: &[&str], text: &str) -> Self {
        let mut lines = text.lines();
        let first = lines.next().unwrap_or("");
        let first = ["runtime error: ", "syntax error: "]
            .iter()
            .find_map(|kind| first.strip_prefix(kind))
            .unwrap_or(first);
        let (place, message) = match place(known, first) {
            Some((script, line, rest)) => (Some((script, line)), rest),
            // Errors raised by `murk` itself have no place, but the call has.
            None => (
                lines.find_map(|l| {
                    let l = l.trim_start_matches('>').trim_start();
                    place(known, l).map(|(script, line, _)| (script, line))
                }),
                first,
            ),
        };
        ScriptError {
            script: place.map_or(running, |p| p.0).to_string(),
            line: place.map(|p| p.1),
            message: message.to_string(),
        }
    }
}

/// Split `name.lua:12: rest` for a script we know.
fn place<'a, 'b>(known: &[&'a str], text: &'b str) -> Option<(&'a str, u32, &'b str)> {
    let (file, rest) = text.split_once(".lua:")?;
    let (line, rest) = rest.split_once(':')?;
    let line = line.parse().ok()?;
    let script = known.iter().find(|name| {
        // Lua shortens long names to their end.
        **name == file
            || file
                .strip_prefix("...")
                .is_some_and(|end| name.ends_with(end))
    })?;
    Some((script, line, rest.trim_start()))
}
