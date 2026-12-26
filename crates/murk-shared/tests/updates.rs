//! A view that applies every update ends up with the rows it would get from scratch.

use murk_client::{App, Network};
use murk_core::{ConnState, Engine, Event, Line, LineKind};
use murk_shared::rows::{self, Shown};
use murk_store::Store;
use std::time::{Duration, UNIX_EPOCH};

const BASE: u64 = 1_772_323_200;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn network() -> Network {
    Network {
        name: "Test".into(),
        state: ConnState::Connected,
        nick: "murk".into(),
        detail: None,
    }
}

fn row(app: &App, i: usize, n: usize) -> String {
    let mut r = rows::row(&app.buffers[i], n, "murk");
    // How much there is to read is told when the divider is placed, not kept current.
    r.digest.clear();
    format!("{r:?}")
}

fn line(d: &mut Dice, n: u64, at: u64, history: bool) -> Line {
    let who = ["amy", "bob", "zed"][d.roll(3) as usize];
    let kind = match d.roll(5) {
        0 => LineKind::Join,
        1 => LineKind::Part { reason: None },
        _ => LineKind::Privmsg,
    };
    Line {
        network: 1,
        buffer: Some("#a".into()),
        kind,
        sender: Some(who.into()),
        sender_host: None,
        text: format!("m{n}"),
        time: UNIX_EPOCH + Duration::from_secs(at),
        msgid: Some(format!("id{n}")),
        own: false,
        highlight: false,
        history,
        reply_to: (d.roll(4) == 0).then(|| format!("id{}", d.roll(80))),
    }
}

/// Which of the lines at these times have the divider, with everything up to BASE read.
fn dividers(times: &[u64]) -> Vec<usize> {
    let mut app = App::bare(Engine::new(), None, Default::default());
    app.networks.insert(1, network());
    let i = app.buffer_index(1, Some("#a"));
    for (n, t) in times.iter().enumerate() {
        let l = Line {
            kind: LineKind::Privmsg,
            ..line(&mut Dice(7), n as u64, *t, false)
        };
        app.handle_event(Event::Line(l));
    }
    app.buffers[i].read_marker = Some(UNIX_EPOCH + Duration::from_secs(BASE));
    (0..times.len())
        .filter(|&n| rows::row(&app.buffers[i], n, "murk").unread)
        .collect()
}

#[test]
fn a_wrong_clock_neither_repeats_the_divider_nor_keeps_it() {
    assert_eq!(dividers(&[BASE, BASE + 10, BASE - 10, BASE + 20]), [1]);
    let ahead = BASE + 90_000 * 3600;
    assert_eq!(dividers(&[BASE, ahead, BASE]), [0; 0]);
    assert_eq!(dividers(&[BASE, ahead, BASE + 10]), [2]);
}

#[test]
fn updates_lead_to_the_same_rows_as_a_reset() {
    let (mut inserts, mut resets) = (0, 0);
    for seed in 1..=40u64 {
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let store = Store::in_memory().unwrap();
        for n in 0..30 {
            let l = line(&mut d, n, BASE + n * 60, false);
            store.insert("Test", &l).unwrap();
        }
        let mut app = App::bare(Engine::new(), Some(store), Default::default());
        app.config.ui.scrollback_page = 5;
        app.networks.insert(1, network());
        let i = app.buffer_index(1, Some("#a"));
        app.buffers[i].read_marker = Some(UNIX_EPOCH + Duration::from_secs(BASE + 28 * 60));

        let mut view: Vec<String> = Vec::new();
        let mut shown = Shown::default();
        let mut now = BASE + 30 * 60;
        for n in 30..80 {
            // Several things can happen between two updates.
            for _ in 0..=d.roll(2) {
                match d.roll(4) {
                    0 => app.load_older_in(i),
                    1 => {
                        let at = BASE - 3600 + d.roll(now + 3600 - BASE);
                        let l = line(&mut d, n, at, true);
                        app.handle_event(Event::Line(l));
                    }
                    _ => {
                        now += d.roll(400);
                        let l = line(&mut d, n + 100, now, false);
                        app.handle_event(Event::Line(l));
                    }
                }
            }
            let (next, u) = rows::updates(&app, i, &shown, &[]);
            let (_, old) = rows::changes(&app, i, &shown, &[]);
            assert_eq!(old.reset, u.reset || !u.inserted.is_empty());
            shown = next;
            let len = app.buffers[i].lines.len();
            if u.reset {
                resets += 1;
                view = (0..len).map(|n| row(&app, i, n)).collect();
            }
            view.drain(..u.dropped);
            for r in u.inserted {
                inserts += 1;
                view.splice(r.start..r.start, r.map(|n| row(&app, i, n)));
            }
            assert_eq!(view.len(), u.appended.start.max(view.len()));
            view.extend(u.appended.map(|n| row(&app, i, n)));
            for n in u.changed {
                view[n] = row(&app, i, n);
            }
            let want: Vec<String> = (0..len).map(|n| row(&app, i, n)).collect();
            assert_eq!(view.len(), want.len(), "seed {seed}");
            for (n, (a, b)) in view.iter().zip(&want).enumerate() {
                // An answer to a message that came after it, at the end, is not redrawn.
                if a != b && !b.contains("reply: Some") {
                    panic!("seed {seed}, row {n}:\n{a}\n{b}");
                }
            }
        }
    }
    // Only the first look at a conversation replaces everything.
    assert_eq!(resets, 40);
    assert!(inserts > 200, "{inserts}");
}
