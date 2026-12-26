//! Deleting, renaming, limiting and measuring the log.

use crate::schema::TABLES;
use crate::{Position, Result, Store, from_ms, to_ms};
use rusqlite::{OptionalExtension, ToSql, Transaction, TransactionBehavior, ffi, params};
use std::time::{Duration, SystemTime};

/// Counted for each line on top of its text: names, ids, and its share of the
/// indexes. About what short lines with a msgid take in a compacted file.
const LINE_OVERHEAD: i64 = 180;

/// How much of a network's log to keep. `None` is no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limit {
    pub max_age: Option<Duration>,
    /// Compared with `Size::bytes`.
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Size {
    pub messages: u64,
    /// An estimate: the bytes of the text plus a fixed amount for each line.
    /// The networks together come near `file_bytes`, but do not add up to it.
    pub bytes: u64,
    pub oldest: Option<SystemTime>,
    pub newest: Option<SystemTime>,
}

/// What `delete_buffer` and `delete_network` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deleted {
    /// How many lines are gone.
    pub messages: u64,
    /// The text is out of the file too. If not, another program is using the log,
    /// or the disk is full. Nothing shows the text any more, but bytes of it stay
    /// in the file until `compact` succeeds or the last program closes the log.
    pub erased: bool,
}

fn failure(code: i32, message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some(message))
}

impl Store {
    fn write(&self) -> Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
    }

    /// Delete everything kept about a conversation, also from the search index: all
    /// of it, or on an error nothing. Takes a while in a large log.
    pub fn delete_buffer(&self, network: &str, buffer: &str) -> Result<Deleted> {
        let buffer = buffer.to_lowercase();
        self.delete("network = ?1 AND buffer = ?2", &[&network, &buffer])
    }

    /// `delete_buffer` for every conversation of a network.
    pub fn delete_network(&self, network: &str) -> Result<Deleted> {
        self.delete("network = ?1", &[&network])
    }

    fn delete(&self, which: &str, params: &[&dyn ToSql]) -> Result<Deleted> {
        let tx = self.write()?;
        let mut messages = 0;
        for table in TABLES {
            let n = tx.execute(&format!("DELETE FROM {table} WHERE {which}"), params)?;
            if table == "messages" {
                messages = n as u64;
            }
        }
        self.rebuild_index()?;
        tx.commit()?;
        Ok(Deleted {
            messages,
            erased: self.shrink().is_ok(),
        })
    }

    /// Deleting a line only marks its words as deleted in the search index.
    /// FTS5's own 'secure-delete' would remove them, but it changes the format
    /// of the index, and 'optimize' does not always reach every mark.
    fn rebuild_index(&self) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')",
                [],
            )
            .map(|_| ())
    }

    /// Move everything kept under one network name to another. Fails when
    /// anything is kept under `to` already, since two logs cannot be told apart
    /// again. Names that differ only in case are different names.
    pub fn rename_network(&self, from: &str, to: &str) -> Result<()> {
        if from == to {
            return Ok(());
        }
        let tx = self.write()?;
        for table in TABLES {
            let taken = tx
                .prepare(&format!("SELECT 1 FROM {table} WHERE network = ?1"))?
                .exists([to])?;
            if taken {
                return Err(failure(
                    ffi::SQLITE_CONSTRAINT,
                    format!("the log already has a network named {to}"),
                ));
            }
            tx.execute(
                &format!("UPDATE {table} SET network = ?2 WHERE network = ?1"),
                [from, to],
            )?;
        }
        tx.commit()
    }

    /// Delete the oldest lines of a network that are over `limit`, with the
    /// reactions to them, and return how many. Gaps before what is left are
    /// forgotten or shortened. The size compared is the estimate
    /// in `Size::bytes`. The file shrinks, and the text is out of it for good,
    /// only with the next `compact`.
    pub fn prune(&self, network: &str, limit: &Limit) -> Result<u64> {
        let tx = self.write()?;
        let by_age = limit
            .max_age
            .and_then(|age| SystemTime::now().checked_sub(age))
            .map(|oldest| Position {
                time_ms: to_ms(oldest) - 1,
                id: i64::MAX,
            });
        let by_size = match limit.max_bytes {
            Some(max) => tx
                .query_row(
                    "SELECT time_ms, id FROM (
                         SELECT time_ms, id, sum(octet_length(text) + ?2) OVER (
                             ORDER BY time_ms DESC, id DESC ROWS UNBOUNDED PRECEDING
                         ) AS total FROM messages WHERE network = ?1
                     ) WHERE total > ?3 ORDER BY time_ms DESC, id DESC LIMIT 1",
                    params![
                        network,
                        LINE_OVERHEAD,
                        i64::try_from(max).unwrap_or(i64::MAX)
                    ],
                    |r| {
                        Ok(Position {
                            time_ms: r.get(0)?,
                            id: r.get(1)?,
                        })
                    },
                )
                .optional()?,
            None => None,
        };
        let Some(last) = by_age.max(by_size) else {
            return Ok(0);
        };
        tx.execute(
            "DELETE FROM reactions WHERE network = ?1 AND (buffer, msgid) IN (
                 SELECT buffer, msgid FROM messages
                 WHERE network = ?1 AND msgid IS NOT NULL AND (time_ms, id) <= (?2, ?3))",
            params![network, last.time_ms, last.id],
        )?;
        let n = tx.execute(
            "DELETE FROM messages WHERE network = ?1 AND (time_ms, id) <= (?2, ?3)",
            params![network, last.time_ms, last.id],
        )?;
        // Or it would be fetched, only to be deleted again.
        tx.execute(
            "DELETE FROM gaps WHERE network = ?1 AND to_ms <= ?2",
            params![network, last.time_ms],
        )?;
        tx.execute(
            "UPDATE gaps SET from_ms = ?2 WHERE network = ?1 AND from_ms < ?2",
            params![network, last.time_ms],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// Give unused space back and take deleted text out of the file. Rewrites
    /// the whole log, for which it needs free space of about twice its size.
    /// Fails when another program keeps using the log meanwhile; nothing is lost
    /// then, and it can be called again.
    pub fn compact(&self) -> Result<()> {
        self.rebuild_index()?;
        self.shrink()
    }

    fn shrink(&self) -> Result<()> {
        self.conn.execute_batch("VACUUM")?;
        let busy: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy {
            return Err(failure(
                ffi::SQLITE_BUSY,
                "another program is using the log, so it could not be compacted".into(),
            ));
        }
        Ok(())
    }

    /// The size of each network that has lines in the log, by name.
    pub fn sizes(&self) -> Result<Vec<(String, Size)>> {
        self.conn
            .prepare_cached(
                "SELECT network, count(*), sum(octet_length(text) + ?1), min(time_ms), max(time_ms)
                 FROM messages GROUP BY network ORDER BY network",
            )?
            .query_map([LINE_OVERHEAD], |r| {
                Ok((
                    r.get(0)?,
                    Size {
                        messages: r.get::<_, i64>(1)? as u64,
                        bytes: r.get::<_, i64>(2)? as u64,
                        oldest: r.get::<_, Option<i64>>(3)?.map(from_ms),
                        newest: r.get::<_, Option<i64>>(4)?.map(from_ms),
                    },
                ))
            })?
            .collect()
    }

    /// What the log takes on disk, including what is not yet merged into its
    /// main file.
    pub fn file_bytes(&self) -> Result<u64> {
        if let Some(path) = self.conn.path().filter(|p| !p.is_empty())
            && let Ok(main) = std::fs::metadata(path)
        {
            let wal = std::fs::metadata(format!("{path}-wal")).map_or(0, |m| m.len());
            return Ok(main.len() + wal);
        }
        let pragma = |name| {
            self.conn
                .pragma_query_value(None, name, |r| r.get::<_, i64>(0))
        };
        Ok((pragma("page_count")? * pragma("page_size")?) as u64)
    }
}
