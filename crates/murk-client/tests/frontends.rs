//! What a frontend needs that shows several conversations, or none, and whose
//! process the system may stop at any time.

mod rig;
use rig::*;

#[tokio::test]
async fn suspend_keeps_the_read_place_and_resume_reconnects() {
    let mut r = Rig::new();
    r.app.rejoin = true;
    let (id, mut s) = r.connect().await;
    s.say(":murk!u@h JOIN #a").await;
    s.say(":murk!u@h JOIN #left").await;
    s.say(":murk!u@h PART #left").await;
    s.say(":bob!b@h PRIVMSG #a :hello").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);

    let down = tokio::spawn(r.app.suspend());
    assert!(s.until("QUIT").await.is_some());
    drop(s);
    soon(down).await.unwrap();
    r.drain();
    let last = r.app.buffers[a].lines.back().unwrap().time;
    assert_eq!(r.app.buffers[a].read_marker, Some(last));
    assert!(!r.app.buffers[a].joined);

    // The log can be closed in between, and nothing connects behind our back.
    let store = r.app.store.take();
    r.app.network_changed();
    r.app.reconnect_now(None);
    r.no_connection().await;
    r.app.store = store;
    r.app.resume();
    let mut s = r.accept().await;
    // Channels that were open are joined again, and the one we left is not.
    assert_eq!(s.until("JOIN").await.unwrap(), "JOIN #a");
    assert!(!s.sent().await.iter().any(|l| l.starts_with("JOIN")));
}

#[tokio::test]
async fn conversations_on_screen_do_not_count_as_unread() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    for c in ["#a", "#b", "#c"] {
        s.say(&format!(":murk!u@h JOIN {c}")).await;
    }
    r.sync(&mut s).await;
    let at = |r: &Rig, n: &str| r.app.find(id, Some(n)).unwrap();
    let view = |n: &str| (id, Some(n.to_string()));
    r.app.set_views(Some(vec![view("#a"), view("#b")]));
    for c in ["#a", "#b", "#c"] {
        s.say(&format!(":bob!b@h PRIVMSG {c} :hi murk")).await;
    }
    r.sync(&mut s).await;
    let unread = |r: &Rig| ["#a", "#b", "#c"].map(|n| r.app.buffers[at(r, n)].unread);
    assert_eq!(unread(&r), [0, 0, 1]);

    // Leaving the screen keeps the place; nothing on screen counts everything.
    r.app.set_views(Some(vec![]));
    let b = &r.app.buffers[at(&r, "#b")];
    assert_eq!(b.read_marker, Some(b.lines.back().unwrap().time));
    s.say(":bob!b@h PRIVMSG #b :again").await;
    r.sync(&mut s).await;
    assert_eq!(unread(&r), [0, 1, 1]);

    // Pointing commands at a buffer is not reading it.
    r.app.switch(at(&r, "#c"));
    assert_eq!(unread(&r), [0, 1, 1]);
    r.app.set_views(Some(vec![view("#c")]));
    assert_eq!(unread(&r), [0, 1, 0]);
}

#[tokio::test]
async fn acting_on_a_conversation_does_not_switch_to_it() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    s.say(":srv 353 murk = #a :murk bob").await;
    s.say(":murk!u@h JOIN #a").await;
    s.say(":murk!u@h JOIN #b").await;
    s.say(":bob!b@h PRIVMSG #a :hello").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let b = r.app.find(id, Some("#b")).unwrap();
    r.app.switch(b);

    assert_eq!(r.app.completions_in(a, "bo"), ["bob"]);
    assert!(r.app.completions_in(b, "bo").is_empty());
    r.app.submit_to(a, "one");
    r.app.reply_in(a, "id", "two");
    assert_eq!(s.until("PRIVMSG").await.unwrap(), "PRIVMSG #a one");
    assert_eq!(s.until("PRIVMSG").await.unwrap(), "PRIVMSG #a two");
    assert_eq!(r.app.active, b);
    // Looking for a conversation does not create it.
    let n = r.app.buffers.len();
    assert_eq!(r.app.find(id, Some("#nowhere")), None);
    assert_eq!(r.app.buffers.len(), n);
}
