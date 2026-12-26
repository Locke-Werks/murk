//! What is kept besides the lines, and deleting, renaming, limiting and exporting.

use murk_core::{Line, LineKind};
use murk_store::{Deleted, Format, GapReason, Limit, SCHEMA_VERSION, Store, Unsent};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("murk-keeping-{}-{nanos}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Dir(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("logs.db")
    }

    /// Whether any file of the log holds `word`, in any case.
    fn holds(&self, word: &str) -> bool {
        std::fs::read_dir(&self.0).unwrap().any(|f| {
            let bytes = std::fs::read(f.unwrap().path()).unwrap();
            bytes
                .windows(word.len())
                .any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
        })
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

fn gone(messages: u64) -> Deleted {
    Deleted {
        messages,
        erased: true,
    }
}

fn at(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn line(buffer: &str, text: &str, ms: u64, msgid: Option<&str>) -> Line {
    Line {
        network: 1,
        buffer: Some(buffer.into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: text.into(),
        time: at(ms),
        msgid: msgid.map(str::to_string),
        own: false,
        highlight: false,
        history: false,
        reply_to: None,
    }
}

fn unsent(target: &str, text: &str, ms: u64) -> Unsent {
    Unsent {
        id: 77,
        target: target.into(),
        text: text.into(),
        action: true,
        reply_to: Some("m1".into()),
        time: at(ms),
        held: false,
        in_doubt: false,
    }
}

/// Puts something about the conversation in every table.
fn fill(s: &Store, network: &str, buffer: &str, text: &str) {
    s.insert(network, &line(buffer, text, 1000, Some("m1")))
        .unwrap();
    s.insert(network, &line(buffer, text, 2000, None)).unwrap();
    s.add_reaction(network, buffer, "m1", "amy", text).unwrap();
    s.set_read_marker(network, buffer, at(1000)).unwrap();
    s.add_gap(network, buffer, at(1), at(2), GapReason::Open)
        .unwrap();
    s.set_open(network, buffer, true).unwrap();
    s.add_unsent(network, &unsent(buffer, text, 1)).unwrap();
    s.set_draft(network, buffer, text).unwrap();
}

/// How many of the kinds of things `fill` leaves are there.
fn kept(s: &Store, network: &str, buffer: &str) -> usize {
    let low = buffer.to_lowercase();
    [
        !s.page(network, buffer, None, 9).unwrap().is_empty(),
        !s.reactions(network, buffer, &["m1"]).unwrap().is_empty(),
        s.read_marker(network, buffer).unwrap().is_some(),
        !s.gaps(network, buffer).unwrap().is_empty(),
        s.open_buffers(network).unwrap().contains(&low),
        s.unsent(network)
            .unwrap()
            .iter()
            .any(|u| u.target.to_lowercase() == low),
        s.drafts(network).unwrap().iter().any(|d| d.0 == low),
    ]
    .into_iter()
    .filter(|there| *there)
    .count()
}

/// The search index and the lines agree.
fn check(path: &Path) {
    let conn = Connection::open(path).unwrap();
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    conn.execute(
        "INSERT INTO messages_fts(messages_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )
    .unwrap();
}

#[test]
fn gaps_are_kept_in_time_order_and_can_be_changed() {
    let s = Store::in_memory().unwrap();
    let late = s
        .add_gap("net", "#Ä", at(500), at(900), GapReason::Open)
        .unwrap();
    let early = s
        .add_gap("net", "#ä", at(100), at(200), GapReason::NotKept)
        .unwrap();
    s.add_gap("net", "#b", at(1), at(2), GapReason::Refused)
        .unwrap();
    let ids = |s: &Store| -> Vec<i64> {
        let gaps = s.gaps("net", "#Ä").unwrap();
        gaps.iter().map(|g| g.id).collect()
    };
    assert_eq!(ids(&s), [early, late]);

    s.set_gap(late, at(50), at(60), GapReason::Refused).unwrap();
    assert_eq!(ids(&s), [late, early]);
    let (network, buffer, gap) = s.gap(late).unwrap().unwrap();
    assert_eq!((network.as_str(), buffer.as_str()), ("net", "#ä"));
    assert_eq!(
        (gap.from, gap.to, gap.reason),
        (at(50), at(60), GapReason::Refused)
    );
    assert_eq!(s.gap(early).unwrap().unwrap().2.reason, GapReason::NotKept);

    s.remove_gap(late).unwrap();
    assert_eq!(s.gap(late).unwrap(), None);
    assert_eq!(ids(&s), [early]);
}

#[test]
fn open_conversations_keep_the_order_they_were_opened_in() {
    let s = Store::in_memory().unwrap();
    for b in ["#b", "#C", "#a", "#B"] {
        s.set_open("net", b, true).unwrap();
    }
    s.set_open("other", "#x", true).unwrap();
    assert_eq!(s.open_buffers("net").unwrap(), ["#b", "#c", "#a"]);
    s.set_open("net", "#B", false).unwrap();
    s.set_open("net", "#b", true).unwrap();
    assert_eq!(s.open_buffers("net").unwrap(), ["#c", "#a", "#b"]);
}

#[test]
fn unsent_messages_and_drafts_survive_a_restart() {
    let dir = Dir::new();
    let (first, second) = {
        let s = Store::open(dir.log()).unwrap();
        let second = s.add_unsent("net", &unsent("#Rust", "two", 20)).unwrap();
        let first = s.add_unsent("net", &unsent("amy", "one", 10)).unwrap();
        s.update_unsent(first, "one, better", true, true).unwrap();
        s.set_draft("net", "#Rust", "half a").unwrap();
        s.set_draft("net", "#rust", "half a thought").unwrap();
        s.set_draft("net", "amy", "x").unwrap();
        s.set_draft("net", "AMY", "").unwrap();
        (first, second)
    };
    let s = Store::open(dir.log()).unwrap();
    s.update_unsent(second, "two", true, false).unwrap();
    let kept = s.unsent("net").unwrap();
    let marks: Vec<_> = kept.iter().map(|u| (u.held, u.in_doubt)).collect();
    assert_eq!(marks, [(true, true), (true, false)]);
    s.update_unsent(second, "two", false, false).unwrap();
    let mut expected = [unsent("amy", "one, better", 10), unsent("#Rust", "two", 20)];
    expected[0].id = first;
    expected[0].held = true;
    expected[0].in_doubt = true;
    expected[1].id = second;
    assert_eq!(s.unsent("net").unwrap(), expected);
    s.remove_unsent(first).unwrap();
    assert_eq!(s.unsent("net").unwrap(), expected[1..]);
    assert_eq!(
        s.drafts("net").unwrap(),
        [("#rust".to_string(), "half a thought".to_string())]
    );
}

#[test]
fn the_newest_message_is_one_somebody_wrote_and_not_from_the_future() {
    let s = Store::in_memory().unwrap();
    assert_eq!(s.newest_chat("net", "#a").unwrap(), None);
    s.insert("net", &line("#a", "x", 1000, Some("m1"))).unwrap();
    s.insert("net", &line("#a", "older, logged later", 500, None))
        .unwrap();
    let mut join = line("#a", "", 2000, None);
    join.kind = LineKind::Join;
    s.insert("net", &join).unwrap();
    let hour = Duration::from_secs(3600);
    let mut ahead = line("#a", "wrong clock", 0, Some("m2"));
    ahead.time = SystemTime::now() + 25 * hour;
    s.insert("net", &ahead).unwrap();
    assert_eq!(
        s.newest_chat("net", "#A").unwrap(),
        Some((at(1000), Some("m1".into())))
    );
    ahead.time -= 2 * hour;
    ahead.msgid = None;
    s.insert("net", &ahead).unwrap();
    assert_eq!(s.newest_chat("net", "#a").unwrap().unwrap().1, None);
}

#[test]
fn missed_counts_what_unread_counts() {
    let s = Store::in_memory().unwrap();
    for (i, kind) in [
        LineKind::Privmsg,
        LineKind::Notice,
        LineKind::Action,
        LineKind::Join,
        LineKind::Topic,
        LineKind::Server,
    ]
    .into_iter()
    .enumerate()
    {
        for own in [false, true] {
            let mut l = line("#a", "x", 1000 * (1 + i as u64), None);
            l.kind = kind.clone();
            l.own = own;
            l.highlight = i > 1;
            s.insert("net", &l).unwrap();
        }
    }
    assert_eq!(s.missed("net", "#A", None).unwrap(), (3, 1));
    assert_eq!(s.unread_count("net", "#a").unwrap(), 3);
    // The message at the time itself has been seen.
    assert_eq!(s.missed("net", "#a", Some(at(1000))).unwrap(), (2, 1));
    s.set_read_marker("net", "#a", at(1000)).unwrap();
    assert_eq!(s.unread_count("net", "#a").unwrap(), 2);
    assert_eq!(s.missed("net", "#a", Some(at(3000))).unwrap(), (0, 0));
}

#[test]
fn networks_are_found_by_anything_kept_about_them() {
    let s = Store::in_memory().unwrap();
    assert!(s.networks().unwrap().is_empty());
    for n in ["b", "a", "c"] {
        s.insert(n, &line("#a", "x", 1, None)).unwrap();
        s.insert(n, &line("#b", "x", 1, None)).unwrap();
    }
    s.set_draft("aa", "#a", "x").unwrap();
    s.set_draft("a", "#a", "x").unwrap();
    assert_eq!(s.networks().unwrap(), ["a", "aa", "b", "c"]);
}

#[test]
fn deleted_conversations_are_gone_from_the_files() {
    let dir = Dir::new();
    let s = Store::open(dir.log()).unwrap();
    fill(&s, "net", "#Secret", "xylophone");
    fill(&s, "net", "#kept", "marimba");
    fill(&s, "gone", "#a", "glockenspiel");
    // Enough for several segments of the search index and pages of the file.
    for i in 0..3000u64 {
        let text = format!("xylophone number{i} of many words");
        s.insert("net", &line("#secret", &text, 3000 + i, None))
            .unwrap();
        s.insert(
            "net",
            &line("#kept", &format!("marimba {i}"), 3000 + i, None),
        )
        .unwrap();
    }
    assert!(dir.holds("xylophone") && dir.holds("glockenspiel"));

    assert_eq!(s.delete_buffer("net", "#SECRET").unwrap(), gone(3002));
    assert_eq!(kept(&s, "net", "#secret"), 0);
    assert_eq!(kept(&s, "net", "#kept"), 7);
    assert!(!dir.holds("xylophone"));
    assert!(!dir.holds("secret"));
    assert!(s.search("xylophone", None, None, 9).unwrap().is_empty());

    assert_eq!(s.delete_network("gone").unwrap(), gone(2));
    assert_eq!(s.networks().unwrap(), ["net"]);
    assert!(!dir.holds("glockenspiel"));

    // An index emptied before keeps no marks of what is deleted next.
    assert_eq!(s.delete_network("net").unwrap(), gone(3002));
    for word in ["bassoon", "piccolo"] {
        fill(&s, "net", "#a", word);
        assert_eq!(s.delete_network("net").unwrap(), gone(2));
        assert!(!dir.holds(word));
    }
    check(&dir.log());
}

#[test]
fn a_deletion_that_fails_half_way_deletes_nothing() {
    let dir = Dir::new();
    let s = Store::open(dir.log()).unwrap();
    fill(&s, "net", "#a", "xylophone");
    // The last table looked at refuses.
    let other = Connection::open(dir.log()).unwrap();
    let refuse = "CREATE TRIGGER no BEFORE DELETE ON drafts BEGIN SELECT RAISE(ABORT, 'no'); END";
    other.execute_batch(refuse).unwrap();
    assert!(s.delete_buffer("net", "#a").is_err());
    assert!(s.delete_network("net").is_err());
    assert_eq!(kept(&s, "net", "#a"), 7);
    assert_eq!(s.search("xylophone", None, None, 9).unwrap().len(), 2);

    // Somebody still reads the log as it was: deleted, but not out of the file yet.
    other.execute_batch("DROP TRIGGER no; BEGIN").unwrap();
    let n: i64 = other
        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
    let done = s.delete_buffer("net", "#a").unwrap();
    assert_eq!((done.messages, done.erased), (2, false));
    assert_eq!(kept(&s, "net", "#a"), 0);
    assert!(s.search("xylophone", None, None, 9).unwrap().is_empty());
    other.execute_batch("COMMIT").unwrap();
    s.compact().unwrap();
    assert!(!dir.holds("xylophone"));
    drop(other);
    check(&dir.log());
}

#[test]
fn renaming_a_network_takes_everything_along_and_never_mixes_two() {
    let s = Store::in_memory().unwrap();
    fill(&s, "libera", "#a", "hello");
    s.rename_network("libera", "Libera").unwrap();
    assert_eq!(s.networks().unwrap(), ["Libera"]);
    assert_eq!(kept(&s, "Libera", "#a"), 7);
    assert_eq!(s.search("hello", Some("Libera"), None, 9).unwrap().len(), 2);
    s.rename_network("Libera", "Libera").unwrap();

    // A draft is enough to be in the way, though it is the last table looked at.
    s.set_draft("other", "#a", "x").unwrap();
    let e = s.rename_network("Libera", "other").unwrap_err();
    assert_eq!(e.to_string(), "the log already has a network named other");
    assert_eq!(kept(&s, "Libera", "#a"), 7);
    assert_eq!(kept(&s, "other", "#a"), 1);
}

#[test]
fn limits_take_the_oldest_lines_and_their_reactions() {
    let s = Store::in_memory().unwrap();
    let day = Duration::from_secs(24 * 3600);
    let now = SystemTime::now();
    let log = |network: &str, buffer: &str, days: u32| {
        let id = format!("{buffer}-{days}");
        let mut l = line(buffer, "0123456789", 0, Some(&id));
        l.time = now - days * day;
        s.insert(network, &l).unwrap();
        s.add_reaction(network, buffer, &id, "amy", "+").unwrap();
    };
    // Logged newest first, over two conversations.
    for days in 0..10 {
        log("net", if days % 2 == 0 { "#a" } else { "#b" }, days);
        log("other", "#a", days);
    }
    // For a line that has not been fetched yet.
    s.add_reaction("net", "#a", "unknown", "amy", "+").unwrap();
    let days = |network: &str| -> Vec<u64> {
        let mut v = Vec::new();
        for b in ["#a", "#b"] {
            for l in s.page(network, b, None, 99).unwrap() {
                v.push((now.duration_since(l.time).unwrap().as_secs() + 60) / day.as_secs());
                let id = l.msgid.unwrap();
                assert_eq!(s.reactions(network, b, &[&id]).unwrap().len(), 1);
            }
        }
        v.sort();
        v
    };

    assert_eq!(s.prune("net", &Limit::default()).unwrap(), 0);
    let by_age = Limit {
        max_age: Some(day * 15 / 2),
        max_bytes: None,
    };
    assert_eq!(s.prune("net", &by_age).unwrap(), 2);
    assert_eq!(days("net"), [0, 1, 2, 3, 4, 5, 6, 7]);
    assert!(s.reactions("net", "#a", &["#a-8"]).unwrap().is_empty());

    let bytes = s.sizes().unwrap()[0].1.bytes;
    let by_size = |max| Limit {
        max_age: Some(day * 100),
        max_bytes: Some(max),
    };
    assert_eq!(s.prune("net", &by_size(bytes)).unwrap(), 0);
    assert_eq!(s.prune("net", &by_size(bytes - 1)).unwrap(), 1);
    assert_eq!(s.prune("net", &by_size(bytes / 2)).unwrap(), 3);
    assert_eq!(days("net"), [0, 1, 2, 3]);
    assert!(s.sizes().unwrap()[0].1.bytes <= bytes / 2);
    assert!(s.reactions("net", "#b", &["#b-5"]).unwrap().is_empty());

    assert_eq!(s.prune("net", &by_size(0)).unwrap(), 4);
    assert_eq!(s.reactions("net", "#a", &["unknown"]).unwrap().len(), 1);
    assert_eq!(days("other").len(), 10);
}

#[test]
fn sizes_are_told_and_compacting_gives_space_back() {
    let dir = Dir::new();
    let s = Store::open(dir.log()).unwrap();
    for i in 0..5000u64 {
        let text = format!("a line of ordinary length, number {i}");
        s.insert("big", &line("#a", &text, 1000 + i, Some(&format!("id{i}"))))
            .unwrap();
    }
    s.insert("small", &line("#a", "x", 7, None)).unwrap();
    let sizes = s.sizes().unwrap();
    let names: Vec<_> = sizes.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["big", "small"]);
    let big = &sizes[0].1;
    assert_eq!(big.messages, 5000);
    assert_eq!((big.oldest, big.newest), (Some(at(1000)), Some(at(5999))));

    s.compact().unwrap();
    let full = s.file_bytes().unwrap();
    assert_eq!(full, std::fs::metadata(dir.log()).unwrap().len());
    println!("{} estimated, {full} in the file", big.bytes);
    assert!(big.bytes > full / 2 && big.bytes < full * 2);

    let limit = Limit {
        max_bytes: Some(0),
        ..Limit::default()
    };
    s.prune("big", &limit).unwrap();
    s.compact().unwrap();
    assert!(s.file_bytes().unwrap() < full / 4);
    assert!(!dir.holds("ordinary"));
    assert!(Store::in_memory().unwrap().file_bytes().unwrap() > 0);
}

fn export(s: &Store, network: Option<&str>, buffer: Option<&str>, f: Format) -> (u64, String) {
    let mut out = Vec::new();
    let n = s.export(network, buffer, f, &mut out).unwrap();
    (n, String::from_utf8(out).unwrap())
}

#[test]
fn text_export_reads_as_a_conversation() {
    let s = Store::in_memory().unwrap();
    let reason = Some("bye".to_string());
    let target = "eve".to_string();
    // 2026-11-10T13:45:07.123Z and on, logged in the wrong order.
    let start = 1_794_318_307_123;
    for (i, (kind, text)) in [
        (LineKind::Privmsg, "a \x02bold\x02\nword"),
        (LineKind::Action, "waves"),
        (LineKind::Notice, "psst"),
        (LineKind::Join, ""),
        (LineKind::Kick { target, reason }, ""),
        (LineKind::Quit { reason: None }, ""),
        (LineKind::Nick { new: "rob".into() }, ""),
        (LineKind::Topic, "news"),
    ]
    .into_iter()
    .enumerate()
    .rev()
    {
        let mut l = line("#Rust", text, start + 1000 * i as u64, None);
        l.kind = kind;
        s.insert("net", &l).unwrap();
    }
    s.insert("net", &line("amy", "hi", 0, None)).unwrap();
    s.insert("zed", &line("amy", "ho", 0, None)).unwrap();
    let rust = "\
=== net / #rust ===
2026-11-10 13:45:07Z <bob> a bold word
2026-11-10 13:45:08Z * bob waves
2026-11-10 13:45:09Z -bob- psst
2026-11-10 13:45:10Z --> bob joined
2026-11-10 13:45:11Z <-- eve was kicked by bob (bye)
2026-11-10 13:45:12Z <-- bob quit
2026-11-10 13:45:13Z --- bob is now rob
2026-11-10 13:45:14Z --- bob set the topic: news
";
    let amy = "\n=== net / amy ===\n1970-01-01 00:00:00Z <bob> hi\n";
    let zed = "\n=== zed / amy ===\n1970-01-01 00:00:00Z <bob> ho\n";
    assert_eq!(
        export(&s, None, None, Format::Text),
        (10, [rust, amy, zed].concat())
    );
    assert_eq!(
        export(&s, Some("net"), None, Format::Text),
        (9, [rust, amy].concat())
    );
    assert_eq!(
        export(&s, Some("net"), Some("#RUST"), Format::Text),
        (8, rust.into())
    );
    assert_eq!(export(&s, None, Some("amy"), Format::Text).0, 2);
}

#[test]
fn json_export_is_valid_whatever_was_sent() {
    // SQLite reads it back, as a parser that is not ours.
    let conn = Connection::open_in_memory().unwrap();
    let get = |json: &str, path: &str| -> Option<String> {
        conn.query_row(
            "SELECT CAST(json_extract(?1, ?2) AS TEXT)",
            [json, path],
            |r| r.get(0),
        )
        .unwrap()
    };
    let valid = |json: &str| -> bool {
        conn.query_row("SELECT json_valid(?1)", [json], |r| r.get(0))
            .unwrap()
    };

    let s = Store::in_memory().unwrap();
    let (n, empty) = export(&s, None, None, Format::Json);
    assert!(n == 0 && valid(&empty), "{empty}");

    let mut nasty: String = (1..0x20u8).map(char::from).collect();
    nasty.push_str("\"quoted\" back\\slash \\u0041 </script> \u{7f} \u{2028} é 👍");
    let mut l = line("#a", &nasty, 1_794_318_307_123, Some("i\"d"));
    l.own = true;
    l.reply_to = Some("m0".into());
    s.insert("n\\et", &l).unwrap();
    s.add_reaction("n\\et", "#a", "i\"d", "amy", "👍").unwrap();
    s.add_reaction("n\\et", "#a", "i\"d", "z\"ed", "🎉")
        .unwrap();
    let mut kick = line("#a", "", 1_794_318_308_000, None);
    kick.kind = LineKind::Kick {
        target: "eve".into(),
        reason: Some("spam bot".into()),
    };
    kick.sender = None;
    s.insert("n\\et", &kick).unwrap();

    let (n, json) = export(&s, None, None, Format::Json);
    assert!(n == 2 && valid(&json), "{json}");
    for (path, value) in [
        ("$[0].network", Some("n\\et")),
        ("$[0].buffer", Some("#a")),
        ("$[0].time", Some("2026-11-10T13:45:07.123Z")),
        ("$[0].sender", Some("bob")),
        ("$[0].kind", Some("privmsg")),
        ("$[0].text", Some(nasty.as_str())),
        ("$[0].msgid", Some("i\"d")),
        ("$[0].own", Some("1")),
        ("$[0].reply_to", Some("m0")),
        ("$[0].reactions[0].emoji", Some("👍")),
        ("$[0].reactions[1].nick", Some("z\"ed")),
        ("$[1].kind", Some("kick")),
        ("$[1].target", Some("eve")),
        ("$[1].reason", Some("spam bot")),
        ("$[1].sender", None),
        ("$[1].msgid", None),
        ("$[1].own", Some("0")),
        ("$[1].reactions", Some("[]")),
        ("$[2]", None),
    ] {
        assert_eq!(get(&json, path).as_deref(), value, "{path}");
    }
}

#[test]
fn a_failing_writer_is_reported() {
    struct Full;
    impl std::io::Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the disk is full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let s = Store::in_memory().unwrap();
    s.insert("net", &line("#a", "x", 1, None)).unwrap();
    for f in [Format::Text, Format::Json] {
        let e = s.export(None, None, f, &mut Full).unwrap_err();
        assert_eq!(e.to_string(), "the disk is full");
    }
}

#[test]
fn a_log_from_a_newer_version_is_used_as_it_is() {
    let dir = Dir::new();
    drop(Store::open(dir.log()).unwrap());
    let newer = SCHEMA_VERSION + 5;
    {
        let conn = Connection::open(dir.log()).unwrap();
        conn.execute_batch(
            "ALTER TABLE messages ADD COLUMN later TEXT; CREATE TABLE later (x);
             DROP INDEX gaps_buffer;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", newer).unwrap();
    }
    let s = Store::open(dir.log()).unwrap();
    assert_eq!(s.schema_version().unwrap(), newer);
    fill(&s, "net", "#a", "bassoon");
    fill(&s, "net", "#b", "marimba");
    assert_eq!(kept(&s, "net", "#a"), 7);
    s.delete_buffer("net", "#a").unwrap();
    assert!(!dir.holds("bassoon"));
    drop(s);
    // Not migrated: what the newer version took away has not come back.
    let conn = Connection::open(dir.log()).unwrap();
    let back = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE name = 'gaps_buffer'")
        .unwrap()
        .exists([])
        .unwrap();
    assert!(!back);
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, newer);
}

#[test]
fn two_programs_can_open_a_new_log_at_once() {
    let dir = Dir::new();
    // The journal mode is set outside of a transaction and cannot be waited for.
    Connection::open(dir.log())
        .unwrap()
        .execute_batch("PRAGMA journal_mode = WAL")
        .unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let s = Store::open(dir.log()).unwrap();
                assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
            });
        }
    });
}

#[test]
fn a_line_and_the_message_it_completes_change_places_at_once() {
    let dir = Dir::new();
    let s = Store::open(dir.log()).unwrap();
    let add = |text: &str| {
        let unsent = Unsent {
            id: 0,
            target: "#a".into(),
            text: text.into(),
            action: false,
            reply_to: None,
            time: at(1),
            held: true,
            in_doubt: true,
        };
        s.add_unsent("net", &unsent).unwrap()
    };
    let kept = || -> Vec<String> {
        let rows = s.unsent("net").unwrap();
        rows.into_iter().map(|u| u.text).collect()
    };
    let logged = || s.page("net", "#a", None, 10).unwrap().len();
    let (one, two, three) = (add("one"), add("two"), add("three"));

    let l = line("#a", "two", 5, Some("x"));
    assert!(s.insert_sent("net", &l, &[one, two]).unwrap().is_some());
    assert_eq!((kept(), logged()), (vec!["three".to_string()], 1));

    // Neither happens when one of them cannot.
    let db = Connection::open(dir.log()).unwrap();
    for (what, table) in [("INSERT", "messages"), ("DELETE", "unsent")] {
        db.execute_batch(&format!(
            "CREATE TRIGGER no BEFORE {what} ON {table} BEGIN SELECT raise(ABORT, 'no'); END;"
        ))
        .unwrap();
        let l = line("#a", "three", 6, Some("y"));
        assert!(s.insert_sent("net", &l, &[three]).is_err());
        assert_eq!((kept(), logged()), (vec!["three".to_string()], 1));
        db.execute_batch("DROP TRIGGER no").unwrap();
    }

    // A line that is there already settles the message as well.
    let l = line("#a", "two", 5, Some("x"));
    assert!(s.insert_sent("net", &l, &[three]).unwrap().is_none());
    assert_eq!((kept(), logged()), (Vec::new(), 1));
}
