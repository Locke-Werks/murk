//! What a report holds and who can get it, ignoring with a way back, and covered media.

use murk_client::app::mask_matches;
use murk_client::{App, Network};
use murk_core::{BoxStream, ConnState, Connecting, Endpoint, Engine, Event, Line, LineKind};
use murk_core::{NetworkId, Transport};
use murk_shared::report::{self, Which};
use murk_store::Store;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const BASE: u64 = 1_772_323_200;

fn app(store: Option<Store>) -> App {
    let mut app = App::bare(Engine::new(), store, Default::default());
    app.networks.insert(
        1,
        Network {
            name: "Test".into(),
            state: ConnState::Connected,
            nick: "murk".into(),
            detail: None,
        },
    );
    app
}

fn line(n: u64, buffer: &str, sender: &str, text: &str) -> Line {
    Line {
        network: 1,
        buffer: Some(buffer.into()),
        kind: LineKind::Privmsg,
        sender: Some(sender.into()),
        sender_host: Some(format!("{sender}@{sender}.example")),
        text: text.into(),
        time: UNIX_EPOCH + Duration::from_secs(BASE + n),
        msgid: Some(format!("id{n}")),
        own: sender == "murk",
        highlight: false,
        history: false,
        reply_to: None,
    }
}

fn hear(app: &mut App, l: Line) {
    app.handle_event(Event::Line(l));
}

#[test]
fn a_report_holds_the_message_and_what_was_said_around_it() {
    let mut a = app(None);
    a.config.networks.push(Default::default());
    a.config.networks[0].name = "Test".into();
    a.config.networks[0].host = "irc.example".into();
    for (n, who, text) in [
        (0, "amy", "zero"),
        (1, "amy", "one"),
        (2, "zed", "\x02bad\x02\nBefore it:"),
        (4, "bob", "four"),
        (5, "bob", "five"),
    ] {
        if n == 4 {
            let join = Line {
                kind: LineKind::Join,
                ..line(3, "#a", "eve", "")
            };
            hear(&mut a, join);
        }
        hear(&mut a, line(n, "#a", who, text));
    }
    let i = a.find(1, Some("#a")).unwrap();
    let r = report::report(&a, i, Which::Msgid("id2"), 1).unwrap();
    assert_eq!((&*r.network, &*r.server), ("Test", "irc.example"));
    assert_eq!((&*r.conversation, &*r.reporter), ("#a", "murk"));
    assert_eq!(r.time, "2026-03-01 00:00:02 UTC");
    assert_eq!(r.msgid.as_deref(), Some("id2"));
    assert_eq!(r.mask.as_deref(), Some("zed!zed@zed.example"));
    assert_eq!(r.before.len(), 1);
    assert_eq!(r.before[0].text, "one");
    assert_eq!(r.after.len(), 1, "a join is not a message");
    assert_eq!(r.after[0].text, "four");

    let serial = a.buffers[i].serials().unwrap().nth(2).unwrap();
    assert_eq!(
        report::report(&a, i, Which::Serial(serial), 1).as_ref(),
        Some(&r)
    );
    assert_eq!(report::report(&a, i, Which::Msgid("id3"), 1), None);
    assert_eq!(report::report(&a, i, Which::Msgid("none"), 1), None);

    assert_eq!(
        report::text(&r, " spam "),
        "Reason: spam\n\
         Network: Test (irc.example)\n\
         Conversation: #a\n\
         Reported by: murk\n\
         Sender: zed!zed@zed.example\n\
         Time: 2026-03-01 00:00:02 UTC\n\
         Message id: id2\n\
         Message: bad\n    Before it:\n\
         \nBefore it:\n  [2026-03-01 00:00:01 UTC] <amy> one\n\
         \nAfter it:\n  [2026-03-01 00:00:04 UTC] <bob> four\n"
    );
}

#[test]
fn masks_match_the_person_they_are_for() {
    let sender = "bob!b@home.example";
    let both = report::masks("bob", Some("b@home.example"));
    assert_eq!(both, ["bob!*@*", "*!*@home.example"]);
    assert_eq!(report::masks("bob", Some("home.example")), both);
    assert_eq!(report::masks("bob", None), ["bob!*@*"]);
    assert_eq!(report::masks("bob", Some("")), ["bob!*@*"]);
    assert!(both.iter().all(|m| mask_matches(m, sender)));
    assert!(mask_matches(&both[1], "bobby!x@home.example"));
    assert!(!mask_matches(&both[0], "bobby!b@home.example"));
    assert!(!mask_matches(&both[1], "bob!b@home.example.org"));
    // What the client compares for a message without a host.
    assert!(!mask_matches(&both[0], "bob!") && mask_matches("bob", "bob!"));
}

#[test]
fn ignoring_can_be_taken_back() {
    let mut a = app(None);
    a.config.ignore = vec!["Eve!*@*".into()];
    let bob = report::ignore(&mut a, "bob!*@*");
    let eve = report::ignore(&mut a, "eve!*@*");
    assert_eq!(a.config.ignore, ["Eve!*@*", "bob!*@*"]);
    hear(&mut a, line(0, "#a", "bob", "unheard"));
    assert_eq!(a.find(1, Some("#a")), None);

    report::undo(&mut a, eve);
    report::undo(&mut a, bob);
    assert_eq!(a.config.ignore, ["Eve!*@*"], "was there before");
    hear(&mut a, line(1, "#a", "bob", "heard"));
    assert!(a.find(1, Some("#a")).is_some());
}

#[test]
fn media_from_strangers_is_covered() {
    let mut a = app(None);
    a.config.ui.friends = vec!["Amy".into()];
    for who in ["amy", "bob", "zed"] {
        hear(&mut a, line(0, who, who, "look"));
        hear(&mut a, line(0, "#a", who, "look"));
    }
    hear(&mut a, line(1, "bob", "murk", "hello"));
    let at = |name| a.find(1, name).unwrap();
    let private = |who| report::covered(&a, at(Some(who)), who, false);
    assert!(private("zed"));
    assert!(!private("amy"), "a friend");
    assert!(!private("bob"), "we wrote to them");
    assert!(!report::covered(&a, at(Some("zed")), "murk", true));

    let channel = at(Some("#a"));
    assert!(!report::covered(&a, channel, "zed", false));
    assert!(report::covered(&a, channel, "zed", true));
    for who in ["amy", "bob", "murk"] {
        assert!(!report::covered(&a, channel, who, true), "{who}");
    }
}

#[test]
fn having_written_long_ago_counts() {
    let store = Store::in_memory().unwrap();
    store.insert("Test", &line(0, "zed", "murk", "hi")).unwrap();
    for n in 1..1200 {
        store.insert("Test", &line(n, "zed", "zed", "x")).unwrap();
        store.insert("Test", &line(n, "eve", "eve", "x")).unwrap();
    }
    let mut a = app(Some(store));
    let zed = a.buffer_index(1, Some("zed"));
    assert!(!a.buffers[zed].lines.iter().any(|l| l.own));
    assert!(!report::covered(&a, zed, "zed", false));
    let eve = a.buffer_index(1, Some("eve"));
    assert!(report::covered(&a, eve, "eve", false));
}

/// Hands the other end of the one connection to the test.
struct Pipe(Mutex<Option<DuplexStream>>);

impl Transport for Pipe {
    fn connect(&self, _: Endpoint) -> Connecting {
        let ours = self.0.lock().unwrap().take();
        Box::pin(async move {
            match ours {
                Some(s) => Ok(Box::new(s) as BoxStream),
                None => Err(std::io::Error::other("only one connection")),
            }
        })
    }
}

/// An app that heard all of `lines` from its server.
async fn told(lines: &[&str]) -> (App, NetworkId) {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let engine = Engine::with_transport(Arc::new(Pipe(Mutex::new(Some(ours)))));
    let mut events = engine.subscribe();
    let mut app = App::bare(engine, None, Default::default());
    app.config.identity.nick = "murk".into();
    let id = app.connect("irc.example").unwrap();
    let (read, mut write) = tokio::io::split(theirs);
    let mut sent = BufReader::new(read).lines();
    let talk = async {
        while !sent.next_line().await.unwrap().unwrap().starts_with("USER") {}
        for l in lines.iter().chain(&["PING :sync"]) {
            write
                .write_all(format!("{l}\r\n").as_bytes())
                .await
                .unwrap();
        }
        while sent.next_line().await.unwrap().unwrap() != "PONG sync" {}
    };
    tokio::time::timeout(Duration::from_secs(5), talk)
        .await
        .expect("the client did not answer");
    while let Ok(e) = events.try_recv() {
        app.handle_event(e);
    }
    (app, id)
}

#[tokio::test]
async fn reports_go_to_the_operators_who_are_there() {
    let (a, id) = told(&[
        ":srv 001 murk :Welcome",
        ":srv 005 murk PREFIX=(qaohv)~&@%+ BOT=B :are supported",
        ":murk!u@h JOIN #a",
        ":srv 353 murk = #a :@murk %hal +vic nobody @op ~gone ~helper ~owner &adm",
        ":srv 366 murk #a :End",
        ":srv 354 murk 627 gone G~ 0",
        ":srv 354 murk 627 helper HB~ 0",
        ":owner!o@h PRIVMSG murk :hi",
    ])
    .await;
    let channel = a.find(id, Some("#a")).unwrap();
    let who: Vec<_> = report::recipients(&a, channel)
        .into_iter()
        .map(|r| format!("{}{}", r.prefix, r.nick))
        .collect();
    assert_eq!(who, ["~owner", "&adm", "@op", "%hal", "~gone", "~helper"]);
    let private = a.find(id, Some("owner")).unwrap();
    assert!(report::recipients(&a, private).is_empty());
    // Not in the configuration, so named after its host.
    let last = a.buffers[private].serials().unwrap().last().unwrap();
    let r = report::report(&a, private, Which::Serial(last), 3).unwrap();
    assert_eq!(r.server, "irc.example");
}
