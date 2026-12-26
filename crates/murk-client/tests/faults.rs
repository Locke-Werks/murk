//! Faults that were found by reading, each pinned by a test that failed first.

mod rig;
use rig::*;

#[tokio::test]
async fn the_read_place_survives_a_restart() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    for c in ["#a", "#b"] {
        s.say(&format!(":murk!u@h JOIN {c}")).await;
        s.say(&format!(
            "@time=2026-01-01T00:00:01.000Z :bob!b@h PRIVMSG {c} :old"
        ))
        .await;
    }
    r.sync(&mut s).await;
    let (a, b) = (
        r.app.find(id, Some("#a")).unwrap(),
        r.app.find(id, Some("#b")).unwrap(),
    );
    r.app.switch(a);
    // One place is kept by leaving the channel, the other by "mark as read".
    r.app.switch(0);
    r.app.mark_read_at(b);
    let places = [a, b].map(|i| r.app.buffers[i].read_marker);
    assert!(places.iter().all(Option::is_some));
    s.say("@time=2026-01-01T00:00:02.000Z :bob!b@h PRIVMSG #a :new")
        .await;
    r.sync(&mut s).await;

    let config = r.app.config.clone();
    let mut again = Rig::with(config, r.app.store.take());
    let (id, _s) = again.connect().await;
    let kept = ["#a", "#b"].map(|c| {
        let i = again.app.buffer_index(id, Some(c));
        again.app.buffers[i].read_marker
    });
    assert_eq!(kept, places);
}

#[tokio::test]
async fn each_conversation_keeps_its_own_draft() {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    s.say(":murk!u@h JOIN #a").await;
    s.say(":murk!u@h JOIN #b").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let b = r.app.find(id, Some("#b")).unwrap();

    r.app.switch(a);
    r.app.editor.insert_str("a secret for a");
    r.app.switch(b);
    assert_eq!(r.app.editor.text(), "");
    r.app.editor.insert_str("for b");
    r.app.switch(a);
    assert_eq!(r.app.editor.text(), "a secret for a");

    // So does a pending reply.
    r.app.buffers[a].reply = Some(murk_client::Reply {
        msgid: "m1".into(),
        sender: "bob".into(),
        text: "hi".into(),
    });
    r.app.switch(b);
    assert_eq!(r.app.current().unwrap().reply, None);
    r.app.switch(a);
    assert!(r.app.current().unwrap().reply.is_some());

    // Buffers move when others open and close; the text stays with its own.
    r.app.submit_to(a, "/close");
    assert_eq!(r.app.current().unwrap().name.as_deref(), Some("#b"));
    assert_eq!(r.app.editor.text(), "for b");
}

#[tokio::test]
async fn ignored_people_raise_no_alert() {
    let mut r = Rig::new();
    r.app.config.ignore = vec!["bob".into()];
    let (id, mut s) = r.in_channel().await;
    s.say(":bob!b@h PRIVMSG #a :murk: hey").await;
    s.say(":bob!b@h PRIVMSG murk :hey").await;
    s.say(":bob!b@h PRIVMSG murk :\x01DCC SEND a.txt 16909060 5000 10\x01")
        .await;
    r.sync(&mut s).await;
    assert_eq!(r.app.alerts, vec![]);
    assert!(!r.app.bell);
    assert_eq!(r.app.find(id, Some("bob")), None);

    s.say(":amy!a@h PRIVMSG #a :murk: hey").await;
    r.sync(&mut s).await;
    assert_eq!(r.app.alerts.len(), 1);
    assert_eq!(r.app.alerts[0].title, "amy in #a");
}
