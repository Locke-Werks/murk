//! How our own messages are recognised when the server repeats them, and what becomes of
//! those it does not repeat.

mod rig;
use murk_client::Delivery;
use murk_core::{Command, ConnState, NetworkId};
use murk_store::Store;
use rig::*;

const ECHO: &str = "batch echo-message message-tags server-time draft/chathistory";
const LABELS: &str = "batch echo-message labeled-response message-tags server-time";

fn quiet(r: &mut Rig) {
    r.app.options.quiet_outbox = true;
    r.app.options.keep_unsent = true;
}

/// Connected and in #a.
async fn joined(r: &mut Rig, caps: &str) -> (NetworkId, usize, Server) {
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(caps).await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);
    (id, a, s)
}

async fn cut(r: &mut Rig, s: Server) {
    drop(s);
    let down = |a: &murk_client::App| {
        let mut states = a.networks.values().map(|n| n.state);
        states.all(|s| s == ConnState::Disconnected)
    };
    r.pump(down).await;
}

/// The next `n` messages have reached the server, and we know that they were written.
async fn wire(r: &mut Rig, s: &mut Server, n: usize) -> Vec<String> {
    // After a few lines the next ones wait for their turn.
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    let mut lines = Vec::new();
    while lines.len() < n {
        let l = r.until(s, "").await;
        if l.contains("PRIVMSG ") {
            lines.push(l);
        }
    }
    r.sync(s).await;
    lines
}

/// Type into the conversation on screen, a line each, and have it reach the server.
async fn send(r: &mut Rig, s: &mut Server, texts: &[&str]) {
    for t in texts {
        r.app.submit_text(t);
    }
    wire(r, s, texts.len()).await;
}

async fn repeat(r: &mut Rig, s: &mut Server, target: &str, texts: &[&str]) {
    for t in texts {
        s.say(&format!(":murk!u@h PRIVMSG {target} :{t}")).await;
    }
    r.sync(s).await;
}

/// What the log keeps as messages that may have arrived.
fn kept(r: &Rig) -> Vec<String> {
    let rows = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert!(rows.iter().all(|u| u.held && u.in_doubt), "{rows:?}");
    rows.into_iter().map(|u| u.text).collect()
}

fn doubtful(r: &Rig) -> Vec<&str> {
    let all = r.app.outbox.iter();
    all.map(|q| {
        assert!(q.expired && q.in_doubt, "{q:?}");
        q.text.as_str()
    })
    .collect()
}

fn logged(r: &Rig, buffer: &str, text: &str) -> usize {
    let store = r.app.store.as_ref().unwrap();
    let page = store.page("Test", buffer, None, 100).unwrap();
    page.iter().filter(|l| l.text == text).count()
}

#[tokio::test(start_paused = true)]
async fn colours_removed_and_long_lines_cut_off() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    let long = "w".repeat(300);
    send(&mut r, &mut s, &["\x02bold\x02 \x0304red\x03", &long]).await;
    assert_eq!(kept(&r).len(), 2);
    repeat(&mut r, &mut s, "#a", &["bold red"]).await;
    assert_eq!(kept(&r), [long.as_str()]);
    repeat(&mut r, &mut s, "#a", &[&long[..280]]).await;
    assert!(kept(&r).is_empty());
    cut(&mut r, s).await;
    assert!(doubtful(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_changed_text_is_settled_by_the_next_one() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["you darn thing", "sorry", "last"]).await;
    // It may be ours, or not. Until more is known the message is kept.
    repeat(&mut r, &mut s, "#a", &["you **** thing"]).await;
    assert_eq!(kept(&r), ["you darn thing", "sorry", "last"]);
    repeat(&mut r, &mut s, "#a", &["sorry"]).await;
    assert_eq!(kept(&r), ["last"]);
    cut(&mut r, s).await;
    assert_eq!(doubtful(&r), ["last"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_the_server_swallowed_stays_in_doubt() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["one", "two"]).await;
    // Nothing came that could be the first.
    repeat(&mut r, &mut s, "#a", &["two"]).await;
    cut(&mut r, s).await;
    assert_eq!(doubtful(&r), ["one"]);
}

#[tokio::test(start_paused = true)]
async fn equal_messages_are_settled_one_by_one() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, mut s) = joined(&mut r, ECHO).await;
    let first = r.app.send_tracked(a, "same").unwrap();
    let second = r.app.send_tracked(a, "same").unwrap();
    wire(&mut r, &mut s, 2).await;
    s.say("@msgid=x1 :murk!u@h PRIVMSG #a :same").await;
    r.sync(&mut s).await;
    let msgid = Some("x1".to_string());
    assert_eq!(r.app.delivery(first), Some(Delivery::Confirmed { msgid }));
    assert_eq!(r.app.delivery(second), Some(Delivery::Sent));
    assert_eq!(kept(&r), ["same"]);
    repeat(&mut r, &mut s, "#a", &["same"]).await;
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_long_message_is_kept_until_its_last_line() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (id, a, mut s) = joined(&mut r, ECHO).await;
    let text = "a rather long message ".repeat(40);
    let text = text.trim();
    r.app.send_tracked(a, text).unwrap();
    let state = r.app.engine.with_state(id, |s| s.clone()).unwrap();
    let lines = state.split_text("#a", text, false);
    let sent = wire(&mut r, &mut s, lines.len()).await;
    let expected: Vec<String> = lines.iter().map(|l| format!("PRIVMSG #a :{l}")).collect();
    assert_eq!(sent, expected);
    assert!(lines.len() > 2, "{lines:?}");
    let (last, others) = lines.split_last().unwrap();
    for l in others {
        repeat(&mut r, &mut s, "#a", &[l]).await;
        assert_eq!(kept(&r), [text]);
    }
    // Only what did not come back is offered.
    cut(&mut r, s).await;
    assert_eq!(doubtful(&r), [last.as_str()]);

    let id = r.app.outbox[0].id;
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    r.app.send_queued(id);
    wire(&mut r, &mut s, 1).await;
    assert_eq!(kept(&r).len(), 1);
    repeat(&mut r, &mut s, "#a", &[last]).await;
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_long_message_torn_apart_leaves_nothing_out() {
    let mut r = Rig::new();
    quiet(&mut r);
    r.room(1000);
    let (_, a, s) = joined(&mut r, ECHO).await;
    let words: Vec<String> = (0..500).map(|n| format!("word{n}")).collect();
    r.app.send_tracked(a, &words.join(" ")).unwrap();
    // The server reads no further, so only the first lines get out.
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    r.drain();
    cut(&mut r, s).await;
    let back: Vec<&str> = r.app.outbox.iter().map(|q| q.text.as_str()).collect();
    assert!(
        r.app.outbox[0].in_doubt && back[0].contains('\n'),
        "{back:?}"
    );
    assert!(!r.app.outbox[1].expired);
    let back = back.join(" ");
    assert_eq!(back.split_whitespace().collect::<Vec<_>>(), words);
}

#[tokio::test(start_paused = true)]
async fn a_nick_change_moves_the_ends_of_the_lines() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (id, _, mut s) = joined(&mut r, ECHO).await;
    // The server has renamed us, and we do not know it yet.
    let text = "abcdefg ".repeat(60);
    let text = text.trim();
    let split = |nick: &str| {
        let state = r.app.engine.with_state(id, |s| s.clone()).unwrap();
        let state = murk_core::NetworkState {
            nick: nick.into(),
            ..state
        };
        state.split_text("#a", text, false)
    };
    let (before, after) = (split("murk"), split("murk_with_a_long_nick"));
    assert_ne!(before, after);
    r.app.submit_text(text);
    r.app.submit_text("next");
    wire(&mut r, &mut s, before.len() + 1).await;
    s.say(":murk!u@h NICK murk_with_a_long_nick").await;
    for l in after.iter().map(String::as_str).chain(["next"]) {
        s.say(&format!(":murk_with_a_long_nick!u@h PRIVMSG #a :{l}"))
            .await;
    }
    r.sync(&mut s).await;
    assert!(kept(&r).is_empty(), "{:?}", kept(&r));
}

#[tokio::test(start_paused = true)]
async fn another_client_of_the_same_person() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    // Other words, another conversation, another kind: none of that is our message.
    send(&mut r, &mut s, &["hello"]).await;
    repeat(&mut r, &mut s, "#a", &["hell", "\x01ACTION hello\x01"]).await;
    repeat(&mut r, &mut s, "#b", &["hello"]).await;
    s.say(":murk!u@h NOTICE #a :hello").await;
    s.say(":bob!b@h PRIVMSG #a :hello").await;
    r.sync(&mut s).await;
    assert_eq!(kept(&r), ["hello"]);
    // The same words in the same place are in the log, whoever typed them.
    repeat(&mut r, &mut s, "#a", &["hello"]).await;
    assert!(kept(&r).is_empty());
    // Ours comes second then, and does not settle what follows.
    send(&mut r, &mut s, &["more"]).await;
    repeat(&mut r, &mut s, "#a", &["hello"]).await;
    cut(&mut r, s).await;
    assert_eq!(doubtful(&r), ["more"]);
}

#[tokio::test(start_paused = true)]
async fn a_line_from_elsewhere_does_not_settle_what_was_not_written() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, mut s) = joined(&mut r, ECHO).await;
    let texts: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
    for t in &texts {
        r.app.submit_to(a, t);
    }
    // Said on the phone while the last ones still wait for their turn here.
    r.until(&mut s, "PRIVMSG").await;
    s.say(":murk!u@h PRIVMSG #a :line 19").await;
    r.sync(&mut s).await;
    assert_eq!(kept(&r).len(), 20);
    cut(&mut r, s).await;
    let back: Vec<_> = r.app.outbox.iter().map(|q| q.text.clone()).collect();
    assert_eq!(back, texts);
    assert!(!r.app.outbox[19].in_doubt);
}

#[tokio::test(start_paused = true)]
async fn history_is_no_echo() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["hello"]).await;
    s.say(":srv BATCH +h chathistory #a").await;
    s.say("@batch=h;time=2026-01-01T00:00:00.000Z;msgid=h1 :murk!u@h PRIVMSG #a :hello")
        .await;
    s.say(":srv BATCH -h").await;
    r.sync(&mut s).await;
    assert_eq!(logged(&r, "#a", "hello"), 1);
    assert_eq!(kept(&r), ["hello"]);
    cut(&mut r, s).await;
    assert_eq!(doubtful(&r), ["hello"]);
}

#[tokio::test(start_paused = true)]
async fn targets_compare_as_the_server_compares_them() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    let all = [
        "/msg @#a ops",
        "/msg #A[x] hi",
        "/me waves",
        "/ctcp bob version",
    ];
    send(&mut r, &mut s, &all).await;
    assert_eq!(kept(&r).len(), 4);
    repeat(&mut r, &mut s, "@#a", &["ops"]).await;
    repeat(&mut r, &mut s, "#a{X}", &["hi"]).await;
    repeat(&mut r, &mut s, "#a", &["\x01ACTION waves\x01"]).await;
    repeat(&mut r, &mut s, "bob", &["\x01VERSION\x01"]).await;
    assert!(kept(&r).is_empty(), "{:?}", kept(&r));
}

#[tokio::test(start_paused = true)]
async fn a_message_to_oneself_comes_twice() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["/msg murk note", "/msg murk note"]).await;
    for _ in 0..2 {
        s.say("@msgid=n1 :murk!u@h PRIVMSG murk :note").await;
    }
    r.sync(&mut s).await;
    assert_eq!(kept(&r), ["note"]);
    s.say("@msgid=n2 :murk!u@h PRIVMSG murk :note").await;
    r.sync(&mut s).await;
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_changed_nick_is_still_us() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["hello"]).await;
    s.say(":murk!u@h NICK other").await;
    s.say(":other!u@h PRIVMSG #a :hello").await;
    r.sync(&mut s).await;
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_refusal_instead_of_the_echo() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["one", "two", "three"]).await;
    // The server answers in order: this is about the second.
    repeat(&mut r, &mut s, "#a", &["one"]).await;
    s.say(":srv 404 murk #a :Cannot send to channel (+m)").await;
    r.sync(&mut s).await;
    repeat(&mut r, &mut s, "#a", &["three"]).await;
    let [q] = &r.app.outbox[..] else {
        panic!("{:?}", r.app.outbox)
    };
    assert_eq!((q.text.as_str(), q.in_doubt), ("two", false));
    assert!(q.refused.is_some());
    cut(&mut r, s).await;
    assert_eq!(r.app.outbox.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_password_is_offered_and_never_kept() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    let login = "/msg NickServ identify hunter2";
    send(&mut r, &mut s, &[login]).await;
    assert!(kept(&r).is_empty());
    repeat(&mut r, &mut s, "NickServ", &["identify hunter2"]).await;
    send(&mut r, &mut s, &[login]).await;
    cut(&mut r, s).await;
    assert!(kept(&r).is_empty());
    assert_eq!(doubtful(&r), ["identify hunter2"]);
    assert!(r.app.outbox[0].private);
    assert_eq!(logged(&r, "nickserv", "identify hunter2"), 0);
}

#[tokio::test(start_paused = true)]
async fn with_labels_the_copy_goes_with_the_line() {
    // The server's answer is one line, handled here as the two events it makes.
    let mut r = Rig::new();
    quiet(&mut r);
    let (network, a, mut s) = joined(&mut r, LABELS).await;
    let id = r.app.send_tracked(a, "hello").unwrap();
    wire(&mut r, &mut s, 1).await;
    r.app.handle_event(murk_core::Event::Delivered {
        network,
        label: format!("out{id}"),
        msgid: Some("x1".into()),
    });
    let msgid = Some("x1".to_string());
    assert_eq!(r.app.delivery(id), Some(Delivery::Confirmed { msgid }));
    // Killed now, the next start offers it.
    assert_eq!(kept(&r), ["hello"]);
    // The line that follows is the one, also with another text.
    s.say("@msgid=x1 :murk!u@h PRIVMSG #a :hullo").await;
    r.sync(&mut s).await;
    assert!(kept(&r).is_empty());
    assert_eq!(logged(&r, "#a", "hullo"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_confirmation_without_a_line_is_enough_after_a_while() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, a, mut s) = joined(&mut r, LABELS).await;
    for t in ["one", "two"] {
        r.app.send_tracked(a, t).unwrap();
        let line = r.until(&mut s, "@").await;
        let tag = line.split_once(' ').unwrap().0;
        s.say(&format!("{tag} :srv ACK")).await;
        r.sync(&mut s).await;
        assert_eq!(kept(&r), [t]);
        if t == "one" {
            for _ in 0..3 {
                r.app.tick();
            }
            assert!(kept(&r).is_empty());
        }
    }
    // The server had it, so there is no doubt.
    cut(&mut r, s).await;
    assert!(kept(&r).is_empty() && r.app.outbox.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_log_that_cannot_be_written_keeps_the_message() {
    let dir = std::env::temp_dir().join(format!("murk-repeated-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("murk.db");
    let mut r = Rig::new();
    r.app.store = Some(Store::open(&path).unwrap());
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["hello"]).await;
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON messages BEGIN SELECT raise(ABORT, 'full'); END;",
    )
    .unwrap();
    repeat(&mut r, &mut s, "#a", &["hello"]).await;
    assert_eq!(logged(&r, "#a", "hello"), 0);
    assert_eq!(kept(&r), ["hello"]);
    drop((r, db));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(start_paused = true)]
async fn front_ends_without_an_outbox_are_told_once() {
    let mut r = Rig::new();
    let (_, a, mut s) = joined(&mut r, ECHO).await;
    let login = "/msg NickServ identify hunter2";
    send(&mut r, &mut s, &["one", "two", login, "three"]).await;
    repeat(&mut r, &mut s, "#a", &["one"]).await;
    // The refusal is in the conversation already.
    s.say(":srv 404 murk #a :Cannot send to channel (+m)").await;
    r.sync(&mut s).await;
    cut(&mut r, s).await;
    let notes = |r: &Rig| -> Vec<String> {
        let all = r.app.buffers.iter().flat_map(|b| &b.lines);
        let about = all.filter(|l| l.text.contains("may not have arrived"));
        about.map(|l| l.text.clone()).collect()
    };
    let told = notes(&r);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(!told.iter().any(|t| t.contains("hunter2")), "{told:?}");
    let here = r.texts(a);
    assert!(
        here.contains(&"This may not have arrived: three"),
        "{here:?}"
    );
    assert!(r.app.outbox.is_empty());
    assert!(kept(&r).is_empty());

    let (_, _, mut s) = joined(&mut r, ECHO).await;
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
    cut(&mut r, s).await;
    assert_eq!(notes(&r), told);
}

#[tokio::test(start_paused = true)]
async fn quitting_leaves_what_was_not_repeated_for_the_next_start() {
    let mut r = Rig::new();
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["one", "two"]).await;
    r.app.submit_quit();
    assert_eq!(kept(&r), ["one", "two"]);
    // The answers still come while the program waits for the end.
    s.say(":murk!u@h PRIVMSG #a :one").await;
    s.until("QUIT").await.unwrap();
    cut(&mut r, s).await;
    assert_eq!(kept(&r), ["two"]);

    let store = r.app.store.take();
    let mut r = Rig::with(r.app.config.clone(), store);
    let (_, a, _s) = joined(&mut r, ECHO).await;
    let told = |r: &Rig| {
        let all = r.app.buffers.iter().flat_map(|b| &b.lines);
        all.filter(|l| l.text == "This may not have arrived last time: two")
            .count()
    };
    assert_eq!(told(&r), 1, "{:?}", r.texts(a));
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn servers_that_do_not_repeat_are_as_before() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (id, a, mut s) = joined(&mut r, "message-tags server-time").await;
    let sent = r.app.send_tracked(a, "hello").unwrap();
    wire(&mut r, &mut s, 1).await;
    assert_eq!(logged(&r, "#a", "hello"), 1);
    assert!(kept(&r).is_empty());
    assert_eq!(r.app.delivery(sent), Some(Delivery::Sent));
    // Somebody else's program is not our business.
    r.app
        .engine
        .send(id, Command::Raw("PRIVMSG #a :raw".into()));
    r.sync(&mut s).await;
    cut(&mut r, s).await;
    assert!(r.app.outbox.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_deleted_conversation_does_not_come_back_as_doubtful() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["hello"]).await;
    r.app.delete_log("Test", "#a").unwrap();
    cut(&mut r, s).await;
    assert!(r.app.outbox.is_empty());
    assert!(kept(&r).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_message_to_several_is_settled_when_all_have_it() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (_, _, mut s) = joined(&mut r, ECHO).await;
    send(&mut r, &mut s, &["/msg #a,bob hi"]).await;
    repeat(&mut r, &mut s, "#a", &["hi"]).await;
    assert_eq!(kept(&r), ["hi"]);
    repeat(&mut r, &mut s, "bob", &["hi"]).await;
    assert!(kept(&r).is_empty());
    cut(&mut r, s).await;
    assert!(r.app.outbox.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_refused_line_does_not_take_the_unwritten_ones_along() {
    let mut r = Rig::new();
    let (_, a, mut s) = joined(&mut r, ECHO).await;
    let texts: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
    r.app.submit_to(a, "warm up");
    wire(&mut r, &mut s, 1).await;
    repeat(&mut r, &mut s, "#a", &["warm up"]).await;
    r.app.reply_in(a, "none", &texts.join("\n"));
    r.until(&mut s, "@").await;
    s.say(":srv 404 murk #a :Cannot send to channel (+m)").await;
    r.sync(&mut s).await;
    cut(&mut r, s).await;
    let told: Vec<&str> = r.texts(a);
    let all = told.join("\n");
    for t in &texts[1..] {
        assert!(all.contains(t.as_str()), "{t} is lost: {told:?}");
    }
    // What goes out by itself waits, and nothing else is collected.
    assert_eq!(r.app.outbox.len(), 1, "{:?}", r.app.outbox);
    assert!(!r.app.outbox[0].expired);
}

#[tokio::test(start_paused = true)]
async fn a_long_message_that_was_not_begun_is_not_in_doubt() {
    let mut r = Rig::new();
    quiet(&mut r);
    let (id, a, mut s) = joined(&mut r, ECHO).await;
    let text = "a rather long message ".repeat(40);
    let text = text.trim();
    r.app.disconnect(id);
    // The program does not know yet that the network is leaving.
    r.app.send_tracked(a, text).unwrap();
    s.until("QUIT").await.unwrap();
    cut(&mut r, s).await;
    r.pump(|a| !a.outbox.is_empty()).await;
    let [q] = &r.app.outbox[..] else {
        panic!("{:?}", r.app.outbox)
    };
    assert_eq!(
        (q.text.as_str(), q.expired, q.in_doubt),
        (text, false, false)
    );
}
