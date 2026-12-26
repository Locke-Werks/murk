//! Lines typed without a connection used to vanish.

mod rig;
use murk_core::{ConnState, NetworkId};
use rig::*;
use std::time::Duration;

/// In #a, then cut off, with no way back yet.
async fn cut_off(r: &mut Rig) -> (NetworkId, usize) {
    let (id, s) = r.in_channel().await;
    let a = r.app.find(id, Some("#a")).unwrap();
    drop(s);
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == ConnState::Disconnected)
    })
    .await;
    r.refuse(true);
    (id, a)
}

async fn back(r: &mut Rig, id: NetworkId) -> Server {
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.refuse(false);
    r.app.reconnect_now(Some(id));
    r.accept().await
}

/// The next `n` messages. Not `Server::sent`: the answer to its PING overtakes
/// them, and pays into the same flood limit.
async fn said(s: &mut Server, n: usize) -> Vec<String> {
    let mut v = Vec::new();
    while v.len() < n {
        let l = s.until("").await.expect("hung up");
        if l.contains("PRIVMSG") {
            v.push(l);
        }
    }
    v
}

#[tokio::test]
async fn lines_typed_while_disconnected_are_sent_after_the_reconnect() {
    let mut r = Rig::new();
    let (id, a) = cut_off(&mut r).await;
    r.app.submit_to(a, "one");
    r.app.submit_to(a, "/me two");
    r.app.submit_to(0, "/msg bob three");
    assert!(
        r.texts(a).iter().any(|t| t.contains("one")),
        "nothing says what became of the line: {:?}",
        r.texts(a)
    );

    let mut s = back(&mut r, id).await;
    // The channel was not on the list the network was added with.
    assert_eq!(said(&mut s, 1).await, ["PRIVMSG bob three"]);
    assert_eq!(s.until("JOIN").await.unwrap(), "JOIN #a");
    // Once back in the channel, in the order they were typed.
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    assert_eq!(
        said(&mut s, 2).await,
        ["PRIVMSG #a one", "PRIVMSG #a :\x01ACTION two\x01"]
    );
    assert!(r.app.outbox.is_empty());
}

#[tokio::test]
async fn a_line_that_waited_too_long_is_not_sent() {
    let mut r = Rig::new();
    let (id, a) = cut_off(&mut r).await;
    for t in ["old", "dropped", "new"] {
        r.app.submit_to(a, t);
    }
    r.app.outbox[0].time -= Duration::from_secs(601);
    r.app.drop_queued(r.app.outbox[1].id);
    r.app.tick();
    assert!(r.app.outbox[0].expired);
    let notes = r.texts(a).iter().filter(|t| t.contains("old")).count();
    assert_eq!(notes, 2, "{:?}", r.texts(a));

    let mut s = back(&mut r, id).await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    assert_eq!(said(&mut s, 1).await, ["PRIVMSG #a new"]);
    // It is still there to be sent on purpose.
    r.app.send_queued(r.app.outbox[0].id);
    assert_eq!(said(&mut s, 1).await, ["PRIVMSG #a old"]);
    assert!(r.app.outbox.is_empty());
}

#[tokio::test]
async fn a_queued_reply_is_still_a_reply() {
    let mut r = Rig::new();
    let (id, a) = cut_off(&mut r).await;
    r.app.reply_in(a, "m1", "yes");
    let mut s = back(&mut r, id).await;
    s.say(":srv CAP murk NEW :message-tags").await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP murk ACK :message-tags").await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    assert_eq!(said(&mut s, 1).await, ["@+draft/reply=m1 PRIVMSG #a yes"]);
}
