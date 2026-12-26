//! Which question an answer is for, and what a refusal means.

use crate::config::NetworkConfig;
use crate::event::{Command, Event};
use crate::history::{Anchor, HistoryPage, HistoryQuery, Reason, Refusal};
use crate::session::{Output, Session};
use murk_proto::Message;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ALL: &str = "batch draft/chathistory draft/read-marker echo-message labeled-response \
                   message-tags server-time account-tag setname";

fn feed(s: &mut Session, line: &str) -> Vec<Event> {
    let mut out = s.handle(&Message::parse(line).unwrap());
    out.events.retain(|e| !matches!(e, Event::Raw { .. }));
    out.events
}

fn session(caps: &str, change: impl Fn(&mut NetworkConfig)) -> Session {
    let mut c = NetworkConfig::new("test", "localhost", "murk");
    change(&mut c);
    let mut s = Session::new(1, c);
    s.start();
    feed(&mut s, &format!(":srv CAP * LS :{caps}"));
    feed(&mut s, &format!(":srv CAP * ACK :{caps}"));
    feed(&mut s, ":srv 001 murk :Welcome");
    s
}

fn quiet(caps: &str) -> Session {
    session(caps, |c| c.history_on_join = false)
}

fn wires(out: &Output) -> Vec<String> {
    out.send.iter().map(Message::to_wire).collect()
}

fn at(s: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(s)
}

fn latest(target: &str) -> HistoryQuery {
    HistoryQuery::Latest {
        target: target.into(),
        after: None,
        limit: 100,
    }
}

fn ask(s: &mut Session, q: HistoryQuery) -> String {
    let out = s.command(Command::Chathistory(q));
    assert_eq!(out.send.len(), 1);
    out.send[0].to_wire()
}

/// The label a line was sent with.
fn label(wire: &str) -> String {
    let tags = wire.strip_prefix('@').unwrap().split(' ').next().unwrap();
    let l = tags.split(';').find_map(|t| t.strip_prefix("label="));
    l.unwrap().to_string()
}

fn pages(events: Vec<Event>) -> Vec<HistoryPage> {
    let page = |e| match e {
        Event::History { page, .. } => Some(page),
        _ => None,
    };
    events.into_iter().filter_map(page).collect()
}

fn say(text: &str) -> Command {
    Command::Say {
        target: "#a".into(),
        text: text.into(),
        action: false,
    }
}

#[test]
fn every_question_has_its_line() {
    let mut s = quiet("batch draft/chathistory");
    let from = Anchor {
        msgid: Some("x".into()),
        time: at(10),
    };
    let target = || "#a".to_string();
    let (after, before) = (from.clone(), Anchor::at(at(20)));
    let between = HistoryQuery::Between {
        target: target(),
        after,
        before,
        limit: 5,
    };
    assert_eq!(
        ask(&mut s, between),
        "CHATHISTORY BETWEEN #a msgid=x timestamp=1970-01-01T00:00:20.001Z 5"
    );
    let targets = HistoryQuery::Targets {
        after: at(10),
        before: at(20),
        limit: 5,
    };
    assert_eq!(
        ask(&mut s, targets),
        "CHATHISTORY TARGETS timestamp=1970-01-01T00:00:10.000Z \
         timestamp=1970-01-01T00:00:20.000Z 5"
    );
    // A server that finds messages by time only, and gives few at once.
    feed(
        &mut s,
        ":srv 005 murk MSGREFTYPES=timestamp CHATHISTORY=50 :are supported",
    );
    let after = HistoryQuery::After {
        target: target(),
        after: from,
        limit: 100,
    };
    assert_eq!(
        ask(&mut s, after),
        "CHATHISTORY AFTER #a timestamp=1970-01-01T00:00:09.999Z 50"
    );
}

#[test]
fn answers_find_their_question_by_label() {
    let mut s = quiet(ALL);
    let one = label(&ask(&mut s, latest("#a")));
    let two = label(&ask(&mut s, latest("#a")));
    feed(
        &mut s,
        &format!("@label={two} :srv BATCH +y chathistory #a"),
    );
    feed(
        &mut s,
        "@batch=y;time=1970-01-01T00:00:07.000Z;msgid=m7 :bob!b@h PRIVMSG #a :hi",
    );
    let e = feed(
        &mut s,
        "@batch=y;time=1970-01-01T00:00:08.000Z;msgid=m8 :bob!b@h PRIVMSG #a :ho",
    );
    assert!(matches!(&e[..], [Event::Line(l)] if l.history));
    let page = pages(feed(&mut s, ":srv BATCH -y")).remove(0);
    assert_eq!((page.count, page.complete()), (2, true));
    assert_eq!(page.oldest.unwrap().time, at(7));
    assert_eq!(page.newest.unwrap().msgid.as_deref(), Some("m8"));

    // The other one is refused, and says so nowhere else.
    let e = feed(
        &mut s,
        &format!("@label={one} :srv FAIL CHATHISTORY MESSAGE_ERROR LATEST #a :Try later"),
    );
    match &e[..] {
        [Event::HistoryFailed { refusal, .. }] => assert_eq!(refusal.text, "Try later"),
        _ => panic!("{e:?}"),
    }
}

#[test]
fn answers_find_their_question_by_name() {
    let mut s = quiet("batch draft/chathistory message-tags server-time");
    ask(&mut s, latest("#a"));
    ask(&mut s, latest("#B"));
    feed(&mut s, ":srv BATCH +b chathistory #b");
    let page = pages(feed(&mut s, ":srv BATCH -b")).remove(0);
    assert_eq!((page.query, page.count), (latest("#B"), 0));

    ask(
        &mut s,
        HistoryQuery::Targets {
            after: at(1),
            before: at(9),
            limit: 2,
        },
    );
    feed(&mut s, ":srv BATCH +t draft/chathistory-targets");
    for who in ["bob", "amy"] {
        feed(
            &mut s,
            &format!("@batch=t :srv CHATHISTORY TARGETS {who} 1970-01-01T00:00:05.000Z"),
        );
    }
    let page = pages(feed(&mut s, ":srv BATCH -t")).remove(0);
    assert_eq!(page.targets, [("bob".into(), at(5)), ("amy".into(), at(5))]);
    assert!(!page.complete());
}

#[test]
fn what_we_asked_on_joining_is_not_reported() {
    let mut s = session("batch draft/chathistory message-tags", |_| {});
    let out = s.handle(&Message::parse(":murk!u@h JOIN #a").unwrap());
    assert!(wires(&out).contains(&"CHATHISTORY LATEST #a * 50".to_string()));
    ask(&mut s, latest("#a"));
    for want in [0, 1] {
        feed(&mut s, ":srv BATCH +a chathistory #a");
        assert_eq!(pages(feed(&mut s, ":srv BATCH -a")).len(), want);
    }
}

#[test]
fn a_server_without_history_says_so_at_once() {
    let mut s = quiet("server-time");
    let out = s.command(Command::Chathistory(latest("#a")));
    assert!(out.send.is_empty());
    let [Event::HistoryFailed { refusal, .. }] = &out.events[..] else {
        panic!("{:?}", out.events);
    };
    assert_eq!(refusal.reason, Reason::Missing);
}

#[test]
fn labels_tell_what_became_of_a_message() {
    let mut s = quiet(ALL);
    let labeled = |text: &str| Command::Labeled {
        label: "mine".into(),
        command: Box::new(say(text)),
    };
    // Two lines: it has arrived when both have.
    let out = s.command(labeled(&"word ".repeat(150)));
    let sent = wires(&out);
    assert_eq!(sent.len(), 2);
    let echo = |s: &mut Session, l: &str| {
        let line = format!("@label={l};msgid=i :murk!u@h PRIVMSG #a :word");
        feed(s, &line)
    };
    let done = |e: &[Event]| e.iter().any(|e| matches!(e, Event::Delivered { .. }));
    assert!(!done(&echo(&mut s, &label(&sent[0]))));
    assert!(done(&echo(&mut s, &label(&sent[1]))));

    let sent = wires(&s.command(labeled("hi")));
    let e = feed(
        &mut s,
        &format!("@label={} :srv 404 murk #a :No (+m)", label(&sent[0])),
    );
    let refused = |e: &Event| match e {
        Event::SendRefused { label, refusal, .. } => Some((label.clone(), refusal.reason)),
        _ => None,
    };
    let want = (Some("mine".to_string()), Reason::NotAllowed);
    assert_eq!(e.iter().find_map(refused), Some(want));
}

#[test]
fn without_labels_a_refusal_still_names_the_target() {
    let mut s = quiet("message-tags");
    let out = s.command(Command::Labeled {
        label: "mine".into(),
        command: Box::new(say("hi")),
    });
    assert_eq!(wires(&out), ["PRIVMSG #a hi"]);
    let refused = |e: &[Event]| e.iter().any(|e| matches!(e, Event::SendRefused { .. }));
    assert!(refused(&feed(&mut s, ":srv 404 murk #A :No")));
    // Not about anything we said.
    assert!(!refused(&feed(&mut s, ":srv 404 murk #other :No")));
}

#[test]
fn a_refused_join_has_a_reason() {
    for (code, reason) in [
        ("471", Reason::Full),
        ("473", Reason::Invite),
        ("474", Reason::Banned),
        ("475", Reason::Key),
        ("477", Reason::Account),
        ("403", Reason::Missing),
        ("405", Reason::TooMany),
    ] {
        let mut s = quiet("message-tags");
        s.command(Command::Join {
            channel: "#a".into(),
            key: None,
        });
        let line = format!(":srv {code} murk #A :Sorry");
        let refusal = |e: Vec<Event>| {
            e.into_iter().find_map(|e| match e {
                Event::JoinRefused { refusal, .. } => Some(refusal),
                _ => None,
            })
        };
        let text = "Sorry".to_string();
        let want = Some(Refusal { reason, text });
        assert_eq!(refusal(feed(&mut s, &line)), want, "{code}");
        assert_eq!(refusal(feed(&mut s, &line)), None, "{code} twice");
    }
}

#[test]
fn read_markers_go_and_come() {
    let mut s = quiet(ALL);
    let cmd = Command::MarkRead {
        target: "#a".into(),
        time: at(3),
    };
    let line = "MARKREAD #a timestamp=1970-01-01T00:00:03.000Z";
    assert_eq!(wires(&s.command(cmd.clone())), [line]);
    let read = |s: &mut Session, l: &str| match &feed(s, l)[..] {
        [Event::ReadMarker { target, time, .. }] => (target.clone(), *time),
        e => panic!("{e:?}"),
    };
    assert_eq!(
        read(&mut s, &format!(":srv {line}")),
        ("#a".into(), Some(at(3)))
    );
    assert_eq!(read(&mut s, ":srv MARKREAD #a *"), ("#a".into(), None));
    assert!(quiet("server-time").command(cmd).send.is_empty());
}

#[test]
fn tags_keep_accounts_and_names_current() {
    let mut s = quiet(ALL);
    feed(&mut s, ":murk!u@h JOIN #a");
    feed(&mut s, ":bob!b@h JOIN #a");
    feed(&mut s, "@account=robert :bob!b@h PRIVMSG #a :hi");
    feed(&mut s, ":bob!b@h SETNAME :Robert B.");
    let ch = s.state.channels.values().next().unwrap();
    let bob = ch.members.values().find(|m| m.nick == "bob").unwrap();
    assert_eq!(bob.account.as_deref(), Some("robert"));
    assert_eq!(bob.realname.as_deref(), Some("Robert B."));
}

#[test]
fn the_account_follows_every_message() {
    let mut s = quiet(ALL);
    feed(&mut s, ":murk!u@h JOIN #a");
    feed(&mut s, ":srv 353 murk = #a :murk bob");
    feed(&mut s, ":srv 366 murk #a :End");
    let account = |s: &Session| {
        let ch = s.state.channels.values().next().unwrap();
        ch.members["bob"].account.clone()
    };
    let changed = |e: &[Event]| e.iter().any(|e| matches!(e, Event::Members { .. }));
    // Nobody saw them join, so nothing is known yet.
    assert_eq!(account(&s), None);
    assert!(changed(&feed(
        &mut s,
        "@account=rob :bob!b@h PRIVMSG #a :hi"
    )));
    assert_eq!(account(&s).as_deref(), Some("rob"));
    assert!(!changed(&feed(
        &mut s,
        "@account=rob :bob!b@h PRIVMSG #a :hi"
    )));
    // History and other old messages say nothing about now.
    feed(&mut s, "@batch=x :bob!b@h PRIVMSG #a :old");
    feed(
        &mut s,
        "@time=2020-01-01T00:00:00Z;account=old :bob!b@h PRIVMSG #a :old",
    );
    assert_eq!(account(&s).as_deref(), Some("rob"));
    // Without the tag they are not logged in, when it is said that there would be one.
    assert!(changed(&feed(&mut s, ":bob!b@h NOTICE #a :bye")));
    assert_eq!(account(&s), None);

    let mut s = quiet("message-tags extended-join");
    feed(&mut s, ":murk!u@h JOIN #a * :Me");
    feed(&mut s, ":bob!b@h JOIN #a rob :Bob");
    feed(&mut s, ":bob!b@h PRIVMSG #a :hi");
    assert_eq!(account(&s).as_deref(), Some("rob"));
}

#[test]
fn a_label_is_settled_once_by_whatever_answers_it() {
    let mut s = quiet(ALL);
    let send = |s: &mut Session| {
        let out = s.command(Command::Labeled {
            label: "mine".into(),
            command: Box::new(say("hi")),
        });
        label(&wires(&out)[0])
    };
    let delivered = |e: Vec<Event>| {
        let one = |e: Event| match e {
            Event::Delivered { label, msgid, .. } => Some((label, msgid)),
            _ => None,
        };
        e.into_iter().filter_map(one).collect::<Vec<_>>()
    };
    let mine = |id: Option<&str>| vec![("mine".to_string(), id.map(String::from))];

    // The echo inside a labeled batch.
    let l = send(&mut s);
    feed(
        &mut s,
        &format!("@label={l} :srv BATCH +z labeled-response"),
    );
    let e = feed(&mut s, "@batch=z;msgid=m :murk!u@h PRIVMSG #a :hi");
    assert_eq!(delivered(e), mine(Some("m")));
    assert_eq!(delivered(feed(&mut s, ":srv BATCH -z")), []);
    // Nothing but an acknowledgement.
    let l = send(&mut s);
    assert_eq!(
        delivered(feed(&mut s, &format!("@label={l} :srv ACK"))),
        mine(None)
    );
    // A standard reply that refuses it, and then nothing more can settle it.
    let l = send(&mut s);
    let e = feed(
        &mut s,
        &format!("@label={l} FAIL PRIVMSG CANNOT_SEND #a :No"),
    );
    let refused = |e: &Event| matches!(e, Event::SendRefused { label: Some(l), .. } if l == "mine");
    assert!(e.iter().any(refused));
    assert_eq!(delivered(feed(&mut s, &format!("@label={l} :srv ACK"))), []);
    // A label of somebody else's making.
    assert_eq!(delivered(feed(&mut s, "@label=other :srv ACK")), []);
}

#[test]
fn an_invitation_is_an_event() {
    let mut s = quiet(ALL);
    let e = feed(&mut s, ":bob!b@h INVITE murk #x");
    let invited = |e: &Event| {
        matches!(e, Event::Invited { channel, by, nick, .. }
        if channel == "#x" && by == "bob" && nick == "murk")
    };
    assert!(e.iter().any(invited));
}
