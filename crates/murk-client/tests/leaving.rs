//! Messages still on their way out when the connection ends. Each is either written
//! once or waits in the outbox.

mod rig;
use murk_client::Delivery;
use murk_core::{Command, ConnState, NetworkId};
use rig::*;
use std::time::Duration;

/// Twenty lines typed at once in #a.
async fn twenty(r: &mut Rig, quiet: bool) -> (NetworkId, usize, Server) {
    r.app.options.quiet_outbox = quiet;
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
    for quiet in [true, false] {
        suspended(quiet).await;
    }
}

async fn suspended(quiet: bool) {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r, quiet).await;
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
    for (close, quiet) in [(false, true), (false, false), (true, true), (true, false)] {
        let mut r = Rig::new();
        let (id, _, mut s) = twenty(&mut r, quiet).await;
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
    for quiet in [true, false] {
        lost(quiet).await;
    }
}

async fn lost(quiet: bool) {
    let mut r = Rig::new();
    let (_, a, mut s) = twenty(&mut r, quiet).await;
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
    let (_, a, mut s) = twenty(&mut r, true).await;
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
    let (_, a, mut s) = twenty(&mut r, true).await;
    let last = r.app.send_tracked(a, "line 20").unwrap();
    r.drain();
    assert_eq!(r.app.delivery(last), Some(Delivery::Waiting));
    for i in 0..20 {
        r.until(&mut s, &format!("PRIVMSG #a :line {i}")).await;
    }
    r.pump(|p| p.delivery(last) == Some(Delivery::Sent)).await;
}

fn notes(r: &Rig, start: &str) -> Vec<String> {
    let lines = r.app.buffers.iter().flat_map(|b| &b.lines);
    lines
        .filter_map(|l| l.text.strip_prefix(start))
        .map(String::from)
        .collect()
}

/// Twenty lines typed, the program closed, and started again.
async fn closed() -> (Vec<String>, Rig) {
    let mut r = Rig::new();
    let (_, _, mut s) = twenty(&mut r, false).await;
    r.app.submit_quit();
    let sent = typed(&rest_of(&mut s).await);
    down(&mut r).await;
    let store = r.app.store.take();
    let mut r = Rig::with(r.app.config.clone(), store);
    r.app.rejoin = true;
    (sent, r)
}

#[tokio::test(start_paused = true)]
async fn closing_keeps_the_rest_for_the_next_start() {
    let (first, mut r) = closed().await;
    let id = r.app.connect("Test").unwrap();
    let left = all()[first.len()..].to_vec();
    assert_eq!(notes(&r, "This is still waiting to be sent: "), left);
    let mut s = r.accept().await;
    let before = r.until(&mut s, "JOIN #a").await;
    assert_eq!(before, "JOIN #a");
    r.sync(&mut s).await;
    assert_eq!(waiting(&r), left, "sent before we were in the channel");
    s.say(":murk!u@h JOIN #a").await;
    let mut second = Vec::new();
    while second.len() < left.len() {
        let l = r.until(&mut s, "PRIVMSG").await;
        second.extend(typed(&[l]));
    }
    assert_eq!(second, left);
    r.sync(&mut s).await;
    assert!(r.app.outbox.is_empty());
    let a = r.app.find(id, Some("#a")).unwrap();
    // The log had the first ones.
    assert_eq!(shown(&r, a), all());
    let store = r.app.store.as_ref().unwrap();
    assert!(store.unsent("Test").unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn what_waited_too_long_is_only_shown_at_the_next_start() {
    let (first, mut r) = closed().await;
    r.app.options.queue_age = Duration::ZERO;
    r.app.connect("Test").unwrap();
    let mut s = r.accept().await;
    s.say(":murk!u@h JOIN #a").await;
    let sent = s.sent().await;
    r.drain();
    r.app.tick();
    assert_eq!(typed(&sent), [""; 0]);
    assert!(r.app.outbox.iter().all(|q| q.expired));
    let told = notes(&r, "Not sent, it waited more than 0 minutes: ");
    assert_eq!(told, all()[first.len()..]);
    let store = r.app.store.as_ref().unwrap();
    assert!(store.unsent("Test").unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_message_waiting_for_its_turn_can_be_seen() {
    let mut r = Rig::new();
    let (_, a, _s) = twenty(&mut r, false).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.drain();
    r.app.tick();
    r.app.tick();
    r.app.tick();
    // Once, and not again while some still wait.
    let left = 20 - shown(&r, a).len();
    let told = format!("{left} messages will be sent when their turn comes");
    let about = |r: &Rig| r.texts(a).iter().filter(|t| t.contains("turn")).count();
    assert!(r.texts(a).contains(&told.as_str()));
    tokio::time::sleep(Duration::from_secs(5)).await;
    r.drain();
    r.app.tick();
    assert!(shown(&r, a).len() > 20 - left);
    assert_eq!(about(&r), 1);
    // When all are out, the next one that has to wait is told of again.
    tokio::time::sleep(Duration::from_secs(60)).await;
    r.drain();
    r.app.tick();
    assert_eq!(shown(&r, a), all());
    for i in 0..10 {
        r.app.submit_to(a, &format!("more {i}"));
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.drain();
    r.app.tick();
    r.app.tick();
    assert_eq!(about(&r), 2);
}

#[tokio::test(start_paused = true)]
async fn a_line_broken_off_is_pointed_out() {
    let mut r = Rig::new();
    r.app.rejoin = true;
    r.room(64);
    let (id, s) = r.in_channel().await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let text = "too long for what the connection takes at once ".repeat(4);
    r.app.submit_to(a, text.trim());
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(s);
    down(&mut r).await;
    let told = notes(
        &r,
        "The connection ended while this was being sent, so it may not have arrived: ",
    );
    assert_eq!(told, [text.trim()]);
    r.app.reconnect_now(None);
    let mut s = r.accept().await;
    s.say(":murk!u@h JOIN #a").await;
    let sent = s.sent().await;
    assert_eq!(typed(&sent), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_removed_network_takes_its_waiting_messages_along() {
    let (_, mut r) = closed().await;
    r.app.connect("Test").unwrap();
    assert!(!r.app.outbox.is_empty());
    r.app.remove_network("Test").unwrap();
    assert!(r.app.outbox.is_empty());
    let store = r.app.store.as_ref().unwrap();
    assert!(store.unsent("Test").unwrap().is_empty());
}
