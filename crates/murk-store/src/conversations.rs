//! What is kept about a conversation besides its lines: gaps, whether it is
//! open, and text that has not been sent.

use crate::{Result, Store, from_ms, to_ms};
use rusqlite::{OptionalExtension, Row, params};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapReason {
    /// Nobody has asked the server for these lines yet, or not for all.
    Open,
    /// The server no longer has them.
    NotKept,
    /// The server would not hand them out.
    Refused,
}

impl GapReason {
    fn name(self) -> &'static str {
        match self {
            GapReason::Open => "open",
            GapReason::NotKept => "not-kept",
            GapReason::Refused => "refused",
        }
    }

    /// A reason from a newer version counts as open: asking again does no harm.
    fn from_name(name: &str) -> GapReason {
        match name {
            "not-kept" => GapReason::NotKept,
            "refused" => GapReason::Refused,
            _ => GapReason::Open,
        }
    }
}

/// A stretch of a conversation in which lines are known or feared to be missing.
/// Times are kept to the millisecond.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub id: i64,
    pub from: SystemTime,
    pub to: SystemTime,
    pub reason: GapReason,
}

/// A message that was written but has not reached the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    pub id: i64,
    /// As it was addressed, in its own upper and lower case.
    pub target: String,
    pub text: String,
    pub action: bool,
    pub reply_to: Option<String>,
    pub time: SystemTime,
    /// Only to be sent when somebody asks for it.
    pub held: bool,
    /// Held because it may have arrived. False when it certainly did not.
    pub in_doubt: bool,
}

fn gap_row(r: &Row<'_>) -> Result<Gap> {
    Ok(Gap {
        id: r.get("id")?,
        from: from_ms(r.get("from_ms")?),
        to: from_ms(r.get("to_ms")?),
        reason: GapReason::from_name(&r.get::<_, String>("reason")?),
    })
}

const IN_DOUBT: i64 = 1;
const NOT_DELIVERED: i64 = 2;

fn held_as(held: bool, in_doubt: bool) -> i64 {
    match (held, in_doubt) {
        (false, _) => 0,
        (true, true) => IN_DOUBT,
        (true, false) => NOT_DELIVERED,
    }
}

impl Store {
    pub fn add_gap(
        &self,
        network: &str,
        buffer: &str,
        from: SystemTime,
        to: SystemTime,
        reason: GapReason,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO gaps (network, buffer, from_ms, to_ms, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                network,
                buffer.to_lowercase(),
                to_ms(from),
                to_ms(to),
                reason.name()
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// The gaps of a conversation, earliest first.
    pub fn gaps(&self, network: &str, buffer: &str) -> Result<Vec<Gap>> {
        self.conn
            .prepare_cached(
                "SELECT id, from_ms, to_ms, reason FROM gaps
                 WHERE network = ?1 AND buffer = ?2 ORDER BY from_ms, id",
            )?
            .query_map(params![network, buffer.to_lowercase()], gap_row)?
            .collect()
    }

    /// A gap with its network and buffer.
    pub fn gap(&self, id: i64) -> Result<Option<(String, String, Gap)>> {
        self.conn
            .query_row(
                "SELECT network, buffer, id, from_ms, to_ms, reason FROM gaps WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, gap_row(r)?)),
            )
            .optional()
    }

    /// Does nothing when the gap is gone.
    pub fn set_gap(
        &self,
        id: i64,
        from: SystemTime,
        to: SystemTime,
        reason: GapReason,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE gaps SET from_ms = ?2, to_ms = ?3, reason = ?4 WHERE id = ?1",
            params![id, to_ms(from), to_ms(to), reason.name()],
        )?;
        Ok(())
    }

    pub fn remove_gap(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM gaps WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Opening a conversation that is open keeps its place.
    pub fn set_open(&self, network: &str, buffer: &str, open: bool) -> Result<()> {
        let sql = if open {
            "INSERT OR IGNORE INTO open_buffers (network, buffer) VALUES (?1, ?2)"
        } else {
            "DELETE FROM open_buffers WHERE network = ?1 AND buffer = ?2"
        };
        self.conn
            .execute(sql, params![network, buffer.to_lowercase()])?;
        Ok(())
    }

    /// Open conversations in the order they were opened, in lower case like
    /// `buffers`.
    pub fn open_buffers(&self, network: &str) -> Result<Vec<String>> {
        self.conn
            .prepare_cached("SELECT buffer FROM open_buffers WHERE network = ?1 ORDER BY id")?
            .query_map([network], |r| r.get(0))?
            .collect()
    }

    /// Returns the id it is kept under; the one in `unsent` is ignored.
    pub fn add_unsent(&self, network: &str, unsent: &Unsent) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO unsent (network, buffer, target, text, action, reply_to, time_ms, held)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                network,
                unsent.target.to_lowercase(),
                unsent.target,
                unsent.text,
                unsent.action,
                unsent.reply_to,
                to_ms(unsent.time),
                held_as(unsent.held, unsent.in_doubt)
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_unsent(&self, id: i64, text: &str, held: bool, in_doubt: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE unsent SET text = ?2, held = ?3 WHERE id = ?1",
            params![id, text, held_as(held, in_doubt)],
        )?;
        Ok(())
    }

    pub fn remove_unsent(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM unsent WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Unsent messages of a network, oldest first.
    pub fn unsent(&self, network: &str) -> Result<Vec<Unsent>> {
        self.conn
            .prepare_cached(
                "SELECT id, target, text, action, reply_to, time_ms, held FROM unsent
                 WHERE network = ?1 ORDER BY time_ms, id",
            )?
            .query_map([network], |r| {
                // Missing in rows from before the column.
                let held = r.get::<_, Option<i64>>(6)?.unwrap_or(IN_DOUBT);
                Ok(Unsent {
                    id: r.get(0)?,
                    target: r.get(1)?,
                    text: r.get(2)?,
                    action: r.get(3)?,
                    reply_to: r.get(4)?,
                    time: from_ms(r.get(5)?),
                    held: held != 0,
                    in_doubt: held == IN_DOUBT,
                })
            })?
            .collect()
    }

    /// Keep what is being written in a conversation; empty text forgets it.
    pub fn set_draft(&self, network: &str, buffer: &str, text: &str) -> Result<()> {
        let buffer = buffer.to_lowercase();
        if text.is_empty() {
            self.conn.execute(
                "DELETE FROM drafts WHERE network = ?1 AND buffer = ?2",
                params![network, buffer],
            )?;
        } else {
            self.conn.execute(
                "INSERT INTO drafts (network, buffer, text) VALUES (?1, ?2, ?3)
                 ON CONFLICT(network, buffer) DO UPDATE SET text = excluded.text",
                params![network, buffer, text],
            )?;
        }
        Ok(())
    }

    /// (buffer, text) of every draft on a network.
    pub fn drafts(&self, network: &str) -> Result<Vec<(String, String)>> {
        self.conn
            .prepare_cached("SELECT buffer, text FROM drafts WHERE network = ?1 ORDER BY buffer")?
            .query_map([network], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }
}
