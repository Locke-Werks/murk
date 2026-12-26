//! Places in a conversation, copying, marks, totals and the log around a message.

use murk_client::app::NotifyLevel;
use murk_client::{App, Network};
use murk_core::{ConnState, Engine, Event, Line, LineKind};
use murk_shared::{list, log, rows, text};
use murk_store::{Position, Store};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BASE: u64 = 1_772_323_200;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn line(buffer: &str, who: &str, text: &str, n: u64) -> Line {
    Line {
        network: 1,
        buffer: Some(buffer.into()),
        kind: LineKind::Privmsg,
        sender: Some(who.into()),
        sender_host: None,
        text: text.into(),
        time: at(BASE + n),
        msgid: Some(format!("id{n}")),
        own: who == "murk",
        highlight: false,
        history: false,
        reply_to: None,
    }
}

fn app(lines: Vec<Line>) -> App {
    let mut app = App::bare(Engine::new(), None, Default::default());
    let net = Network {
        name: "Test".into(),
        state: ConnState::Connected,
        nick: "murk".into(),
        detail: None,
    };
    app.networks.insert(1, net);
    app.buffer_index(1, None);
    for l in lines {
        app.handle_event(Event::Line(l));
    }
    app
}

#[test]
fn places_in_a_conversation() {
    let join = Line {
        kind: LineKind::Join,
        ..line("#a", "zed", "", 3)
    };
    let app = app(vec![
        line("#a", "amy", "one", 1),
        line("#a", "murk", "two", 2),
        join,
        line("#a", "bob", "three", 4),
    ]);
    let b = &app.buffers[1];
    assert_eq!(rows::position_of(b, "id4"), Some(3));
    assert_eq!(rows::position_of(b, "id9"), None);
    let serials: Vec<u64> = b.serials().unwrap().collect();
    let new: Vec<usize> = serials.iter().map(|s| rows::new_since(b, *s)).collect();
    // Neither our own message nor the join is something new to read.
    assert_eq!(new, [1, 1, 1, 0]);
    assert_eq!(rows::new_since(b, u64::MAX), 2);
}

#[test]
fn copied_like_on_the_desktop() {
    let kind = |kind, l| Line { kind, ..l };
    let app = app(vec![
        line("#a", "amy", "a *b* http://x.org", 1),
        kind(LineKind::Action, line("#a", "bob", "waves", 2)),
        kind(LineKind::Join, line("#a", "zed", "", 3)),
        kind(LineKind::Topic, line("#a", "zed", "new \x02topic", 4)),
        kind(LineKind::Error, line("#a", "zed", "no", 5)),
    ]);
    let b = &app.buffers[1];
    let t = rows::row(b, 0, "").time;
    assert_eq!(rows::copy_text(b, [0]), "a b http://x.org");
    assert_eq!(
        rows::copy_text(b, 0..99),
        format!("[{t}] <amy> a b http://x.org\n[{t}] <bob> \u{2022} bob waves\nnew topic\n{t}  no")
    );
    assert_eq!(rows::copy_text(b, [2]), "");
    assert_eq!(rows::event_text(&b.lines[2]), "zed joined");
    assert_eq!(rows::snippet(&"\x02x".repeat(200)).chars().count(), 141);
}

#[test]
fn confetti_for_good_news_only() {
    let texts = [
        ("Congrats!", true),
        ("a PARTY.", true),
        ("\u{1f389}", true),
        ("third-party", true),
        ("partying", false),
        ("my_party", false),
        ("uncongratulated", false),
        ("hello", false),
    ];
    let lines = texts
        .iter()
        .zip(1..)
        .map(|((t, _), n)| line("#a", "amy", t, n));
    let app = app(lines.collect());
    for (i, (t, want)) in texts.iter().enumerate() {
        let mut row = rows::row(&app.buffers[1], i, "murk");
        assert_eq!(rows::celebrates(&row), *want, "{t}");
        row.history = true;
        assert!(!rows::celebrates(&row));
    }
}

#[test]
fn marks_are_what_makes_a_mention() {
    let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let marked = |t: &str, w: &[&str]| -> Vec<String> {
        let found = text::marks(t, &words(w)).into_iter();
        found.map(|r| t[r].to_string()).collect()
    };
    assert_eq!(
        marked("Murk, murks murk_ MURK", &["murk"]),
        ["Murk", "MURK"]
    );
    assert_eq!(marked("a party, art!", &["art"]), ["art"]);
    // Lower case is a byte longer or shorter than what is marked.
    assert_eq!(
        marked("\u{130}x \u{1e9e} \u{c4}RGER", &["\u{e4}rger"]),
        ["\u{c4}RGER"]
    );
    assert_eq!(marked("\u{1e9e} b", &["\u{df}"]), ["\u{1e9e}"]);
    // Overlapping words are one mark.
    assert_eq!(
        marked("ice cream now", &["ice cream", "cream now"]),
        ["ice cream now"]
    );
    assert!(marked("none", &["", "x"]).is_empty());

    let mut app = app(vec![line("#a", "amy", "hi", 1)]);
    app.config.ui.highlights = words(&["coffee", ""]);
    assert_eq!(text::mention_words(&app, 1), ["murk", "coffee"]);
}

#[test]
fn activity_in_words() {
    let quiet_for = |bins: usize| {
        let mut p = [0; 12];
        p[11 - bins] = 8;
        list::activity(&p)
    };
    assert_eq!(quiet_for(0), "busy now");
    assert_eq!(quiet_for(1), "busy now");
    assert_eq!(quiet_for(2), "quiet for five minutes");
    assert_eq!(quiet_for(4), "quiet for ten minutes");
    assert_eq!(quiet_for(8), "quiet for twenty minutes");
    assert_eq!(list::activity(&[]), "");
    assert_eq!(
        list::activity(&[0, 0, 0, 0, 0, 0, 0, 8, 6, 5, 3, 2]),
        "slowing down"
    );
    assert_eq!(
        list::activity(&[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 2]),
        "a few messages"
    );

    // Three messages in one bin are busy, as documented, and two are not.
    let now = SystemTime::now() - Duration::from_secs(5);
    let recent = |n: u64| {
        let l = (0..n).map(|i| Line {
            time: now,
            ..line("#a", "amy", "x", i)
        });
        list::activity(&list::pulse(&l.collect()))
    };
    assert_eq!((recent(3), recent(2)), ("busy now", "a few messages"));
}

#[test]
fn totals_leave_muted_conversations_out() {
    let hit = |b, n| Line {
        highlight: true,
        ..line(b, "amy", "murk!", n)
    };
    let mut app = app(vec![
        hit("#a", 1),
        line("#a", "amy", "x", 2),
        line("#b", "amy", "x", 3),
        hit("#c", 4),
        hit("#c", 5),
    ]);
    let want = |unread, mentions, highlighted| list::Totals {
        unread,
        mentions,
        for_us: mentions,
        highlighted,
    };
    assert_eq!(list::totals(&app), want(5, 3, 2));
    let c = app.find(1, Some("#c")).unwrap();
    app.set_notify_level(c, NotifyLevel::Mentions);
    assert_eq!(list::totals(&app), want(3, 1, 1));
    // A mention still counts in the conversation, but not in the total.
    app.handle_event(Event::Line(hit("#c", 6)));
    assert_eq!(app.buffers[c].unread, 1);
    assert_eq!(list::totals(&app), want(3, 1, 1));
}

#[test]
fn the_log_around_a_line() {
    let store = Store::in_memory().unwrap();
    // Uneven times, some of them the same, and logged out of order.
    let times: Vec<u64> = (0..120).map(|n| (n * 7919 % 120) / 5 * 977).collect();
    for (n, t) in times.iter().enumerate() {
        let l = Line {
            time: at(BASE + t),
            ..line("#a", "amy", &format!("m{n}"), n as u64)
        };
        store.insert("Test", &l).unwrap();
        store
            .insert(
                "Test",
                &Line {
                    buffer: Some("#b".into()),
                    ..l
                },
            )
            .unwrap();
    }
    let all = store.page_before("Test", "#a", None, 1000).unwrap();
    assert_eq!(all.len(), 120);
    for (i, s) in all.iter().enumerate() {
        for (before, after) in [(0, 0), (3, 4), (0, 1), (200, 200)] {
            let place = Position::new(s.time, s.id);
            let got = log::around(&store, "Test", "#A", place, before, after).unwrap();
            let from = i.saturating_sub(before as usize);
            let to = (i + 1 + after as usize).min(all.len());
            assert_eq!(got, all[from..to], "{i}: {before}, {after}");
        }
    }
    // By time alone.
    let moment = all[60].time;
    let first = all.iter().position(|s| s.time == moment).unwrap();
    let got = log::around(&store, "Test", "#a", Position::new(moment, 0), 2, 2).unwrap();
    assert_eq!(got, all[first - 2..first + 2]);
    assert!(
        log::around(&store, "Test", "#none", Position::new(moment, 0), 2, 2)
            .unwrap()
            .is_empty()
    );

    let mut event = all[0].clone();
    assert_eq!(log::event_text(&event), "");
    event.kind = LineKind::Join;
    assert_eq!(log::event_text(&event), "amy joined");
}
