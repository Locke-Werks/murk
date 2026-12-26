//! Faults that were found by reading, each pinned by a test that failed first.

mod rig;
use rig::*;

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
