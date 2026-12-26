//! Servers that do not let us in.

use crate::config::NetworkConfig;
use crate::event::{Command, ConnState};
use crate::link_tests::{Rig, config, quick, soon};
use crate::session::Session;
use murk_proto::Message;
use std::time::Duration;

const HOUR: u64 = 3_600_000;

fn started(change: impl Fn(&mut NetworkConfig)) -> (Session, Vec<String>) {
    let mut c = config(quick());
    change(&mut c);
    let mut s = Session::new(1, c);
    let sent = s.start().send.iter().map(Message::to_wire).collect();
    (s, sent)
}

#[test]
fn the_nick_stands_in_for_a_name_that_was_left_empty() {
    for empty in ["", "  "] {
        let (_, sent) = started(|c| {
            c.realname = empty.into();
            c.username = empty.into();
            c.password = Some(String::new());
        });
        assert_eq!(sent, ["CAP LS 302", "NICK murk", "USER murk 0 * murk"]);
    }
    let (_, sent) = started(|c| c.realname = "Ann Example".into());
    assert_eq!(sent[2], "USER murk 0 * :Ann Example");
}

#[tokio::test(start_paused = true)]
async fn what_the_server_does_not_accept_is_not_sent_again() {
    for (line, detail) in [
        (
            ":srv 461 murk USER :Not enough parameters",
            "The server refused the user name or real name: Not enough parameters",
        ),
        (
            ":srv 468 murk :Your username is invalid.",
            "The server refused the user name or real name: Your username is invalid.",
        ),
        (
            ":srv 431 * :No nickname given",
            "The server refused the nickname: No nickname given",
        ),
    ] {
        let mut r = Rig::new(quick());
        let mut s = r.open().await;
        s.say(line).await;
        let why = r.state(ConnState::Disconnected).await;
        assert_eq!(why.as_deref(), Some(detail));
        assert_eq!(soon(s.until("nothing")).await, None, "still connected");
        r.engine.network_changed();
        r.engine.reconnect_now(None);
        r.no_connection_for(HOUR).await;
        // Other settings are another matter, and so is asking for it.
        let mut c = config(quick());
        c.realname = "Ann".into();
        r.engine.reconfigure(r.id, c);
        r.open().await.say(line).await;
        r.state(ConnState::Disconnected).await;
        r.engine.send(r.id, Command::Connect);
        r.accept().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_wrong_password_is_told_when_the_server_hangs_up() {
    let mut r = Rig::new(quick());
    let mut s = r.open().await;
    s.say(":srv 464 murk :Password incorrect").await;
    s.say("ERROR :Closing Link").await;
    drop(s);
    let why = r.state(ConnState::Disconnected).await;
    let detail = "The server refused the password: Password incorrect";
    assert_eq!(why.as_deref(), Some(detail));
    r.no_connection_for(HOUR).await;
}

/// Some bouncers ask for the password that way and wait for it.
#[tokio::test(start_paused = true)]
async fn a_password_can_be_given_afterwards() {
    let mut r = Rig::new(quick());
    let mut s = r.open().await;
    s.say(":srv 464 murk :Password required").await;
    r.engine
        .send(r.id, Command::Raw("PASS ann:secret".to_string()));
    soon(s.until("PASS ann:secret")).await.unwrap();
    s.say(":srv 001 murk :Welcome").await;
    r.state(ConnState::Connected).await;
    drop(s);
    let why = r.state(ConnState::Disconnected).await;
    assert_eq!(why.as_deref(), Some("connection closed"));
    // As after any other loss.
    tokio::time::timeout(Duration::from_secs(120), r.incoming.recv())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_nick_is_not_varied_for_ever() {
    for (code, again) in [("432", false), ("433", true)] {
        let mut r = Rig::new(quick());
        let mut s = r.open().await;
        let mut tried = 0;
        s.say(&format!(":srv {code} * murk :Not this one")).await;
        while let Some(nick) = soon(s.until("NICK")).await {
            tried += 1;
            assert!(tried < 20, "{code}: goes on for ever");
            let nick = &nick["NICK ".len()..];
            s.say(&format!(":srv {code} * {nick} :Not this one")).await;
        }
        assert!(tried > 2, "{code}: gave up after {tried}");
        let why = r.state(ConnState::Disconnected).await;
        let detail = "The server refused the nickname: Not this one";
        assert_eq!(why.as_deref(), Some(detail));
        // Whoever has the nick now may leave.
        let hour = Duration::from_millis(HOUR);
        let next = tokio::time::timeout(hour, r.incoming.recv()).await;
        assert_eq!(next.is_ok(), again, "{code}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_nick_that_was_replaced_does_not_end_the_attempts() {
    let mut r = Rig::new(quick());
    let mut s = r.open().await;
    s.say(":srv 432 * murk :Held by services").await;
    soon(s.until("NICK")).await.unwrap();
    s.say("ERROR :Server is full").await;
    drop(s);
    let why = r.state(ConnState::Disconnected).await.unwrap();
    assert!(!why.contains("nickname"), "{why}");
    let next = tokio::time::timeout(Duration::from_millis(HOUR), r.incoming.recv());
    assert!(next.await.is_ok());
}

/// The longer ones are refused for their length, but the first may be free again.
#[tokio::test(start_paused = true)]
async fn a_nick_in_use_is_tried_again_whatever_came_after() {
    let mut r = Rig::new(quick());
    let mut s = r.open().await;
    s.say(":srv 433 * murk :In use").await;
    while soon(s.until("NICK")).await.is_some() {
        s.say(":srv 432 * murk :Too long").await;
    }
    r.state(ConnState::Disconnected).await;
    let next = tokio::time::timeout(Duration::from_millis(HOUR), r.incoming.recv());
    assert!(next.await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_refusal_after_the_welcome_ends_nothing() {
    let mut r = Rig::new(quick());
    let mut s = r.accept().await;
    s.say(":srv 461 murk USER :Not enough parameters").await;
    s.say(":srv 432 murk a.b :Erroneous Nickname").await;
    s.say("PING :still-here").await;
    assert!(soon(s.until("PONG")).await.is_some());
}
