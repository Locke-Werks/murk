//! Paging back reaches every logged line exactly once, whatever the clocks said and
//! whatever arrives meanwhile.

use murk_client::{App, Network};
use murk_config::Config;
use murk_core::{ConnState, Engine, Event, Line, LineKind};
use murk_store::Store;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOUR: u64 = 3_600_000;
/// 2026-03-01, in milliseconds.
const BASE: u64 = 1_772_323_200_000;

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
    app
}

fn at(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn line(n: u64, ms: u64, msgid: bool, history: bool) -> Line {
    Line {
        network: 1,
        buffer: Some("#a".into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: format!("m{n}"),
        time: at(ms),
        msgid: msgid.then(|| format!("id{n}")),
        own: false,
        highlight: false,
        history,
        reply_to: None,
    }
}

/// Often the same time as another line, sometimes a clock that is far off.
fn some_time(d: &mut Dice, now: u64) -> u64 {
    match d.roll(12) {
        0 => BASE - 5000 * HOUR,
        1 => BASE + 90_000 * HOUR,
        2 | 3 => now.saturating_sub(d.roll(2 * HOUR)),
        _ => now / 1000 * 1000,
    }
}

fn shown(app: &App, i: usize) -> Vec<String> {
    let lines = &app.buffers[i].lines;
    lines
        .iter()
        .filter(|l| l.sender.is_some())
        .map(|l| l.text.clone())
        .collect()
}

fn logged(app: &App) -> Vec<String> {
    let store = app.store.as_ref().unwrap();
    let all = store.page("Test", "#a", None, 1_000_000).unwrap();
    all.into_iter().map(|l| l.text).collect()
}

fn page_to_the_start(app: &mut App, i: usize) {
    for _ in 0..100_000 {
        if app.buffers[i].history_exhausted {
            return;
        }
        app.load_older_in(i);
    }
    panic!("paging does not end");
}

fn assert_each_once(app: &App, i: usize, what: &str) {
    let mut count: HashMap<String, i32> = HashMap::new();
    for t in logged(app) {
        *count.entry(t).or_default() += 1;
    }
    for t in shown(app, i) {
        *count.entry(t).or_default() -= 1;
    }
    let wrong: Vec<_> = count.into_iter().filter(|(_, n)| *n != 0).collect();
    assert!(
        wrong.is_empty(),
        "{what}: missing (1) or repeated (-1): {wrong:?}"
    );
}

#[test]
fn paging_reaches_every_line_once_in_a_random_log() {
    for seed in 1..=60u64 {
        let mut d = Dice::new(seed);
        let store = Store::in_memory().unwrap();
        let (mut n, mut now) = (0, BASE);
        for _ in 0..d.roll(400) {
            n += 1;
            now += d.roll(3000);
            let t = some_time(&mut d, now);
            let l = line(n, t, d.roll(2) == 0, false);
            store.insert("Test", &l).unwrap();
        }
        let before = n;
        let mut app = app(store, 1 + d.roll(25) as u32);
        let i = app.buffer_index(1, Some("#a"));

        // Somebody scrolls while others talk and the server replays things.
        for _ in 0..d.roll(120) {
            match d.roll(6) {
                0..3 => app.load_older_in(i),
                3 | 4 => {
                    n += 1;
                    now += d.roll(3000);
                    let t = some_time(&mut d, now);
                    let l = line(n, t, d.roll(2) == 0, false);
                    app.handle_event(Event::Line(l));
                }
                _ => {
                    n += 1;
                    let t = BASE - HOUR + d.roll(now + 2 * HOUR - BASE);
                    let l = line(n, t, d.roll(2) == 0, true);
                    app.handle_event(Event::Line(l.clone()));
                    app.handle_event(Event::Line(l));
                }
            }
        }
        page_to_the_start(&mut app, i);
        assert_each_once(&app, i, &format!("seed {seed}"));
        assert_eq!(logged(&app).len(), n as usize);

        // The next start shows the same lines, in the order of the log.
        let page = 1 + d.roll(25) as u32;
        let mut again = self::app(app.store.take().unwrap(), page);
        let i = again.buffer_index(1, Some("#a"));
        page_to_the_start(&mut again, i);
        assert_eq!(shown(&again, i), logged(&again), "seed {seed}, {before}");
        assert!(again.buffers[i].lines.iter().is_sorted_by_key(|l| l.time));
    }
}

/// Without wrong clocks, replayed lines stand where a restart puts them too.
#[test]
fn replayed_lines_stand_where_a_restart_puts_them() {
    for seed in 1..=30u64 {
        let mut d = Dice::new(seed);
        let mut app = app(Store::in_memory().unwrap(), 1 + d.roll(9) as u32);
        let i = app.buffer_index(1, Some("#a"));
        let mut now = BASE;
        for n in 0..150 {
            now += 1 + d.roll(3000);
            let (t, history) = match d.roll(3) {
                0 => (BASE - HOUR + d.roll(now + HOUR - BASE), true),
                _ => (now, false),
            };
            app.handle_event(Event::Line(line(n, t, true, history)));
        }
        page_to_the_start(&mut app, i);
        assert_eq!(shown(&app, i), logged(&app), "seed {seed}");
    }
}

/// More than a conversation keeps in memory: what falls out at the top is paged in
/// again, and only that.
#[test]
fn lines_dropped_from_memory_come_back_once() {
    let store = Store::in_memory().unwrap();
    for n in 0..300 {
        store
            .insert("Test", &line(n, BASE + n, true, false))
            .unwrap();
    }
    let mut app = app(store, 100);
    let i = app.buffer_index(1, Some("#a"));
    app.load_older_in(i);
    for n in 300..5600 {
        // Now and then somebody's clock is years ahead or behind.
        let t = match n % 97 {
            0 => BASE + 90_000 * HOUR + n,
            1 => BASE - 90_000 * HOUR + n,
            _ => BASE + n,
        };
        app.handle_event(Event::Line(line(n, t, true, false)));
    }
    assert_eq!(app.buffers[i].lines.len(), 5000);
    page_to_the_start(&mut app, i);
    assert_each_once(&app, i, "after the cap");
    assert_eq!(app.buffers[i].lines.len(), 5600);
}

#[test]
fn clearing_the_view_leaves_the_log_to_page_through() {
    let store = Store::in_memory().unwrap();
    for n in 0..30 {
        store
            .insert("Test", &line(n, BASE + n, true, false))
            .unwrap();
    }
    let mut app = app(store, 7);
    let i = app.buffer_index(1, Some("#a"));
    app.switch(i);
    app.submit_to(i, "/clear");
    assert!(app.buffers[i].lines.is_empty());
    app.handle_event(Event::Line(line(30, BASE + 30, true, false)));
    page_to_the_start(&mut app, i);
    assert_eq!(shown(&app, i), logged(&app));
}

/// The answer to a question from before the view was cleared.
#[test]
fn a_replay_after_clearing_waits_for_its_page() {
    let store = Store::in_memory().unwrap();
    for n in 0..5 {
        store
            .insert("Test", &line(n, BASE + n, true, false))
            .unwrap();
    }
    let mut app = app(store, 10);
    let i = app.buffer_index(1, Some("#a"));
    app.switch(i);
    app.submit_to(i, "/clear");
    app.handle_event(Event::Line(line(100, BASE - HOUR, true, true)));
    page_to_the_start(&mut app, i);
    assert_eq!(shown(&app, i), ["m100", "m0", "m1", "m2", "m3", "m4"]);
}

/// The line that fell out at the top was dated years ahead. What was missed while
/// offline is still shown, below what came before it.
#[test]
fn a_dropped_line_with_a_wrong_clock_hides_nothing() {
    let mut app = app(Store::in_memory().unwrap(), 100);
    let i = app.buffer_index(1, Some("#a"));
    app.handle_event(Event::Line(line(0, BASE + 90_000 * HOUR, true, false)));
    for n in 1..=5000 {
        app.handle_event(Event::Line(line(n, BASE + n, true, false)));
    }
    app.handle_event(Event::Line(line(5001, BASE + 5001, true, true)));
    assert_eq!(shown(&app, i).last().unwrap(), "m5001");
    page_to_the_start(&mut app, i);
    assert_each_once(&app, i, "after a wrong clock");
}

#[test]
fn replays_are_shown_once_without_a_log() {
    let mut app = app(Store::in_memory().unwrap(), 10);
    app.store = None;
    for (n, ms, msgid) in [(3, 30, true), (1, 10, true), (2, 20, false)] {
        for history in [n != 3, true] {
            app.handle_event(Event::Line(line(n, BASE + ms, msgid, history)));
        }
    }
    let i = app.find(1, Some("#a")).unwrap();
    assert_eq!(shown(&app, i), ["m1", "m2", "m3"]);
}

/// Neither a clock that is years ahead nor old messages move the read mark away
/// from the newest message.
#[test]
fn the_read_mark_is_the_newest_message() {
    let mut app = app(Store::in_memory().unwrap(), 10);
    // Something else is on screen.
    app.active = app.buffer_index(1, None);
    let i = app.buffer_index(1, Some("#a"));
    for (n, t, history) in [
        (1, BASE + 10, false),
        (2, BASE + 90_000 * HOUR, false),
        (3, BASE - HOUR, false),
        (4, BASE - 2 * HOUR, true),
    ] {
        app.handle_event(Event::Line(line(n, t, true, history)));
    }
    assert_eq!(app.buffers[i].unread, 3, "the replayed one is no news");
    app.mark_read_at(i);
    assert_eq!(app.buffers[i].read_marker, Some(at(BASE + 10)));
}

#[test]
fn the_read_mark_stays_sane_with_nothing_to_go_by() {
    let mut app = app(Store::in_memory().unwrap(), 10);
    app.active = app.buffer_index(1, None);
    let i = app.buffer_index(1, Some("#a"));
    // Only a line from the future: read up to now, not up to then.
    app.handle_event(Event::Line(line(1, BASE + 90_000 * HOUR, true, false)));
    app.mark_read_at(i);
    let mark = app.buffers[i].read_marker;
    assert!(mark.is_some() && mark <= Some(SystemTime::now()));
    // Nothing shown is no reason to forget it.
    app.switch(i);
    app.submit_to(i, "/clear");
    app.mark_read_at(i);
    assert_eq!(app.buffers[i].read_marker, mark);
}
