//! Search results, mentions and the read mark go by the same order as the log: by
//! time, then in the order logged.

use murk_client::{App, Network};
use murk_config::Config;
use murk_core::{ConnState, Engine, Event, Line, LineKind};
use murk_store::{Store, Stored};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOUR: u64 = 3_600_000;
/// 2026-03-01, in milliseconds.
const BASE: u64 = 1_772_323_200_000;
const ALL: u32 = 1_000_000;

/// xorshift: the same numbers for the same seed, everywhere.
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Dice {
        Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    fn roll(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// The server buffer is on screen, so nothing else is read by being shown.
fn app(store: Store, page: u32) -> App {
    let mut config = Config::default();
    config.ui.scrollback_page = page;
    let mut app = App::bare(Engine::new(), Some(store), config);
    let net = Network {
        name: "Test".into(),
        state: ConnState::Connected,
        nick: "murk".into(),
        detail: None,
    };
    app.networks.insert(1, net);
    app.active = app.buffer_index(1, None);
    app
}

fn restart(mut old: App, page: u32) -> App {
    app(old.store.take().unwrap(), page)
}

fn at(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn line(text: &str, ms: u64) -> Line {
    Line {
        network: 1,
        buffer: Some("#a".into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: text.into(),
        time: at(ms),
        msgid: None,
        own: false,
        highlight: false,
        history: false,
        reply_to: None,
    }
}

fn own(text: &str, ms: u64) -> Line {
    Line {
        sender: Some("murk".into()),
        own: true,
        ..line(text, ms)
    }
}

fn join(ms: u64) -> Line {
    Line {
        kind: LineKind::Join,
        ..line("", ms)
    }
}

fn replayed(l: Line) -> Line {
    Line { history: true, ..l }
}

fn say(app: &mut App, l: Line) {
    app.handle_event(Event::Line(l));
}

fn store(app: &App) -> &Store {
    app.store.as_ref().unwrap()
}

fn log(app: &App) -> Vec<Stored> {
    store(app).page("Test", "#a", None, ALL).unwrap()
}

/// What the log says is still to read.
fn to_read(app: &App) -> u64 {
    store(app).unread_count("Test", "#a").unwrap()
}

fn shown(app: &App, i: usize) -> Vec<&str> {
    let lines = &app.buffers[i].lines;
    lines
        .iter()
        .filter(|l| l.sender.is_some())
        .map(|l| l.text.as_str())
        .collect()
}

fn ids<'a>(lines: impl IntoIterator<Item = &'a Stored>) -> Vec<i64> {
    lines.into_iter().map(|s| s.id).collect()
}

/// A log with equal times, late replays, wrong clocks, own messages and mentions.
/// Every text is unique, and every third one has the word to look for.
fn random_log(d: &mut Dice) -> App {
    let mut app = app(Store::in_memory().unwrap(), 1 + d.roll(20) as u32);
    let mut now = BASE;
    for n in 0..20 + d.roll(150) {
        now += d.roll(3000);
        let word = if d.roll(3) == 0 { "needle" } else { "hay" };
        let text = format!("m{n} {word}");
        let l = match d.roll(10) {
            0 => replayed(line(&text, BASE - HOUR + d.roll(now + HOUR - BASE))),
            1 => line(&text, BASE + 90_000 * HOUR),
            2 => line(&text, BASE - 5000 * HOUR),
            3 => own(&text, now + 5000),
            // Whole seconds, so that many are equal.
            _ => line(&text, now / 1000 * 1000),
        };
        let highlight = !l.own && d.roll(4) == 0;
        say(&mut app, Line { highlight, ..l });
    }
    app
}

#[test]
fn results_and_mentions_are_the_log_backwards() {
    for seed in 1..=40 {
        let app = random_log(&mut Dice::new(seed));
        let log = log(&app);
        let hits = store(&app).search("needle", None, None, ALL).unwrap();
        let want = log.iter().rev().filter(|s| s.text.contains("needle"));
        assert_eq!(ids(&hits), ids(want), "seed {seed}");

        let mentions = store(&app).mentions(ALL).unwrap();
        let want = log.iter().rev().filter(|s| s.highlight);
        assert_eq!(ids(&mentions), ids(want), "seed {seed}");

        // A short list has the newest ones, not those logged last.
        let few = store(&app).search("needle", None, None, 3).unwrap();
        assert_eq!(few[..], hits[..hits.len().min(3)], "seed {seed}");
        let few = store(&app).mentions(3).unwrap();
        assert_eq!(few[..], mentions[..mentions.len().min(3)], "seed {seed}");
    }
}

/// Opening a result shows its conversation; paging back from there has to pass it.
#[test]
fn every_result_is_found_once_in_its_conversation() {
    for seed in 1..=25 {
        let mut d = Dice::new(seed);
        let mut live = random_log(&mut d);
        let mut hits = store(&live).search("needle", None, None, ALL).unwrap();
        hits.extend(store(&live).mentions(ALL).unwrap());
        let order: Vec<String> = log(&live).into_iter().map(|s| s.text).collect();
        for restarted in [false, true] {
            if restarted {
                live = restart(live, 1 + d.roll(20) as u32);
            }
            for h in &hits {
                assert!(live.open_stored(&h.network, &h.buffer));
                let i = live.active;
                while !shown(&live, i).contains(&h.text.as_str()) {
                    assert!(!live.buffers[i].history_exhausted, "seed {seed}: {h:?}");
                    live.load_older_in(i);
                }
                let of_hit = |l: &&Line| l.text == h.text;
                let lines = &live.buffers[i].lines;
                assert_eq!(lines.iter().filter(of_hit).count(), 1);
                assert_eq!(lines.iter().find(of_hit).unwrap().time, h.time);
                if restarted {
                    // What is around the result is what was logged around it.
                    assert_eq!(order[order.len() - lines.len()..], shown(&live, i)[..]);
                }
            }
        }
    }
}

#[test]
fn opening_a_result_uses_the_conversation_there_is() {
    let mut app = app(Store::in_memory().unwrap(), 10);
    let named = |text, ms| Line {
        buffer: Some("#Rust".into()),
        ..line(text, ms)
    };
    say(&mut app, line("one", BASE));
    say(&mut app, named("needle", BASE + 1));
    let a = app.find(1, Some("#a")).unwrap();
    app.switch(a);
    say(&mut app, line("two", BASE + 2));

    let hits = store(&app).search("needle", None, None, 9).unwrap();
    let hit = &hits[0];
    let n = app.buffers.len();
    assert!(app.open_stored(&hit.network, &hit.buffer));
    assert_eq!(app.buffers.len(), n);
    let rust = &app.buffers[app.active];
    assert_eq!((rust.name.as_deref(), rust.unread), (Some("#Rust"), 0));
    // Going to a result leaves the conversation before it, which was read.
    assert_eq!(app.buffers[a].read_marker, Some(at(BASE + 2)));

    assert!(app.open_stored("Test", murk_store::SERVER_BUFFER));
    assert_eq!(app.buffers[app.active].name, None);
    assert!(!app.open_stored("Elsewhere", "#a"));
    assert_eq!(app.buffers.len(), n);
}

/// The answer to /search is newer than everything, but nobody said it.
#[test]
fn search_output_is_in_log_order_and_does_not_move_the_read_mark() {
    let mut app = app(Store::in_memory().unwrap(), 10);
    for l in [
        line("needle three", BASE + 30),
        replayed(line("needle one", BASE + 10)),
        line("needle four", BASE + 30),
        replayed(line("needle two", BASE + 20)),
    ] {
        say(&mut app, l);
    }
    let i = app.find(1, Some("#a")).unwrap();
    app.switch(i);
    app.submit_to(i, "/search -here needle");
    let lines = app.buffers[i].lines.iter();
    let told: Vec<&str> = lines
        .filter(|l| l.sender.is_none())
        .filter_map(|l| l.text.split_once("needle ").map(|(_, n)| n))
        .collect();
    assert_eq!(told, ["one", "two", "three", "four"]);
    app.switch(0);
    assert_eq!(app.buffers[i].read_marker, Some(at(BASE + 30)));
}

#[test]
fn what_was_read_stays_read_after_a_restart() {
    for seed in 1..=40 {
        let mut d = Dice::new(seed);
        let mut app = app(Store::in_memory().unwrap(), 1 + d.roll(9) as u32);
        let mut now = BASE;
        for n in 0..60 {
            now += d.roll(3) * 1000;
            let text = format!("m{n}");
            say(
                &mut app,
                match d.roll(5) {
                    0 => replayed(line(&text, BASE - HOUR + d.roll(now + HOUR - BASE))),
                    // Our clock may be ahead of the server's.
                    1 => own(&text, now + 60_000),
                    2 => join(now),
                    _ => line(&text, now),
                },
            );
        }
        let i = app.find(1, Some("#a")).unwrap();
        app.mark_read_at(i);
        assert_eq!(to_read(&app), 0, "seed {seed}");

        // Ours, a join, and something old that was fetched late are no news.
        say(&mut app, own("mine", now + 61_000));
        say(&mut app, join(now + 1));
        say(&mut app, replayed(line("old", BASE - 1)));
        assert_eq!((app.buffers[i].unread, to_read(&app)), (0, 0));
        // Two in the same millisecond, sooner than the time on our own message.
        say(&mut app, line("new", now + 2));
        say(&mut app, line("new too", now + 2));
        assert_eq!((app.buffers[i].unread, to_read(&app)), (2, 2));

        let place = app.buffers[i].read_marker;
        // Our own messages sort last here, so the page must reach past them.
        let mut again = restart(app, 40);
        let i = again.buffer_index(1, Some("#a"));
        assert_eq!(again.buffers[i].read_marker, place, "seed {seed}");
        assert_eq!(to_read(&again), 2, "seed {seed}");
        assert!(!again.buffers[i].history_exhausted);
        again.mark_read_at(i);
        assert_eq!(again.buffers[i].read_marker, Some(at(now + 2)));
        assert_eq!(to_read(&again), 0, "seed {seed}");
    }
}

#[test]
fn a_conversation_without_messages_has_a_read_place() {
    let mut app = app(Store::in_memory().unwrap(), 2);
    for n in 0..5 {
        say(&mut app, join(BASE + n));
    }
    let i = app.find(1, Some("#a")).unwrap();
    assert_eq!(app.buffers[i].unread, 0);
    app.mark_read_at(i);
    assert_eq!(app.buffers[i].read_marker, Some(at(BASE + 4)));

    say(&mut app, line("first", BASE + 5));
    let mut again = restart(app, 2);
    let i = again.buffer_index(1, Some("#a"));
    assert_eq!(again.buffers[i].read_marker, Some(at(BASE + 4)));
    assert_eq!(to_read(&again), 1);
}

/// Joins can fill the page that is loaded at the start.
#[test]
fn the_read_place_does_not_go_back_when_only_joins_are_loaded() {
    let mut app = app(Store::in_memory().unwrap(), 3);
    say(&mut app, line("m", BASE));
    for n in 1..9 {
        say(&mut app, join(BASE + n));
    }
    let i = app.find(1, Some("#a")).unwrap();
    app.mark_read_at(i);
    assert_eq!(app.buffers[i].read_marker, Some(at(BASE)));

    let mut again = restart(app, 3);
    let i = again.buffer_index(1, Some("#a"));
    again.mark_read_at(i);
    assert!(again.buffers[i].read_marker >= Some(at(BASE)));
    say(&mut again, line("next", BASE + 9));
    assert_eq!((again.buffers[i].unread, to_read(&again)), (1, 1));
}
