//! Logs written by earlier versions open, page in order and stay readable by them.

use murk_core::{Line, LineKind};
use murk_store::{GapReason, Position, SCHEMA_VERSION, Store, Stored};
use rusqlite::{Connection, StatementStatus, params};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The schema before the first release. Everything in it is in later ones too.
const UNRELEASED: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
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
";

/// What v0.1.0 to v0.8.0 add to it.
const REACTIONS: &str = "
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

const OLD_INSERT: &str = "INSERT OR IGNORE INTO messages
    (network, buffer, kind, extra, sender, text, time_ms, msgid, own, highlight)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

const RELEASED_INSERT: &str = "INSERT OR IGNORE INTO messages
    (network, buffer, kind, extra, sender, text, time_ms, msgid, own, highlight, reply_to)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)";

const RELEASED_PAGE: &str = "SELECT id, network, buffer, kind, extra, sender, text, time_ms, msgid, own, highlight, reply_to
    FROM messages WHERE network = ?1 AND buffer = ?2 AND id < ?3
    ORDER BY time_ms DESC, id DESC LIMIT ?4";

/// Copies of private queries; `current` fails once the source says otherwise.
const PAGE_TAIL: &str = "FROM messages
    WHERE network = ?1 AND buffer = ?2 AND (time_ms, id) < (?3, ?4)
    ORDER BY time_ms DESC, id DESC LIMIT ?5";
const KNOWN: &str = "SELECT 1 FROM messages WHERE network = ?1 AND buffer = ?2 AND time_ms = ?3
    AND kind = ?4 AND extra IS ?5 AND sender IS ?6 AND text = ?7";

fn words(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// As they run while no words are hidden, when nothing stands in for the `{}`.
fn current(sql: &str) {
    let source = include_str!("../src/lib.rs").replace("{}", "");
    assert!(
        words(&source).contains(&words(sql)),
        "the store no longer runs: {sql}"
    );
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "murk-earlier-logs-{}-{nanos}-{n}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        Dir(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

/// Repeatable, so a failure can be looked into.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Version {
    Unreleased,
    Released,
}

/// Opens a log the way that version did at every start.
fn open_as(version: Version, path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(UNRELEASED).unwrap();
    if version == Version::Released {
        conn.execute_batch(REACTIONS).unwrap();
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN reply_to TEXT", []);
    }
    conn
}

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

/// Logs a line as that version did: names in lower case, no look at what is there.
fn log_as(version: Version, conn: &Connection, l: &Line) -> bool {
    let (kind, extra) = match &l.kind {
        LineKind::Privmsg => ("privmsg", None),
        LineKind::Join => ("join", None),
        LineKind::Quit { reason } => ("quit", reason.clone()),
        other => panic!("not used here: {other:?}"),
    };
    let buffer = l.buffer.as_deref().unwrap().to_lowercase();
    let ms = l.time.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
    let n = match version {
        Version::Unreleased => conn.prepare_cached(OLD_INSERT).unwrap().execute(params![
            "net",
            buffer,
            kind,
            extra,
            l.sender,
            l.text,
            ms,
            l.msgid,
            l.own,
            l.highlight
        ]),
        Version::Released => conn
            .prepare_cached(RELEASED_INSERT)
            .unwrap()
            .execute(params![
                "net",
                buffer,
                kind,
                extra,
                l.sender,
                l.text,
                ms,
                l.msgid,
                l.own,
                l.highlight,
                l.reply_to
            ]),
    };
    n.unwrap() == 1
}

/// Live lines first, then batches of ever older history, with replays in between.
fn fill(version: Version, conn: &Connection) {
    let mut r = Random(0x9e37_79b9_7f4a_7c15);
    conn.execute_batch("BEGIN").unwrap();
    for batch in 0..8u64 {
        let base = (7 - batch) * 100;
        for i in 0..150 {
            // A hundred times for 150 lines, and the oldest at zero.
            let id = format!("id-{batch}-{i}");
            let msgid = (r.below(2) == 0).then_some(id.as_str());
            let name = ["#Rust", "#rust", "#RUST"][r.below(3) as usize];
            let mut l = line(name, &format!("m{batch}-{i}"), base + r.below(100), msgid);
            match r.below(10) {
                0 => {
                    l.kind = LineKind::Join;
                    l.text.clear();
                }
                1 => l.kind = LineKind::Quit { reason: None },
                2 => l.sender = None,
                _ => {}
            }
            assert!(log_as(version, conn, &l));
            // Replayed: refused with a msgid, logged twice without one.
            if r.below(10) == 0 {
                assert_eq!(log_as(version, conn, &l), l.msgid.is_none());
            }
            l.buffer = Some("#Other".into());
            assert!(log_as(version, conn, &l));
        }
    }
    conn.execute_batch("COMMIT").unwrap();
}

fn positions(conn: &Connection, buffer: &str) -> BTreeSet<Position> {
    conn.prepare("SELECT time_ms, id FROM messages WHERE network = 'net' AND buffer = ?1")
        .unwrap()
        .query_map([buffer], |r| {
            Ok(Position {
                time_ms: r.get(0)?,
                id: r.get(1)?,
            })
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn position(l: &Stored) -> Position {
    Position::new(l.time, l.id)
}

type Object = (String, String, String, Option<String>);

/// Everything that decides whether another version can use the file.
fn format_of(path: &Path) -> (Vec<Object>, Vec<i64>, String) {
    let conn = Connection::open(path).unwrap();
    let objects = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let numbers = ["user_version", "application_id"]
        .map(|p| conn.pragma_query_value(None, p, |r| r.get(0)).unwrap())
        .to_vec();
    let journal = conn
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    (objects, numbers, journal)
}

fn pages_everything(version: Version) {
    let dir = Dir::new();
    let path = dir.file("logs.db");
    let old = open_as(version, &path);
    fill(version, &old);
    let logged = positions(&old, "#rust");
    assert!(logged.len() > 1200);

    let store = Store::open(&path).unwrap();
    let mut r = Random(42);
    for (round, by_id) in [false, true, false].into_iter().enumerate() {
        let mut expected = positions(&old, "#rust");
        let mut seen: Vec<Stored> = Vec::new();
        for step in 0.. {
            let limit = 1 + r.below(60) as u32;
            let page = if by_id {
                store.page("net", "#RUST", seen.first().map(|l| l.id), limit)
            } else {
                store.page_before("net", "#RUST", seen.first().map(position), limit)
            }
            .unwrap();
            if page.is_empty() {
                break;
            }
            assert!(page.len() <= limit as usize);
            seen.splice(0..0, page);

            // Lines go on arriving at any time, from this version and, in a
            // second client on the same file, from the earlier one.
            let ms = r.below(900);
            let l = line("#Rust", &format!("late {round} {step}"), ms, None);
            let id = if step % 2 == 0 {
                store.insert("net", &l).unwrap().unwrap()
            } else {
                assert!(log_as(version, &old, &l));
                old.last_insert_rowid()
            };
            let at = Position::new(l.time, id);
            if at < position(&seen[0]) {
                expected.insert(at);
            }
        }
        let got: Vec<_> = seen.iter().map(position).collect();
        assert_eq!(got, expected.into_iter().collect::<Vec<_>>());
        assert!(seen.iter().all(|l| l.buffer == "#rust"));
    }
    assert!(logged.is_subset(&positions(&old, "#rust")));
}

#[test]
fn a_released_log_pages_every_line_once_in_order() {
    pages_everything(Version::Released);
}

#[test]
fn a_log_from_before_the_first_release_pages_every_line_once_in_order() {
    pages_everything(Version::Unreleased);
}

#[test]
fn replays_of_lines_an_earlier_version_logged_are_known() {
    let dir = Dir::new();
    let path = dir.file("logs.db");
    let mut lines = vec![
        line("#Rust", "plain", 1000, None),
        line("#Rust", "with an id", 1000, Some("a")),
        line("#Rust", "", 1000, None),
        line("#Rust", "nobody", 1000, None),
    ];
    lines[2].kind = LineKind::Quit {
        reason: Some("bye".into()),
    };
    lines[3].sender = None;
    {
        let old = open_as(Version::Released, &path);
        for l in &lines {
            assert!(log_as(Version::Released, &old, l));
        }
    }
    let store = Store::open(&path).unwrap();
    for l in &mut lines {
        l.buffer = Some("#RUST".into());
        l.history = true;
        assert_eq!(store.insert("net", l).unwrap(), None, "{l:?}");
        l.time += Duration::from_millis(1);
        l.msgid = None;
        assert!(store.insert("net", l).unwrap().is_some(), "{l:?}");
    }
}

/// Everything 0.9.0 does with a log except paging and logging, which `log_as`
/// and `RELEASED_PAGE` do. Returns what it found.
fn use_as_released(old: &Connection, buffer: &str) -> Vec<i64> {
    old.execute(
        "INSERT OR IGNORE INTO reactions (network, buffer, msgid, nick, emoji, time_ms)
         VALUES ('net', ?1, 'old', 'amy', '+', 1), ('net', ?1, 'old', 'zed', '+', 2)",
        [buffer],
    )
    .unwrap();
    old.execute(
        "DELETE FROM reactions
         WHERE network = 'net' AND buffer = ?1 AND msgid = 'old' AND nick = 'zed' AND emoji = '+'",
        [buffer],
    )
    .unwrap();
    old.execute(
        "INSERT INTO read_markers (network, buffer, time_ms) VALUES ('net', ?1, 1500)
         ON CONFLICT(network, buffer) DO UPDATE SET time_ms = max(time_ms, excluded.time_ms)",
        [buffer],
    )
    .unwrap();
    [
        "SELECT count(*) FROM (SELECT msgid, emoji, nick FROM reactions
         WHERE network = 'net' AND buffer = ?1 AND msgid IN (SELECT value FROM json_each('[\"old\",\"new\"]'))
         ORDER BY time_ms, rowid)",
        "SELECT time_ms FROM read_markers WHERE network = 'net' AND buffer = ?1",
        "SELECT count(*) FROM messages WHERE network = 'net' AND buffer = ?1 AND time_ms > 1500
         AND own = 0 AND kind IN ('privmsg', 'notice', 'action')",
        "SELECT count(*) FROM (SELECT buffer FROM messages WHERE network = 'net'
         GROUP BY buffer ORDER BY max(time_ms) DESC) WHERE buffer = ?1",
        "SELECT count(*) FROM (SELECT id FROM messages WHERE highlight = 1 AND own = 0
         ORDER BY time_ms DESC, id DESC LIMIT 9) WHERE ?1 = ?1",
        "SELECT count(*) FROM messages_fts f JOIN messages m ON m.id = f.rowid
         WHERE messages_fts MATCH '\"tuba\"' AND m.network = 'net' AND m.buffer = ?1",
    ]
    .map(|sql| old.query_row(sql, [buffer], |r| r.get(0)).unwrap())
    .to_vec()
}

#[test]
fn an_earlier_version_goes_on_using_an_extended_log() {
    let dir = Dir::new();
    let path = dir.file("logs.db");
    {
        let old = open_as(Version::Released, &path);
        log_as(
            Version::Released,
            &old,
            &line("#Rust", "tuba one", 1000, Some("old")),
        );
        log_as(
            Version::Released,
            &old,
            &line("#gone", "tuba gone", 1000, None),
        );
    }
    let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
    let gap = {
        let new = Store::open(&path).unwrap();
        let mut l = line("#Rust", "tuba two", 2000, Some("new"));
        l.highlight = true;
        new.insert("net", &l).unwrap();
        new.add_reaction("net", "#rust", "new", "amy", "+").unwrap();
        new.set_open("net", "#rust", true).unwrap();
        new.set_draft("net", "#rust", "a draft").unwrap();
        // Rebuilds the search index and rewrites the file.
        assert_eq!(new.delete_buffer("net", "#gone").unwrap().messages, 1);
        new.add_gap("net", "#rust", at(1), at(2), GapReason::Refused)
            .unwrap()
    };
    let extended = format_of(&path);
    {
        let old = open_as(Version::Released, &path);
        let l = line("#Rust", "tuba three", 3000, Some("three"));
        assert!(log_as(Version::Released, &old, &l));
        assert!(!log_as(Version::Released, &old, &l));
        assert_eq!(use_as_released(&old, "#rust"), [2, 1500, 2, 1, 1, 3]);
        let page = old
            .prepare(RELEASED_PAGE)
            .unwrap()
            .query_map(params!["net", "#rust", i64::MAX, 50], |r| r.get(6))
            .unwrap()
            .collect::<Result<Vec<String>, _>>()
            .unwrap();
        assert_eq!(page, ["tuba three", "tuba two", "tuba one"]);
        old.execute(
            "INSERT INTO messages_fts(messages_fts, rank) VALUES ('integrity-check', 1)",
            [],
        )
        .unwrap();
    }
    assert_eq!(format_of(&path), extended);

    let new = Store::open(&path).unwrap();
    assert_eq!(new.search("tuba", None, None, 9).unwrap().len(), 3);
    assert_eq!(new.missed("net", "#rust", Some(at(1500))).unwrap(), (2, 1));
    assert_eq!(new.read_marker("net", "#rust").unwrap(), Some(at(1500)));
    assert_eq!(
        new.newest_chat("net", "#rust").unwrap(),
        Some((at(3000), Some("three".into())))
    );
    let old_reactions = new.reactions("net", "#rust", &["old"]).unwrap();
    assert_eq!(old_reactions, [("old".into(), "+".into(), "amy".into())]);
    assert_eq!(new.gaps("net", "#rust").unwrap()[0].id, gap);
    assert_eq!(new.open_buffers("net").unwrap(), ["#rust"]);
    assert_eq!(new.drafts("net").unwrap()[0].1, "a draft");
}

#[test]
fn the_format_only_gains_what_released_versions_pass_over() {
    let dir = Dir::new();
    let reference = dir.file("reference.db");
    drop(open_as(Version::Released, &reference));
    let released = format_of(&reference);
    assert_eq!(released.1, [0, 0]);
    assert_eq!(released.2, "wal");
    // Whichever way a log got to this version, it is the same.
    let fresh = dir.file("fresh.db");
    assert_eq!(
        Store::open(&fresh).unwrap().schema_version().unwrap(),
        SCHEMA_VERSION
    );
    let expected = format_of(&fresh);
    assert_eq!(expected.1, [SCHEMA_VERSION, 0]);
    assert_eq!(expected.2, "wal");
    for object in &released.0 {
        assert!(expected.0.contains(object), "{object:?}");
    }
    let old_tables = ["messages", "reactions", "read_markers"];
    for object in expected.0.iter().filter(|o| !released.0.contains(o)) {
        assert!(!old_tables.contains(&object.2.as_str()), "{object:?}");
    }

    for (name, version) in [
        ("new.db", None),
        ("unreleased.db", Some(Version::Unreleased)),
        ("released.db", Some(Version::Released)),
    ] {
        let path = dir.file(name);
        if let Some(version) = version {
            fill(version, &open_as(version, &path));
        }
        {
            let store = Store::open(&path).unwrap();
            let mut l = line("#Rust", "from the new version", 5000, None);
            l.history = true;
            assert!(store.insert("net", &l).unwrap().is_some());
            store.page("net", "#rust", None, 50).unwrap();
        }
        assert_eq!(format_of(&path), expected, "{name}");

        // Back to the earlier version: it starts, reads, logs and searches.
        let old = open_as(Version::Released, &path);
        let page: Vec<(i64, String)> = old
            .prepare(RELEASED_PAGE)
            .unwrap()
            .query_map(params!["net", "#rust", i64::MAX, 50], |r| {
                let _: Option<String> = r.get(11)?;
                Ok((r.get(0)?, r.get(6)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(page[0].1, "from the new version", "{name}");
        assert!(log_as(
            Version::Released,
            &old,
            &line("#Rust", "back again", 6000, Some("back"))
        ));
        let found: i64 = old
            .query_row(
                "SELECT count(*) FROM messages_fts f JOIN messages m ON m.id = f.rowid
                 WHERE messages_fts MATCH '\"version\" OR \"again\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 2, "{name}");
        let ok: String = old
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok", "{name}");
        // Fails when the search index and the lines disagree.
        old.execute(
            "INSERT INTO messages_fts(messages_fts, rank) VALUES ('integrity-check', 1)",
            [],
        )
        .unwrap();
        drop(old);
        assert_eq!(format_of(&path), expected, "{name}");
    }
}

fn plan(conn: &Connection, sql: &str) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let n = stmt.parameter_count();
    stmt.query_map(rusqlite::params_from_iter(vec![0; n]), |r| {
        r.get::<_, String>(3)
    })
    .unwrap()
    .collect::<Result<Vec<_>, _>>()
    .unwrap()
    .join("; ")
}

/// Lines at one time in `large_log`, which starts with as many at other times.
const SAME: i64 = 20_000;
const SAME_MS: i64 = 10_000_000;

fn large_log(path: &Path) -> Connection {
    let conn = open_as(Version::Released, path);
    conn.execute(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < 2 * ?1)
         INSERT INTO messages (network, buffer, kind, sender, text, time_ms)
         SELECT 'net', '#rust', 'privmsg', 'bob', 'line ' || i,
                CASE WHEN i < ?1 THEN i ELSE ?2 END FROM n",
        [SAME, SAME_MS],
    )
    .unwrap();
    conn
}

#[test]
fn both_queries_run_on_the_index() {
    current(PAGE_TAIL);
    current(KNOWN);
    let dir = Dir::new();
    let conn = large_log(&dir.file("logs.db"));

    let page = format!("SELECT * {PAGE_TAIL}");
    assert_eq!(
        plan(&conn, &page),
        "SEARCH messages USING INDEX messages_buffer (network=? AND buffer=? AND time_ms<?)"
    );
    assert_eq!(
        plan(&conn, KNOWN),
        "SEARCH messages USING INDEX messages_buffer (network=? AND buffer=? AND time_ms=?)"
    );

    // Counted rather than timed.
    let mut stmt = conn.prepare(&page).unwrap();
    let mut steps = |ms: i64, id: i64| {
        let rows = stmt
            .query_map(params!["net", "#rust", ms, id, 50], |_| Ok(()))
            .unwrap()
            .count();
        assert_eq!(rows, 50);
        assert_eq!(stmt.get_status(StatementStatus::Sort), 0);
        assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);
        stmt.reset_status(StatementStatus::VmStep)
    };
    let apart = steps(SAME / 2, SAME / 2);
    assert!(apart < 50 * 40, "{apart} steps");
    // The index is entered by time alone, so the later lines of that very time
    // are stepped over, and no others.
    let within = steps(SAME_MS, SAME + 100);
    println!("a page takes {apart} steps, {within} within one time");
    assert!(i64::from(within) < SAME * 20, "{within} steps");

    let mut stmt = conn.prepare(KNOWN).unwrap();
    let none = None::<String>;
    let mut steps = |ms: i64| {
        let args = params!["net", "#rust", ms, "privmsg", none, "bob", "not there"];
        assert!(!stmt.exists(args).unwrap());
        assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);
        stmt.reset_status(StatementStatus::VmStep)
    };
    let alone = steps(7);
    assert!(alone < 100, "{alone} steps");
    // Every line of that very time is compared, and no other.
    let shared = steps(SAME_MS);
    println!("a replay takes {alone} steps, {shared} within one time");
    assert!(i64::from(shared) < SAME * 20, "{shared} steps");
}

#[test]
fn replays_into_many_lines_of_one_time_stay_fast() {
    let dir = Dir::new();
    let path = dir.file("logs.db");
    drop(large_log(&path));
    let store = Store::open(&path).unwrap();
    let start = Instant::now();
    for i in 0..100 {
        let mut l = line("#Rust", &format!("replay {i}"), SAME_MS as u64, None);
        l.history = true;
        assert!(store.insert("net", &l).unwrap().is_some());
        assert!(store.insert("net", &l).unwrap().is_none());
    }
    let took = start.elapsed();
    println!("200 replays among {SAME} lines of one time: {took:?}");
    // Far above what it takes, so that only a change in kind fails.
    assert!(took < Duration::from_secs(20), "{took:?}");

    let start = Instant::now();
    let mut before = None;
    let mut seen = 0;
    loop {
        let page = store.page_before("net", "#rust", before, 200).unwrap();
        let Some(first) = page.first() else { break };
        before = Some(position(first));
        seen += page.len();
    }
    println!("all {seen} lines in pages of 200: {:?}", start.elapsed());
    assert_eq!(seen as i64, 2 * SAME + 100);
}
