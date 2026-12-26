//! Closing and disconnecting what is not on screen, and deleting from the log.

mod rig;
use murk_client::app::CatchUp;
use murk_config::LogLimit;
use murk_core::{ConnState, Line, LineKind};
use murk_store::{GapReason, SERVER_BUFFER};
use rig::*;
use std::time::{Duration, SystemTime};

const HISTORY: &str = "batch draft/chathistory message-tags server-time";

fn names(r: &Rig) -> Vec<&str> {
    let name = |b: &'_ murk_client::app::Buffer| b.name.is_some();
    r.app
        .buffers
        .iter()
        .filter(|b| name(b))
        .map(|b| b.name.as_deref().unwrap())
        .collect()
}

fn logged(r: &Rig, network: &str, buffer: &str) -> usize {
    let store = r.app.store.as_ref().unwrap();
    store.page(network, buffer, None, 99).unwrap().len()
}

fn old(buffer: &str, text: &str, days: u64) -> Line {
    Line {
        network: 1,
        buffer: Some(buffer.into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: text.into(),
        time: SystemTime::now() - Duration::from_secs(days * 86400),
        msgid: None,
        own: false,
        highlight: false,
        history: false,
        reply_to: None,
    }
}

async fn down(r: &mut Rig) {
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == ConnState::Disconnected)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn another_conversation_is_closed_without_leaving_the_one_shown() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    s.say(":murk!u@h JOIN #b").await;
    s.say(":bob!b@h PRIVMSG murk :hi").await;
    r.sync(&mut s).await;
    let b = r.app.find(id, Some("#b")).unwrap();
    r.app.switch(b);
    r.app.editor.set("half a line".into());

    r.app.close(r.app.find(id, Some("#a")).unwrap());
    assert_eq!(s.until("PART").await.unwrap(), "PART #a");
    r.app.close(r.app.find(id, Some("bob")).unwrap());
    assert_eq!(names(&r), ["#b"]);
    assert_eq!(r.app.current().unwrap().name.as_deref(), Some("#b"));
    assert_eq!(r.app.editor.text(), "half a line");
    assert!(s.sent().await.is_empty());

    r.app.close(99);
    r.app.close(r.app.find(id, None).unwrap());
    assert!(r.app.buffers.is_empty() && r.app.networks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn disconnecting_everything_keeps_what_waits_and_does_not_end_the_program() {
    let mut r = Rig::new();
    let (id, s) = r.in_channel().await;
    r.refuse(true);
    drop(s);
    down(&mut r).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);
    r.app.submit_text("later");
    r.app.disconnect_all();
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.drain();
    assert!(!r.app.quit);
    let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].text.as_str(), kept[0].held), ("later", false));

    // Sent once after connecting by hand, and then no longer kept.
    r.refuse(false);
    r.app.rejoin = true;
    r.app.connect("Test").unwrap();
    let mut s = r.accept().await;
    s.until("JOIN").await.unwrap();
    s.say(":murk!u@h JOIN #a").await;
    assert_eq!(r.until(&mut s, "PRIVMSG").await, "PRIVMSG #a later");
    r.sync(&mut s).await;
    let kept = r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    assert!(kept.is_empty() && r.app.outbox.is_empty());

    r.app.disconnect(id);
    assert!(s.until("QUIT").await.is_some());
    down(&mut r).await;
    assert_eq!(names(&r), ["#a"]);
}

#[tokio::test(start_paused = true)]
async fn a_deleted_log_takes_what_waits_along_and_leaves_the_rest() {
    let mut r = Rig::new();
    r.app.options.keep_unsent = true;
    r.app.options.open_views = true;
    let (id, mut s) = r.in_channel().await;
    s.say(":bob!b@h PRIVMSG #a :secret").await;
    s.say(":bob!b@h PRIVMSG murk :other").await;
    r.sync(&mut s).await;
    drop(s);
    down(&mut r).await;
    r.refuse(true);
    for (name, text) in [("#a", "for a"), ("bob", "for bob")] {
        let i = r.app.find(id, Some(name)).unwrap();
        r.app.switch(i);
        r.app.submit_text(text);
    }
    let bob = r.app.find(id, Some("bob")).unwrap();
    r.app.set_draft(bob, "for later");

    let done = r.app.delete_log("Test", "#A").unwrap();
    assert!(done.messages > 1 && done.erased);
    assert_eq!(logged(&r, "Test", "#a"), 0);
    let a = r.app.find(id, Some("#a")).unwrap();
    assert!(r.app.buffers[a].lines.is_empty());
    let waiting =
        |r: &Rig| -> Vec<String> { r.app.outbox.iter().map(|q| q.text.clone()).collect() };
    assert_eq!(waiting(&r), ["for bob"]);
    let store = r.app.store.as_ref().unwrap();
    assert_eq!(store.unsent("Test").unwrap().len(), 1);
    assert!(store.search("secret", None, None, 9).unwrap().is_empty());
    assert_eq!(store.drafts("Test").unwrap().len(), 1);
    // Still open, also after a restart.
    assert!(
        store
            .open_buffers("Test")
            .unwrap()
            .iter()
            .any(|b| b == "#a")
    );

    // Names are told apart by case in the log, so this is no network of ours.
    assert_eq!(r.app.delete_network_log("test").unwrap().messages, 0);
    assert_eq!(waiting(&r).len(), 1);
    assert!(r.app.delete_network_log("Test").unwrap().messages > 0);
    assert_eq!(
        logged(&r, "Test", "bob") + logged(&r, "Test", SERVER_BUFFER),
        0
    );
    assert!(waiting(&r).is_empty());
    assert!(r.app.buffers.iter().all(|b| b.lines.is_empty()));

    r.app.store = None;
    assert!(r.app.delete_log("Test", "#a").is_err());
}

#[tokio::test(start_paused = true)]
async fn what_was_deleted_is_not_fetched_again_from_the_server() {
    let mut r = Rig::new();
    r.app.options.catch_up = Some(CatchUp::default());
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(HISTORY).await;
    s.say(":murk!u@h JOIN #a").await;
    r.until(&mut s, "CHATHISTORY LATEST #a").await;
    s.say(":srv BATCH +1 chathistory #a").await;
    s.say("@batch=1;msgid=m1 :bob!b@h PRIVMSG #a :secret").await;
    s.say(":srv BATCH -1").await;
    r.sync(&mut s).await;
    r.app.delete_log("Test", "#a").unwrap();
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.load_older_in(a);
    let asked = s.sent().await;
    assert!(!asked.iter().any(|l| l.contains("BEFORE")), "{asked:?}");

    s.say(":murk!u@h PART #a").await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    // Questions like this wait behind everything else.
    tokio::time::sleep(Duration::from_secs(20)).await;
    let asked = r.until(&mut s, "CHATHISTORY").await;
    assert!(
        asked.starts_with("CHATHISTORY AFTER #a timestamp="),
        "{asked}"
    );
}

#[tokio::test]
async fn limits_shorten_only_what_they_are_set_for() {
    let mut r = Rig::new();
    let store = r.app.store.as_ref().unwrap();
    for net in ["Test", "Other"] {
        for days in [1, 10, 100] {
            store.insert(net, &old("#a", "hello", days)).unwrap();
        }
    }
    let ago = |days: u64| SystemTime::now() - Duration::from_secs(days * 86400);
    let open = GapReason::Open;
    store.add_gap("Test", "#a", ago(90), ago(80), open).unwrap();
    store.add_gap("Test", "#a", ago(40), ago(5), open).unwrap();
    assert_eq!(r.app.apply_log_limits(), Ok(0));
    assert_eq!(logged(&r, "Test", "#a"), 3);

    let days = |d| LogLimit {
        max_days: Some(d),
        max_mb: None,
    };
    r.app.config.log.limit = days(50);
    r.app.config.log.network.insert("test".into(), days(30));
    assert_eq!(r.app.apply_log_limits(), Ok(2));
    r.app.config.log.network.insert("test".into(), days(7));
    assert_eq!(r.app.apply_log_limits(), Ok(1));
    assert_eq!(
        (logged(&r, "Test", "#a"), logged(&r, "Other", "#a")),
        (1, 2)
    );
    let gaps = r.app.store.as_ref().unwrap().gaps("Test", "#a").unwrap();
    assert_eq!(gaps.len(), 1);
    let from = gaps[0].from.elapsed().unwrap().as_secs();
    assert!((7 * 86400 - 60..=7 * 86400 + 60).contains(&from));
}
