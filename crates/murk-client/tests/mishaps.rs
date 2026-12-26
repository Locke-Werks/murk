//! Messages and what was deleted, where things go wrong at a bad moment.

mod rig;
use murk_client::Delivery;
use murk_core::{ConnState, NetworkId};
use murk_store::Store;
use rig::*;
use std::time::Duration;

async fn cut(r: &mut Rig, s: Server) {
    drop(s);
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == ConnState::Disconnected)
    })
    .await;
}

async fn joined(r: &mut Rig) -> (NetworkId, usize, Server) {
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept().await;
    s.say(":murk!u@h JOIN #a").await;
    r.pump(|a| a.find(id, Some("#a")).is_some_and(|i| a.buffers[i].joined))
        .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    (id, a, s)
}

#[tokio::test(start_paused = true)]
async fn an_edited_message_leaves_the_others_alone() {
    let mut r = Rig::new();
    r.app.options.quiet_outbox = true;
    r.app.options.keep_unsent = true;
    let (id, _, mut s) = joined(&mut r).await;
    s.say(":nickserv!s@services.example NOTICE murk :hi").await;
    s.say(":bob!b@h PRIVMSG murk :hi").await;
    r.sync(&mut s).await;
    let ns = r.app.find(id, Some("nickserv")).unwrap_or_else(|| {
        r.app.submit_to(0, "/query nickserv");
        r.app.find(id, Some("nickserv")).unwrap()
    });
    let bob = r.app.find(id, Some("bob")).unwrap();
    r.refuse(true);
    cut(&mut r, s).await;
    r.app.submit_to(ns, "help");
    let first = r.app.outbox[0].id;
    r.app.edit_queued(first, "identify hunter2");
    r.app.submit_to(bob, "message B");
    r.app.edit_queued(first, "help me");
    let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert!(
        kept.iter().any(|u| u.text == "message B"),
        "B is gone: {kept:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_rest_of_a_message_goes_out_before_later_ones() {
    let mut r = Rig::new();
    r.app.rejoin = true;
    r.room(64);
    let (_, a, s) = joined(&mut r).await;
    let long = (0..150)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    r.app.submit_to(a, &long);
    r.app.submit_to(a, "second");
    tokio::time::sleep(Duration::from_secs(1)).await;
    r.room(1 << 16);
    r.refuse(true);
    cut(&mut r, s).await;
    let waiting: Vec<&str> = r
        .app
        .outbox
        .iter()
        .filter(|q| !q.expired)
        .map(|q| q.text.as_str())
        .collect();
    assert_eq!(
        waiting.last(),
        Some(&"second"),
        "rest goes out after second"
    );
}

#[tokio::test(start_paused = true)]
async fn refusals_of_one_message_do_not_touch_another() {
    let mut r = Rig::new();
    r.app.options.quiet_outbox = true;
    let (_, a, mut s) = joined(&mut r).await;
    r.app.submit_to(a, "delivered");
    r.until(&mut s, "PRIVMSG").await;
    r.sync(&mut s).await;
    let long = "word ".repeat(150);
    r.app.submit_to(a, long.trim());
    r.until(&mut s, "PRIVMSG").await;
    r.until(&mut s, "PRIVMSG").await;
    r.sync(&mut s).await;
    s.say(":srv 404 murk #a :Cannot send to channel").await;
    s.say(":srv 404 murk #a :Cannot send to channel").await;
    r.sync(&mut s).await;
    assert!(!r.app.outbox.iter().any(|q| q.text == "delivered"));
}

#[tokio::test(start_paused = true)]
async fn two_programs_with_one_log_send_a_message_once() {
    let path = std::env::temp_dir().join(format!("murk-review-{}.db", std::process::id()));
    let mut r = Rig::new();
    r.app.store = Some(Store::open(&path).unwrap());
    let (id, _, mut s) = joined(&mut r).await;
    s.say(":bob!b@h PRIVMSG murk :hi").await;
    r.sync(&mut s).await;
    let bob = r.app.find(id, Some("bob")).unwrap();
    r.refuse(true);
    cut(&mut r, s).await;
    r.app.submit_to(bob, "only once");
    r.app.submit_to(0, "/quit");
    assert!(r.app.quit);
    let config = r.app.config.clone();
    drop(r);
    let mut one = Rig::with(config.clone(), Some(Store::open(&path).unwrap()));
    let mut two = Rig::with(config, Some(Store::open(&path).unwrap()));
    one.app.restore("Test").unwrap();
    two.app.restore("Test").unwrap();
    let open = |r: &Rig| r.app.outbox.iter().filter(|q| !q.expired).count();
    assert_eq!((open(&one), open(&two)), (1, 0));
    assert!(two.app.outbox[0].in_doubt);
    // The first still has it for the next start, whatever the second did.
    one.app.submit_to(0, "/quit");
    let kept = one.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert_eq!(kept.len(), 1);
    assert!(!kept[0].held);
    drop((one, two));
    let _ = std::fs::remove_file(&path);
}

fn said(m: u32, batch: &str) -> String {
    format!("@{batch}time=2026-03-01T12:{m:02}:00.000Z;msgid=m{m} :bob!b@h PRIVMSG #a :secret m{m}")
}

#[tokio::test]
async fn an_answer_on_its_way_brings_nothing_deleted_back() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    s.say(":srv CAP murk NEW :batch chathistory message-tags server-time")
        .await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP murk ACK :batch chathistory message-tags server-time")
        .await;
    s.say("@time=2026-03-01T12:19:00.000Z :murk!u@h JOIN #a")
        .await;
    s.until("CHATHISTORY").await;
    for m in 10..12 {
        s.say(&said(m, "")).await;
    }
    r.pump(|a| {
        a.find(id, Some("#a"))
            .is_some_and(|i| a.buffers[i].find_msgid("m11").is_some())
    })
    .await;
    let count = |r: &Rig| {
        let st: &Store = r.app.store.as_ref().unwrap();
        st.page_before("Test", "#a", None, 100)
            .unwrap()
            .iter()
            .filter(|l| l.text.contains("secret"))
            .count()
    };
    assert_eq!(count(&r), 2);
    r.app.delete_log("Test", "#a").unwrap();
    assert_eq!(count(&r), 0);
    // The answer to the request made before the deletion.
    s.say(":srv BATCH +h chathistory #a").await;
    for m in 10..12 {
        s.say(&said(m, "batch=h;")).await;
    }
    s.say(":srv BATCH -h").await;
    r.sync(&mut s).await;
    assert_eq!(count(&r), 0, "deleted text is in the log again");
}

#[tokio::test]
async fn less_common_logins_are_not_logged() {
    let mut r = Rig::new();
    let (_, mut s) = r.connect().await;
    r.sync(&mut s).await;
    for text in [
        "IDENTIFY hunter2",
        "GROUP main hunter2",
        "DROP murk hunter2",
    ] {
        r.app.submit_to(0, &format!("/msg NickServ {text}"));
        r.until(&mut s, "PRIVMSG").await;
    }
    r.sync(&mut s).await;
    let st = r.app.store.as_ref().unwrap();
    let kept: Vec<String> = st
        .page_before("Test", "NickServ", None, 100)
        .unwrap()
        .into_iter()
        .map(|l| l.text)
        .collect();
    assert!(!kept.iter().any(|t| t.contains("hunter2")));
}

#[tokio::test(start_paused = true)]
async fn missed_events_do_not_leave_messages_on_their_way() {
    let mut r = Rig::new();
    r.room(1 << 16);
    let (_, a, mut s) = joined(&mut r).await;
    let one = r.app.send_tracked(a, "one").unwrap();
    s.until("PRIVMSG").await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.miss();
    assert_eq!(r.app.delivery(one), Some(Delivery::Waiting));
    r.app.events_lost();
    assert_eq!(r.app.delivery(one), Some(Delivery::Sent));

    for i in 0..20 {
        r.app.send_tracked(a, &format!("line {i}"));
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.refuse(true);
    drop(s);
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.miss();
    assert!(r.app.outbox.is_empty());
    r.app.events_lost();
    let texts: Vec<_> = r.app.outbox.iter().map(|q| q.text.as_str()).collect();
    assert_eq!(texts.last(), Some(&"line 19"));
    let first = 20 - texts.len();
    assert!(first < 10, "{texts:?}");
    assert_eq!(texts[0], format!("line {first}"));
}

#[tokio::test]
async fn commands_for_a_failed_attempt_are_told() {
    let mut r = Rig::new();
    r.refuse(true);
    r.app.connect("Test").unwrap();
    r.app.submit_text("/join #b secret");
    r.app.submit_text("/quote KNOCK #c");
    let start = "The connection ended before this was sent: ";
    let count = |a: &murk_client::App| {
        let lines = a.buffers[0].lines.iter();
        lines.filter(|l| l.text.starts_with(start)).count()
    };
    r.pump(|a| count(a) == 2).await;
    let told: Vec<&str> = r.app.buffers[0]
        .lines
        .iter()
        .filter_map(|l| l.text.strip_prefix(start))
        .collect();
    assert_eq!(told, ["JOIN", "KNOCK"]);
}

#[tokio::test(start_paused = true)]
async fn typing_does_not_disturb_a_slow_welcome() {
    let mut r = Rig::new();
    r.app.connect("Test").unwrap();
    let mut s = r.open().await;
    r.app.submit_to(0, "/msg bob hello");
    tokio::time::sleep(Duration::from_secs(12)).await;
    s.say(":srv 001 murk :Welcome").await;
    let l = r.until(&mut s, "P").await;
    assert_eq!(l, "PRIVMSG bob hello");
}

const NO: &str = ":srv 404 murk #a :Cannot send to channel";

#[tokio::test(start_paused = true)]
async fn refusals_while_a_message_is_being_written() {
    let mut r = Rig::new();
    r.app.options.quiet_outbox = true;
    let (_, a, mut s) = joined(&mut r).await;
    r.app.submit_to(a, "delivered");
    r.until(&mut s, "PRIVMSG").await;
    let long = (0..12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    r.app.send_tracked(a, &long);
    r.until(&mut s, "PRIVMSG").await;
    s.say(NO).await;
    r.until(&mut s, "PRIVMSG").await;
    s.say(NO).await;
    r.pump(|a| !a.outbox.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.drain();
    assert!(!r.app.outbox.iter().any(|q| q.text == "delivered"));
}

#[tokio::test(start_paused = true)]
async fn a_message_typed_between_two_refusals() {
    let mut r = Rig::new();
    r.app.options.quiet_outbox = true;
    let (_, a, mut s) = joined(&mut r).await;
    r.app.submit_to(a, "delivered");
    r.until(&mut s, "PRIVMSG").await;
    r.app.submit_to(a, "word ".repeat(150).trim());
    r.until(&mut s, "PRIVMSG").await;
    r.until(&mut s, "PRIVMSG").await;
    r.sync(&mut s).await;
    s.say(NO).await;
    r.pump(|a| !a.outbox.is_empty()).await;
    r.app.submit_to(a, "new");
    r.until(&mut s, "PRIVMSG").await;
    s.say(NO).await;
    s.say(NO).await;
    r.sync(&mut s).await;
    assert!(r.app.outbox.iter().any(|q| q.text == "new"));
    assert!(!r.app.outbox.iter().any(|q| q.text == "delivered"));
}

#[tokio::test]
async fn nothing_deleted_comes_back_to_a_closed_conversation() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    s.say(":srv CAP murk NEW :batch chathistory message-tags server-time")
        .await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP murk ACK :batch chathistory message-tags server-time")
        .await;
    s.say("@time=2026-03-01T12:19:00.000Z :murk!u@h JOIN #a")
        .await;
    s.until("CHATHISTORY").await;
    let line =
        |b: &str| format!("@{b}time=2026-03-01T12:10:00.000Z;msgid=m1 :bob!b@h PRIVMSG #a :secret");
    s.say(&line("")).await;
    r.pump(|a| {
        a.find(id, Some("#a"))
            .is_some_and(|i| a.buffers[i].find_msgid("m1").is_some())
    })
    .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.submit_to(a, "/close");
    r.app.delete_log("Test", "#a").unwrap();
    s.say(":srv BATCH +h chathistory #a").await;
    s.say(&line("batch=h;")).await;
    s.say(":srv BATCH -h").await;
    r.sync(&mut s).await;
    let st = r.app.store.as_ref().unwrap();
    let n = st.page_before("Test", "#a", None, 100).unwrap();
    assert!(!n.iter().any(|l| l.text == "secret"));
}

#[tokio::test]
async fn a_command_that_is_not_sent_is_told_once() {
    let mut r = Rig::new();
    let (_, s) = r.connect().await;
    r.refuse(true);
    cut(&mut r, s).await;
    for c in ["/join #b", "/join #c", "/join #d"] {
        r.app.submit_to(0, c);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.drain();
    let told = r.texts(0);
    let count = |start: &str| told.iter().filter(|t| t.starts_with(start)).count();
    assert_eq!(count("Not connected, so"), 3);
    assert_eq!(count("The connection ended before"), 0);
}
