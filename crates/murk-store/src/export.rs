//! The log as a file to read or to process elsewhere.

use crate::{COLUMNS, Result, Store, Stored, encode_kind, push_json, row};
use murk_core::LineKind;
use murk_core::proto::format::strip;
use rusqlite::{params, params_from_iter};
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// One line for each message under a heading for each conversation, with
    /// times in UTC and without colours and styles.
    Text,
    /// An array of objects, with the text as it was received. Kicks also have a
    /// `target`, nick changes `new`, and parts, quits and kicks a `reason`.
    Json,
}

fn from_io(e: io::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
}

/// Each message is one line, whatever was sent.
fn plain(text: &str) -> String {
    strip(text)
        .replace("\r\n", " ")
        .replace(char::is_control, " ")
}

fn text_line(l: &Stored) -> String {
    let when = murk_core::time::format(l.time);
    // Seconds are enough to read: 2026-11-10T13:45:07.123Z.
    let when = when.split('.').next().unwrap_or_default().replace('T', " ");
    let who = l.sender.as_deref().unwrap_or("*");
    let because = |reason: &Option<String>| match reason {
        Some(r) if !r.is_empty() => format!(" ({r})"),
        _ => String::new(),
    };
    let what = match &l.kind {
        LineKind::Privmsg => format!("<{who}> {}", l.text),
        LineKind::Notice => format!("-{who}- {}", l.text),
        LineKind::Action => format!("* {who} {}", l.text),
        LineKind::Join => format!("--> {who} joined"),
        LineKind::Part { reason } => format!("<-- {who} left{}", because(reason)),
        LineKind::Quit { reason } => format!("<-- {who} quit{}", because(reason)),
        LineKind::Kick { target, reason } => {
            format!("<-- {target} was kicked by {who}{}", because(reason))
        }
        LineKind::Nick { new } => format!("--- {who} is now {new}"),
        LineKind::Topic => format!("--- {who} set the topic: {}", l.text),
        LineKind::Mode => format!("--- {who} sets mode {}", l.text),
        LineKind::Server => format!("-- {}", l.text),
        LineKind::Error => format!("!! {}", l.text),
    };
    format!("{when}Z {}", plain(&what))
}

fn json_object(l: &Stored, reactions: &[(String, String)]) -> String {
    let mut out = String::from("{");
    let mut field = |name: &str, value: Option<&str>| {
        if out.len() > 1 {
            out.push(',');
        }
        push_json(&mut out, name);
        out.push(':');
        match value {
            Some(v) => push_json(&mut out, v),
            None => out.push_str("null"),
        }
    };
    field("network", Some(&l.network));
    field("buffer", Some(&l.buffer));
    field("time", Some(&murk_core::time::format(l.time)));
    field("sender", l.sender.as_deref());
    field("kind", Some(encode_kind(&l.kind).0));
    field("text", Some(&l.text));
    field("msgid", l.msgid.as_deref());
    field("reply_to", l.reply_to.as_deref());
    match &l.kind {
        LineKind::Part { reason } | LineKind::Quit { reason } => {
            field("reason", reason.as_deref());
        }
        LineKind::Kick { target, reason } => {
            field("target", Some(target));
            field("reason", reason.as_deref());
        }
        LineKind::Nick { new } => field("new", Some(new)),
        _ => {}
    }
    out.push_str(if l.own {
        ",\"own\":true"
    } else {
        ",\"own\":false"
    });
    out.push_str(",\"reactions\":[");
    for (i, (emoji, nick)) in reactions.iter().enumerate() {
        out.push_str(if i > 0 { ",{\"emoji\":" } else { "{\"emoji\":" });
        push_json(&mut out, emoji);
        out.push_str(",\"nick\":");
        push_json(&mut out, nick);
        out.push('}');
    }
    out.push_str("]}");
    out
}

impl Store {
    /// Write the log, or one network or conversation of it, to `out` and return
    /// how many messages that were. Conversation by conversation, oldest first.
    /// Lines are written as they are read, so `out` should be buffered. An error
    /// from `out` comes back as `ToSqlConversionFailure`.
    pub fn export(
        &self,
        network: Option<&str>,
        buffer: Option<&str>,
        format: Format,
        out: &mut dyn Write,
    ) -> Result<u64> {
        let (sql, args) = query(network, buffer);
        let mut stmt = self.conn.prepare(&sql)?;
        let mut reactions = self.conn.prepare(
            "SELECT emoji, nick FROM reactions
             WHERE network = ?1 AND buffer = ?2 AND msgid = ?3 ORDER BY time_ms, rowid",
        )?;
        let mut rows = stmt.query(params_from_iter(args))?;
        let mut n = 0;
        let mut heading: Option<(String, String)> = None;
        if format == Format::Json {
            out.write_all(b"[").map_err(from_io)?;
        }
        while let Some(r) = rows.next()? {
            let l = row(r)?;
            match format {
                Format::Text => {
                    let line = text_line(&l);
                    let here = (l.network, l.buffer);
                    if heading.as_ref() != Some(&here) {
                        let space = if heading.is_some() { "\n" } else { "" };
                        let (network, buffer) = (plain(&here.0), plain(&here.1));
                        writeln!(out, "{space}=== {network} / {buffer} ===").map_err(from_io)?;
                        heading = Some(here);
                    }
                    writeln!(out, "{line}").map_err(from_io)?;
                }
                Format::Json => {
                    let given = match &l.msgid {
                        Some(id) => reactions
                            .query_map(params![l.network, l.buffer, id], |r| {
                                Ok((r.get(0)?, r.get(1)?))
                            })?
                            .collect::<Result<Vec<_>>>()?,
                        None => Vec::new(),
                    };
                    let comma = if n > 0 { "," } else { "" };
                    write!(out, "{comma}\n{}", json_object(&l, &given)).map_err(from_io)?;
                }
            }
            n += 1;
        }
        if format == Format::Json {
            out.write_all(b"\n]\n").map_err(from_io)?;
        }
        out.flush().map_err(from_io)?;
        Ok(n)
    }
}

/// In the order of the index messages_buffer, so that nothing is sorted first.
fn query(network: Option<&str>, buffer: Option<&str>) -> (String, Vec<String>) {
    let network = network.map(str::to_string);
    let buffer = buffer.map(str::to_lowercase);
    let which = match (&network, &buffer) {
        (None, None) => "",
        (Some(_), None) => "WHERE network = ?",
        // Without the plus SQLite sorts each network.
        (None, Some(_)) => "WHERE +buffer = ?",
        (Some(_), Some(_)) => "WHERE network = ? AND buffer = ?",
    };
    let sql =
        format!("SELECT {COLUMNS} FROM messages {which} ORDER BY network, buffer, time_ms, id");
    (sql, network.into_iter().chain(buffer).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_sorted_or_held_before_the_first_line() {
        let s = Store::in_memory().unwrap();
        for (network, buffer) in [
            (None, None),
            (Some("net"), None),
            (None, Some("#a")),
            (Some("net"), Some("#a")),
        ] {
            let (sql, args) = query(network, buffer);
            let plan: Vec<String> = s
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params_from_iter(args), |r| r.get(3))
                .unwrap()
                .collect::<Result<_>>()
                .unwrap();
            assert_eq!(plan.len(), 1, "{plan:?}");
            assert!(plan[0].contains("messages_buffer"), "{plan:?}");
        }
    }
}
