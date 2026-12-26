//! What is in the file, and how an older file gets there.
//!
//! An installed older version opens the same file, runs its own statements and
//! ignores `user_version`. So a step may add tables and nullable columns, and
//! must leave everything that is already there as it is.

use crate::{Result, Store};
use rusqlite::{Connection, Transaction, TransactionBehavior};

/// The number of the last step in `MIGRATIONS`, kept in the file's `user_version`.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

const CONNECTION: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA secure_delete = ON;
";

/// Step `n` takes a file from version `n` to `n + 1`. Never change a released
/// step, add one.
const MIGRATIONS: &[fn(&Connection) -> Result<()>] = &[released, conversations, held];

/// What 0.9.0 and earlier create without setting a version.
const RELEASED: &str = "
CREATE TABLE IF NOT EXISTS messages (
    id        INTEGER PRIMARY KEY,
    network   TEXT NOT NULL,
    buffer    TEXT NOT NULL,
    kind      TEXT NOT NULL,
    extra     TEXT,
    sender    TEXT,
    text      TEXT NOT NULL,
    time_ms   INTEGER NOT NULL,
    msgid     TEXT,
    own       INTEGER NOT NULL DEFAULT 0,
    highlight INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS messages_buffer ON messages(network, buffer, time_ms, id);
CREATE UNIQUE INDEX IF NOT EXISTS messages_msgid ON messages(network, buffer, msgid) WHERE msgid IS NOT NULL;
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(text, sender, content='messages', content_rowid='id');
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, text, sender) VALUES (new.id, new.text, new.sender);
END;
CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, text, sender) VALUES ('delete', old.id, old.text, old.sender);
END;
CREATE TABLE IF NOT EXISTS read_markers (
    network TEXT NOT NULL,
    buffer  TEXT NOT NULL,
    time_ms INTEGER NOT NULL,
    PRIMARY KEY (network, buffer)
);
CREATE TABLE IF NOT EXISTS reactions (
    network TEXT NOT NULL,
    buffer  TEXT NOT NULL,
    msgid   TEXT NOT NULL,
    nick    TEXT NOT NULL,
    emoji   TEXT NOT NULL,
    time_ms INTEGER NOT NULL,
    PRIMARY KEY (network, buffer, msgid, nick, emoji)
);
";

const CONVERSATIONS: &str = "
CREATE TABLE IF NOT EXISTS gaps (
    id      INTEGER PRIMARY KEY,
    network TEXT NOT NULL,
    buffer  TEXT NOT NULL,
    from_ms INTEGER NOT NULL,
    to_ms   INTEGER NOT NULL,
    reason  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS gaps_buffer ON gaps(network, buffer, from_ms, id);
CREATE TABLE IF NOT EXISTS open_buffers (
    id      INTEGER PRIMARY KEY,
    network TEXT NOT NULL,
    buffer  TEXT NOT NULL,
    UNIQUE (network, buffer)
);
CREATE TABLE IF NOT EXISTS unsent (
    id       INTEGER PRIMARY KEY,
    network  TEXT NOT NULL,
    buffer   TEXT NOT NULL,
    target   TEXT NOT NULL,
    text     TEXT NOT NULL,
    action   INTEGER NOT NULL,
    reply_to TEXT,
    time_ms  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS drafts (
    network TEXT NOT NULL,
    buffer  TEXT NOT NULL,
    text    TEXT NOT NULL,
    PRIMARY KEY (network, buffer)
);
";

/// Every table that holds something of a conversation, each with the columns
/// `network` and `buffer`. Deleting and renaming go through all of them.
pub(crate) const TABLES: [&str; 7] = [
    "messages",
    "reactions",
    "read_markers",
    "gaps",
    "open_buffers",
    "unsent",
    "drafts",
];

fn released(conn: &Connection) -> Result<()> {
    conn.execute_batch(RELEASED)?;
    // Not in the table above: logs from before the first release lack it, and
    // the text of the table is to be the same in every file.
    let there = conn
        .prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name = 'reply_to'")?
        .exists([])?;
    if !there {
        conn.execute("ALTER TABLE messages ADD COLUMN reply_to TEXT", [])?;
    }
    Ok(())
}

fn conversations(conn: &Connection) -> Result<()> {
    conn.execute_batch(CONVERSATIONS)
}

/// NULL in the rows that are there already: whether those may be sent is not known.
fn held(conn: &Connection) -> Result<()> {
    conn.execute_batch("ALTER TABLE unsent ADD COLUMN held INTEGER")
}

fn version(conn: &Connection) -> Result<i64> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
}

pub(crate) fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(CONNECTION)?;
    while version(conn)? < SCHEMA_VERSION {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        // Read again now that no other program can be at the same step.
        let from = version(&tx)?.max(0);
        if let Some(step) = MIGRATIONS.get(from as usize) {
            step(&tx)?;
            tx.pragma_update(None, "user_version", from + 1)?;
        }
        tx.commit()?;
    }
    Ok(())
}

impl Store {
    /// The version of the open file. Above `SCHEMA_VERSION` when a newer Murk
    /// has extended it, which is then left as it is.
    pub fn schema_version(&self) -> Result<i64> {
        version(&self.conn)
    }
}
