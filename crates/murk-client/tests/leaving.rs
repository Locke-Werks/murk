//! Messages still on their way out when the connection ends. Each is either written
//! once or waits in the outbox.

mod rig;
use murk_client::Delivery;
use murk_core::{Command, ConnState, NetworkId};
use rig::*;
use std::time::Duration;

/// Twenty lines typed at once in #a.
async fn twenty(r: &mut Rig) -> (NetworkId, usize, Server) {
    r.app.options.quiet_outbox = true;
    r.app.rejoin = true;
    let (id, s) = r.in_channel().await;
    let a = r.app.find(id, Some("#a")).unwrap();
    for i in 0..20 {
        r.app.submit_to(a, &format!("line {i}"));
    }
    (id, a, s)
}

/// Everything the client writes until it hangs up.
async fn rest_of(s: &mut Server) -> Vec<String> {
    let mut got = Vec::new();
    while let Some(l) = s.until("").await {
        got.push(l);
    }
    got
}

fn typed(lines: &[String]) -> Vec<String> {
    let text = |l: &String| l.strip_prefix("PRIVMSG #a ").map(|t| t.replace(':', ""));
    lines.iter().filter_map(text).collect()
}

fn waiting(r: &Rig) -> Vec<String> {
    r.app.outbox.iter().map(|q| q.text.clone()).collect()
}

fn shown(r: &Rig, idx: usize) -> Vec<String> {
    let lines = r.app.buffers[idx].lines.iter();
    lines
        .filter(|l| l.text.starts_with("line "))
        .map(|l| l.text.clone())
        .collect()
}

fn all() -> Vec<String> {
    (0..20).map(|i| format!("line {i}")).collect()
}

async fn down(r: &mut Rig) {
    let off = |n: &murk_client::Network| n.state == ConnState::Disconnected;
    r.pump(|a| a.networks.values().all(off)).await;
}

#[tokio::test(start_paused = true)]
async fn a_suspend_loses_no_line_and_repeats_none() {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r).await;
    let start = tokio::time::Instant::now();
    let done = tokio::spawn(r.app.suspend());
    let sent = rest_of(&mut s).await;
    done.await.unwrap();
    assert!(start.elapsed() <= Duration::from_secs(2));
    r.drain();
    assert!(sent.last().unwrap().starts_with("QUIT"), "{sent:?}");
    let first = typed(&sent);
    assert!(!first.is_empty() && first.len() < 20);
    assert_eq!(shown(&r, a), first, "shown as said but not written");
    assert_eq!([first.clone(), waiting(&r)].concat(), all());
    assert!(r.app.outbox.iter().all(|q| !q.expired));

    r.app.resume();
    let mut s = r.accept().await;
    r.until(&mut s, "JOIN #a").await;
    s.say(":murk!u@h JOIN #a").await;
    let mut second = Vec::new();
    while second.len() < 20 - first.len() {
        let l = r.until(&mut s, "PRIVMSG").await;
        second.extend(typed(&[l]));
    }
    assert_eq!([first, second].concat(), all());
    r.sync(&mut s).await;
    assert!(r.app.outbox.is_empty());
    assert_eq!(shown(&r, a), all());
}

#[tokio::test(start_paused = true)]
async fn leaving_right_after_signing_in_still_says_goodbye() {
    let mut r = Rig::new();
    r.app.options.quiet_outbox = true;
    let net = &mut r.app.config.networks[0];
    net.autojoin = (0..40).map(|i| format!("#channel{i}")).collect();
    net.perform = (0..10).map(|i| format!("MODE murk +{i}")).collect();
    let (id, mut s) = r.connect().await;
    let bob = r.app.buffer_index(id, Some("bob"));
    r.app.submit_to(bob, "one");
    r.app.submit_to(bob, "two");
    let done = tokio::spawn(r.app.suspend());
    let sent = rest_of(&mut s).await;
    done.await.unwrap();
    r.drain();
    assert!(sent.last().unwrap().starts_with("QUIT"), "{sent:?}");
    let went = sent.iter().filter(|l| l.starts_with("PRIVMSG bob")).count();
    assert_eq!(went + r.app.outbox.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn disconnecting_and_closing_keep_what_was_not_written() {
    for close in [false, true] {
        let mut r = Rig::new();
        let (id, _, mut s) = twenty(&mut r).await;
        let start = tokio::time::Instant::now();
        if close {
            r.app.submit_quit();
        } else {
            let bye = Command::Disconnect { reason: None };
            r.app.engine.send(id, bye);
        }
        let sent = rest_of(&mut s).await;
        assert!(start.elapsed() <= Duration::from_secs(8));
        down(&mut r).await;
        assert!(sent.last().unwrap().starts_with("QUIT"), "{sent:?}");
        // As many as before there was anything to put them back.
        assert!(typed(&sent).len() >= 5, "{sent:?}");
        assert_eq!([typed(&sent), waiting(&r)].concat(), all());
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_gives_back_what_was_not_written() {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r).await;
    s.until("PRIVMSG").await.unwrap();
    drop(s);
    down(&mut r).await;
    let written = shown(&r, a);
    let (mut back, mut unsure) = (Vec::new(), Vec::new());
    for q in &r.app.outbox {
        let list = if q.expired { &mut unsure } else { &mut back };
        list.push(q.text.clone());
    }
    assert!(unsure.len() <= 1);
    assert_eq!([written, unsure, back].concat(), all());
}

#[tokio::test(start_paused = true)]
async fn typed_while_leaving_waits_as_well() {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r).await;
    let done = tokio::spawn(r.app.suspend());
    tokio::task::yield_now().await;
    let late = r.app.send_tracked(a, "line 20").unwrap();
    assert_eq!(r.app.delivery(late), Some(Delivery::Waiting));
    rest_of(&mut s).await;
    done.await.unwrap();
    // The engine hands it back when it comes to it.
    tokio::time::sleep(Duration::from_millis(1)).await;
    r.drain();
    assert_eq!(waiting(&r).last().unwrap(), "line 20");
    assert_eq!(r.app.delivery(late), Some(Delivery::Waiting));
}

#[tokio::test(start_paused = true)]
async fn a_message_is_sent_when_it_is_written() {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r).await;
    let last = r.app.send_tracked(a, "line 20").unwrap();
    r.drain();
    assert_eq!(r.app.delivery(last), Some(Delivery::Waiting));
    for i in 0..20 {
        r.until(&mut s, &format!("PRIVMSG #a :line {i}")).await;
    }
    r.pump(|p| p.delivery(last) == Some(Delivery::Sent)).await;
}
