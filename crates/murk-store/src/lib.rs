//! Persistent message log with full-text search, scrollback paging and read markers.

mod conversations;
mod export;
mod schema;
mod upkeep;

pub use conversations::{Gap, GapReason, Unsent};
pub use export::Format;
pub use schema::SCHEMA_VERSION;
pub use upkeep::{Deleted, Limit, Size};

use murk_core::session::contains_any;
use murk_core::{Line, LineKind};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type Result<T> = rusqlite::Result<T>;

/// Append `s` as a JSON string.
fn push_json(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A JSON array of strings, for passing lists to SQLite's json_each.
fn serde_json_array(items: &[&str]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json(&mut out, s);
    }
    out.push(']');
    out
}

/// The server buffer is stored under this name.
pub const SERVER_BUFFER: &str = "*server*";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub id: i64,
    pub network: String,
    pub buffer: String,
    pub kind: LineKind,
    pub sender: Option<String>,
    pub text: String,
    pub time: SystemTime,
    pub msgid: Option<String>,
    pub own: bool,
    pub highlight: bool,
    pub reply_to: Option<String>,
}

/// Where a line stands in its conversation: by time, then in the order logged.
/// Lines fetched from the server later are logged after newer ones, so neither
/// part is enough alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub time_ms: i64,
    pub id: i64,
}

impl Position {
    pub fn new(time: SystemTime, id: i64) -> Position {
        Position {
            time_ms: to_ms(time),
            id,
        }
    }
}

pub struct Store {
    conn: Connection,
    /// Whether `hide` was given words. Without any, no query looks at the text.
    hiding: Cell<bool>,
    /// The last id given to an unsent message.
    last_unsent: Cell<i64>,
}

/// For the WHERE of a query. Only what others wrote in a conversation is hidden.
const NOT_HIDDEN: &str = " AND (own = 1 OR buffer = '*server*'
    OR kind NOT IN ('privmsg', 'notice', 'action') OR NOT has_hidden_word(text))";

fn to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn from_ms(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64)
}

/// Kind name plus an optional extra field (reason, kick target or new nick).
fn encode_kind(k: &LineKind) -> (&'static str, Option<String>) {
    match k {
        LineKind::Privmsg => ("privmsg", None),
        LineKind::Notice => ("notice", None),
        LineKind::Action => ("action", None),
        LineKind::Join => ("join", None),
        LineKind::Part { reason } => ("part", reason.clone()),
        LineKind::Quit { reason } => ("quit", reason.clone()),
        LineKind::Kick { target, reason } => (
            "kick",
            Some(match reason {
                Some(r) => format!("{target} {r}"),
                None => target.clone(),
            }),
        ),
        LineKind::Nick { new } => ("nick", Some(new.clone())),
        LineKind::Topic => ("topic", None),
        LineKind::Mode => ("mode", None),
        LineKind::Server => ("server", None),
        LineKind::Error => ("error", None),
    }
}

fn decode_kind(kind: &str, extra: Option<String>) -> LineKind {
    match kind {
        "notice" => LineKind::Notice,
        "action" => LineKind::Action,
        "join" => LineKind::Join,
        "part" => LineKind::Part { reason: extra },
        "quit" => LineKind::Quit { reason: extra },
        "kick" => {
            let e = extra.unwrap_or_default();
            let (target, reason) = match e.split_once(' ') {
                Some((t, r)) => (t.to_string(), Some(r.to_string())),
                None => (e, None),
            };
            LineKind::Kick { target, reason }
        }
        "nick" => LineKind::Nick {
            new: extra.unwrap_or_default(),
        },
        "topic" => LineKind::Topic,
        "mode" => LineKind::Mode,
        "server" => LineKind::Server,
        "error" => LineKind::Error,
        _ => LineKind::Privmsg,
    }
}

const COLUMNS: &str =
    "id, network, buffer, kind, extra, sender, text, time_ms, msgid, own, highlight, reply_to";

fn row(r: &rusqlite::Row<'_>) -> Result<Stored> {
    Ok(Stored {
        id: r.get(0)?,
        network: r.get(1)?,
        buffer: r.get(2)?,
        kind: decode_kind(&r.get::<_, String>(3)?, r.get(4)?),
        sender: r.get(5)?,
        text: r.get(6)?,
        time: from_ms(r.get(7)?),
        msgid: r.get(8)?,
        own: r.get(9)?,
        highlight: r.get(10)?,
        reply_to: r.get(11)?,
    })
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        schema::prepare(&conn)?;
        Ok(Store {
            conn,
            hiding: Cell::new(false),
            last_unsent: Cell::new(0),
        })
    }

    /// Leave messages from others with one of these words out of pages, searches,
    /// mentions and counts from now on. They stay in the log and in exports, and are
    /// back once the word is not in the list any more.
    pub fn hide(&self, words: &[String]) -> Result<()> {
        let words: Vec<String> = words
            .iter()
            .filter(|w| !w.trim().is_empty())
            .cloned()
            .collect();
        let hiding = !words.is_empty();
        self.conn.create_scalar_function(
            "has_hidden_word",
            1,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_DIRECTONLY,
            move |ctx| Ok(contains_any(ctx.get_raw(0).as_str()?, &words)),
        )?;
        self.hiding.set(hiding);
        Ok(())
    }

    fn not_hidden(&self) -> &'static str {
        if self.hiding.get() { NOT_HIDDEN } else { "" }
    }

    /// Store a line. Returns `None` when a line with the same msgid is already logged,
    /// which is how bouncer and chathistory replays stay deduplicated. A replayed
    /// line without a msgid is compared by time, sender and text instead.
    pub fn insert(&self, network: &str, line: &Line) -> Result<Option<i64>> {
        let buffer = line.buffer.as_deref().unwrap_or(SERVER_BUFFER);
        let (kind, extra) = encode_kind(&line.kind);
        if line.history && line.msgid.is_none() {
            let known = self
                .conn
                .prepare_cached(
                    "SELECT 1 FROM messages WHERE network = ?1 AND buffer = ?2 AND time_ms = ?3
                       AND kind = ?4 AND extra IS ?5 AND sender IS ?6 AND text = ?7",
                )?
                .exists(params![
                    network,
                    buffer.to_lowercase(),
                    to_ms(line.time),
                    kind,
                    extra,
                    line.sender,
                    line.text
                ])?;
            if known {
                return Ok(None);
            }
        }
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO messages (network, buffer, kind, extra, sender, text, time_ms, msgid, own, highlight, reply_to)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                network,
                buffer.to_lowercase(),
                kind,
                extra,
                line.sender,
                line.text,
                to_ms(line.time),
                line.msgid,
                line.own,
                line.highlight,
                line.reply_to
            ],
        )?;
        Ok((n == 1).then(|| self.conn.last_insert_rowid()))
    }

    /// `insert`, and in the same step remove the unsent messages `done`, which this line
    /// shows to have arrived. On an error neither is done.
    pub fn insert_sent(&self, network: &str, line: &Line, done: &[i64]) -> Result<Option<i64>> {
        if done.is_empty() {
            return self.insert(network, line);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let id = self.insert(network, line)?;
        for row in done {
            self.remove_unsent(*row)?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Up to `limit` lines that sort before the line `before_id` (or the newest),
    /// returned oldest first. An id that is not in the log counts as none.
    pub fn page(
        &self,
        network: &str,
        buffer: &str,
        before_id: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Stored>> {
        let before = match before_id {
            Some(id) => self
                .conn
                .prepare_cached("SELECT time_ms FROM messages WHERE id = ?1")?
                .query_row([id], |r| r.get(0))
                .optional()?
                .map(|time_ms| Position { time_ms, id }),
            None => None,
        };
        self.page_before(network, buffer, before, limit)
    }

    /// Up to `limit` lines that sort before `before` (or the newest), returned
    /// oldest first. Passing the position of the first line of each page on reaches
    /// every line exactly once, whatever order they were logged in.
    pub fn page_before(
        &self,
        network: &str,
        buffer: &str,
        before: Option<Position>,
        limit: u32,
    ) -> Result<Vec<Stored>> {
        // The index messages_buffer has these columns in this order.
        let sql = format!(
            "SELECT {COLUMNS} FROM messages
             WHERE network = ?1 AND buffer = ?2 AND (time_ms, id) < (?3, ?4){}
             ORDER BY time_ms DESC, id DESC LIMIT ?5",
            self.not_hidden()
        );
        let before = before.unwrap_or(Position {
            time_ms: i64::MAX,
            id: i64::MAX,
        });
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut v: Vec<Stored> = stmt
            .query_map(
                params![
                    network,
                    buffer.to_lowercase(),
                    before.time_ms,
                    before.id,
                    limit
                ],
                row,
            )?
            .collect::<Result<_>>()?;
        v.reverse();
        Ok(v)
    }

    /// Lines that highlighted us, newest first, across every network.
    pub fn mentions(&self, limit: u32) -> Result<Vec<Stored>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM messages WHERE highlight = 1 AND own = 0{}
             ORDER BY time_ms DESC, id DESC LIMIT ?1",
            self.not_hidden()
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        stmt.query_map(params![limit], row)?.collect()
    }

    /// Full-text search using FTS5 query syntax, newest first.
    pub fn search(
        &self,
        query: &str,
        network: Option<&str>,
        buffer: Option<&str>,
        limit: u32,
    ) -> Result<Vec<Stored>> {
        let cols = COLUMNS
            .split(", ")
            .map(|c| format!("m.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        // Only the hits that are returned are read in full: a common word has a great
        // many, and sorting all of them with their texts takes most of the time.
        let sql = format!(
            "WITH newest AS MATERIALIZED (
               SELECT m.id FROM messages_fts f JOIN messages m ON m.id = f.rowid
               WHERE messages_fts MATCH ?1
                 AND (?2 IS NULL OR m.network = ?2)
                 AND (?3 IS NULL OR m.buffer = ?3){}
               ORDER BY m.time_ms DESC, m.id DESC LIMIT ?4)
             SELECT {cols} FROM newest JOIN messages m ON m.id = newest.id
             ORDER BY m.time_ms DESC, m.id DESC",
            self.not_hidden().replace("(text)", "(m.text)")
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        stmt.query_map(
            params![
                quote_fts(query),
                network,
                buffer.map(str::to_lowercase),
                limit
            ],
            row,
        )?
        .collect()
    }

    /// Record a reaction; repeats are ignored.
    pub fn add_reaction(
        &self,
        network: &str,
        buffer: &str,
        msgid: &str,
        nick: &str,
        emoji: &str,
    ) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.conn.execute(
            "INSERT OR IGNORE INTO reactions (network, buffer, msgid, nick, emoji, time_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![network, buffer.to_lowercase(), msgid, nick, emoji, now],
        )?;
        Ok(())
    }

    /// Reactions to any of `msgids` in a buffer: (msgid, emoji, nick), oldest first.
    pub fn remove_reaction(
        &self,
        network: &str,
        buffer: &str,
        msgid: &str,
        nick: &str,
        emoji: &str,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM reactions
             WHERE network = ?1 AND buffer = ?2 AND msgid = ?3 AND nick = ?4 AND emoji = ?5",
            params![network, buffer.to_lowercase(), msgid, nick, emoji],
        )?;
        Ok(())
    }

    pub fn reactions(
        &self,
        network: &str,
        buffer: &str,
        msgids: &[&str],
    ) -> Result<Vec<(String, String, String)>> {
        if msgids.is_empty() {
            return Ok(Vec::new());
        }
        let ids = serde_json_array(msgids);
        let mut stmt = self.conn.prepare_cached(
            "SELECT msgid, emoji, nick FROM reactions
             WHERE network = ?1 AND buffer = ?2 AND msgid IN (SELECT value FROM json_each(?3))
             ORDER BY time_ms, rowid",
        )?;
        stmt.query_map(params![network, buffer.to_lowercase(), ids], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect()
    }

    pub fn set_read_marker(&self, network: &str, buffer: &str, time: SystemTime) -> Result<()> {
        self.conn.execute(
            "INSERT INTO read_markers (network, buffer, time_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(network, buffer) DO UPDATE SET time_ms = max(time_ms, excluded.time_ms)",
            params![network, buffer.to_lowercase(), to_ms(time)],
        )?;
        Ok(())
    }

    pub fn read_marker(&self, network: &str, buffer: &str) -> Result<Option<SystemTime>> {
        self.conn
            .query_row(
                "SELECT time_ms FROM read_markers WHERE network = ?1 AND buffer = ?2",
                params![network, buffer.to_lowercase()],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map(|o| o.map(from_ms))
    }

    pub fn unread_count(&self, network: &str, buffer: &str) -> Result<u64> {
        let since = self.read_marker(network, buffer)?.map(to_ms).unwrap_or(0);
        let sql = format!(
            "SELECT count(*) FROM messages WHERE network = ?1 AND buffer = ?2 AND time_ms > ?3
               AND own = 0 AND kind IN ('privmsg', 'notice', 'action'){}",
            self.not_hidden()
        );
        self.conn
            .query_row(&sql, params![network, buffer.to_lowercase(), since], |r| {
                r.get::<_, i64>(0).map(|n| n as u64)
            })
    }

    /// How many messages others sent after `after`, or at all, and how many of
    /// them highlight. Counts what `unread_count` counts.
    pub fn missed(
        &self,
        network: &str,
        buffer: &str,
        after: Option<SystemTime>,
    ) -> Result<(u32, u32)> {
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE highlight = 1) FROM messages
             WHERE network = ?1 AND buffer = ?2 AND time_ms > ?3
               AND own = 0 AND kind IN ('privmsg', 'notice', 'action'){}",
            self.not_hidden()
        );
        self.conn.query_row(
            &sql,
            params![network, buffer.to_lowercase(), after.map_or(0, to_ms)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// Time and msgid of the newest message, hidden or not, for asking the server what
    /// came after it. One dated more than a day ahead is passed over: with a wrong
    /// clock behind it, nothing would ever come after it.
    pub fn newest_chat(
        &self,
        network: &str,
        buffer: &str,
    ) -> Result<Option<(SystemTime, Option<String>)>> {
        let latest = to_ms(SystemTime::now() + Duration::from_secs(24 * 60 * 60));
        self.conn
            .prepare_cached(
                "SELECT time_ms, msgid FROM messages
                 WHERE network = ?1 AND buffer = ?2 AND time_ms <= ?3
                   AND kind IN ('privmsg', 'notice', 'action')
                 ORDER BY time_ms DESC, id DESC LIMIT 1",
            )?
            .query_row(params![network, buffer.to_lowercase(), latest], |r| {
                Ok((from_ms(r.get(0)?), r.get(1)?))
            })
            .optional()
    }

    /// Networks that anything is kept about, by name.
    pub fn networks(&self) -> Result<Vec<String>> {
        // Steps from name to name on the index instead of reading every line.
        let mut sql = String::from(
            "WITH RECURSIVE logged(name) AS (
                 SELECT min(network) FROM messages
                 UNION ALL
                 SELECT (SELECT min(network) FROM messages WHERE network > name)
                 FROM logged WHERE name IS NOT NULL
             )
             SELECT name FROM logged WHERE name IS NOT NULL",
        );
        for table in schema::TABLES.iter().filter(|t| **t != "messages") {
            sql.push_str(&format!(" UNION SELECT network FROM {table}"));
        }
        sql.push_str(" ORDER BY 1");
        self.conn
            .prepare_cached(&sql)?
            .query_map([], |r| r.get(0))?
            .collect()
    }

    /// Buffers that have logged lines on a network, most recently active first.
    pub fn buffers(&self, network: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT buffer FROM messages WHERE network = ?1 GROUP BY buffer ORDER BY max(time_ms) DESC",
        )?;
        stmt.query_map(params![network], |r| r.get(0))?.collect()
    }
}

/// Treat plain user input as a phrase-per-word query so punctuation cannot
/// trip FTS5 syntax errors; input already using quotes or operators passes through.
fn quote_fts(q: &str) -> String {
    let advanced = q.contains('"')
        || q.contains(" OR ")
        || q.contains(" AND ")
        || q.contains(" NOT ")
        || q.ends_with('*');
    if advanced {
        return q.to_string();
    }
    q.split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(buffer: &str, text: &str, ms: u64, msgid: Option<&str>) -> Line {
        Line {
            network: 1,
            buffer: Some(buffer.into()),
            kind: LineKind::Privmsg,
            sender: Some("bob".into()),
            sender_host: None,
            text: text.into(),
            time: UNIX_EPOCH + Duration::from_millis(ms),
            msgid: msgid.map(str::to_string),
            own: false,
            highlight: false,
            history: false,
            reply_to: None,
        }
    }

    #[test]
    fn insert_page_dedup() {
        let s = Store::in_memory().unwrap();
        for i in 0..10 {
            s.insert("net", &line("#A", &format!("m{i}"), i * 1000, None))
                .unwrap();
        }
        assert!(
            s.insert("net", &line("#a", "x", 50_000, Some("id1")))
                .unwrap()
                .is_some()
        );
        assert!(
            s.insert("net", &line("#a", "x", 50_000, Some("id1")))
                .unwrap()
                .is_none()
        );

        let newest = s.page("net", "#a", None, 4).unwrap();
        assert_eq!(
            newest.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["m7", "m8", "m9", "x"]
        );
        let older = s.page("net", "#a", Some(newest[0].id), 3).unwrap();
        assert_eq!(
            older.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["m4", "m5", "m6"]
        );
    }

    #[test]
    fn pages_follow_time_and_not_the_order_logged() {
        let s = Store::in_memory().unwrap();
        // Several lines share a time, and the times come in no order.
        for i in 0..300u64 {
            let t = (i * 7919) % 40;
            s.insert("net", &line("#a", &format!("m{i}"), t, None))
                .unwrap();
            s.insert("net", &line("#b", "other", t, None)).unwrap();
        }
        let mut all: Vec<Stored> = Vec::new();
        loop {
            let before = all.first().map(|l| l.id);
            let page = s.page("net", "#a", before, 7).unwrap();
            if page.is_empty() {
                break;
            }
            all.splice(0..0, page);
        }
        let at: Vec<_> = all.iter().map(|l| Position::new(l.time, l.id)).collect();
        assert_eq!(at.len(), 300);
        assert!(at.is_sorted_by(|a, b| a < b));
        // An id that is not there is no reason to show nothing.
        assert_eq!(s.page("net", "#a", Some(9999), 7).unwrap().len(), 7);
    }

    #[test]
    fn replays_without_a_msgid_are_logged_once() {
        let s = Store::in_memory().unwrap();
        let mut l = line("#a", "hi", 1000, None);
        assert!(s.insert("net", &l).unwrap().is_some());
        // Saying the same twice is not a replay.
        assert!(s.insert("net", &l).unwrap().is_some());
        l.history = true;
        assert!(s.insert("net", &l).unwrap().is_none());
        l.sender = None;
        assert!(s.insert("net", &l).unwrap().is_some());
        assert!(s.insert("net", &l).unwrap().is_none());
    }

    /// Prints how long a page takes in a large log:
    /// `cargo test --release -p murk-store -- --ignored --nocapture large_log`
    #[test]
    #[ignore = "a measurement"]
    fn large_log() {
        let s = Store::in_memory().unwrap();
        s.conn.execute_batch("BEGIN").unwrap();
        // The newer half was logged first.
        for i in (250_000..500_000u64).chain(0..250_000) {
            s.insert(
                "net",
                &line("#a", "a line of ordinary length", i * 1000, None),
            )
            .unwrap();
        }
        s.conn.execute_batch("COMMIT").unwrap();
        let time = |what: &str, before: Option<i64>| {
            let _ = s.page("net", "#a", before, 200).unwrap();
            let start = std::time::Instant::now();
            for _ in 0..5 {
                let _ = s.page("net", "#a", before, 200).unwrap();
            }
            println!("{what}: {:?}", start.elapsed() / 5);
        };
        time("newest", None);
        time("middle", Some(1));
        time("near the start", Some(250_500));
    }

    #[test]
    fn kinds_roundtrip() {
        let s = Store::in_memory().unwrap();
        let mut l = line("#a", "", 1, None);
        l.kind = LineKind::Kick {
            target: "eve".into(),
            reason: Some("spam bot".into()),
        };
        s.insert("net", &l).unwrap();
        assert_eq!(s.page("net", "#a", None, 1).unwrap()[0].kind, l.kind);
    }

    #[test]
    fn reactions_roundtrip() {
        let s = Store::in_memory().unwrap();
        s.add_reaction("net", "#A", "m1", "bob", "👍").unwrap();
        s.add_reaction("net", "#a", "m1", "bob", "👍").unwrap();
        s.add_reaction("net", "#a", "m\"2", "amy", "🎉").unwrap();
        s.add_reaction("net", "#b", "m1", "zed", "🔥").unwrap();
        let r = s.reactions("net", "#a", &["m1", "m\"2"]).unwrap();
        assert_eq!(
            r,
            vec![
                ("m1".into(), "👍".into(), "bob".into()),
                ("m\"2".into(), "🎉".into(), "amy".into()),
            ]
        );
    }

    /// What `search` ran before it read full rows for the newest hits only.
    fn search_whole(
        s: &Store,
        query: &str,
        network: Option<&str>,
        buffer: Option<&str>,
        limit: u32,
    ) -> Vec<Stored> {
        let cols = format!("m.{}", COLUMNS.replace(", ", ", m."));
        let sql = format!(
            "SELECT {cols} FROM messages_fts f JOIN messages m ON m.id = f.rowid
             WHERE messages_fts MATCH ?1
               AND (?2 IS NULL OR m.network = ?2)
               AND (?3 IS NULL OR m.buffer = ?3){}
             ORDER BY m.time_ms DESC, m.id DESC LIMIT ?4",
            s.not_hidden().replace("(text)", "(m.text)")
        );
        let mut stmt = s.conn.prepare(&sql).unwrap();
        stmt.query_map(params![quote_fts(query), network, buffer, limit], row)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    #[test]
    fn search_finds_the_same_as_reading_every_hit() {
        let s = Store::in_memory().unwrap();
        // Out of order, and with many at the same time.
        for i in 0..600u64 {
            let text = match i % 3 {
                0 => "a common word",
                1 => "common but unwanted",
                _ => "something else",
            };
            let buffer = if i % 4 == 0 { "#b" } else { "#a" };
            let net = if i % 5 == 0 { "other" } else { "net" };
            s.insert(net, &line(buffer, text, (i * 7919) % 40, None))
                .unwrap();
        }
        let mut found = 0;
        for hidden in [vec![], vec!["unwanted".to_string()]] {
            s.hide(&hidden).unwrap();
            for query in ["common", "comm*", "word", "nothing"] {
                for network in [None, Some("net")] {
                    for buffer in [None, Some("#a")] {
                        for limit in [0, 1, 7, 100, 10_000] {
                            let new = s.search(query, network, buffer, limit).unwrap();
                            let old = search_whole(&s, query, network, buffer, limit);
                            assert_eq!(new, old, "{query} {network:?} {buffer:?} {limit}");
                            found += new.len();
                        }
                    }
                }
            }
        }
        assert!(found > 5000, "{found}");
    }

    /// Prints how long a search for a common word takes in a large log:
    /// `cargo test --release -p murk-store -- --ignored --nocapture common_word`
    #[test]
    #[ignore = "a measurement"]
    fn common_word() {
        let dir = std::env::temp_dir().join(format!("murk-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Store::open(dir.join("logs.db")).unwrap();
        s.conn.execute_batch("BEGIN").unwrap();
        for i in 0..1_000_000u64 {
            let text = match i % 2 {
                0 => "a line of ordinary length with the common word in it",
                _ => "another line of about the same length without it",
            };
            s.insert("net", &line("#a", text, i * 1000, None)).unwrap();
        }
        s.conn.execute_batch("COMMIT").unwrap();
        let time = |what: &str, f: &dyn Fn() -> Vec<Stored>| {
            let hits = f();
            let start = std::time::Instant::now();
            for _ in 0..10 {
                f();
            }
            println!("{what}: {:?}", start.elapsed() / 10);
            hits
        };
        let old = time("every row in full", &|| {
            search_whole(&s, "common", None, None, 100)
        });
        let new = time("the newest in full", &|| {
            s.search("common", None, None, 100).unwrap()
        });
        assert_eq!(new, old);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn search_and_markers() {
        let s = Store::in_memory().unwrap();
        s.insert("net", &line("#a", "the build is cursed", 1000, None))
            .unwrap();
        s.insert("net", &line("#b", "builds are fine", 2000, None))
            .unwrap();
        s.insert("other", &line("#a", "cursed again", 3000, None))
            .unwrap();

        assert_eq!(s.search("cursed", None, None, 10).unwrap().len(), 2);
        assert_eq!(s.search("cursed", Some("net"), None, 10).unwrap().len(), 1);
        assert_eq!(s.search("build*", None, None, 10).unwrap().len(), 2);
        // Punctuation in plain input must not raise a syntax error.
        assert!(s.search("is (cursed", None, None, 10).is_ok());

        assert_eq!(s.unread_count("net", "#a").unwrap(), 1);
        s.set_read_marker("net", "#a", UNIX_EPOCH + Duration::from_millis(1000))
            .unwrap();
        assert_eq!(s.unread_count("net", "#a").unwrap(), 0);
        // Markers never move backwards.
        s.set_read_marker("net", "#a", UNIX_EPOCH).unwrap();
        assert_eq!(
            s.read_marker("net", "#a").unwrap(),
            Some(UNIX_EPOCH + Duration::from_millis(1000))
        );
        assert_eq!(s.buffers("net").unwrap(), ["#b", "#a"]);
    }
}
