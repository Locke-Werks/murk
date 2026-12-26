//! Older messages fetched from the server used to appear below the newest line,
//! and paging back after a restart skipped them.

mod rig;
use murk_config::Config;
use murk_core::{Line, LineKind};
use murk_store::Store;
use rig::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn said(minute: u32, batch: &str) -> String {
    format!(
        "@{batch}time=2026-03-01T12:{minute:02}:00.000Z;msgid=m{minute} \
         :bob!b@h PRIVMSG #a :murk m{minute}"
    )
}

/// The chat in a buffer, without joins and notes.
fn chat(r: &Rig, idx: usize) -> Vec<String> {
    r.app.buffers[idx]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Privmsg)
        .map(|l| l.text.trim_start_matches("murk ").to_string())
        .collect()
}

fn names(range: std::ops::Range<u32>) -> Vec<String> {
    range.map(|i| format!("m{i}")).collect()
}

/// In #a on a server that keeps history, with m20 and m21 said since the join.
/// Nothing here asks for a sync: its PONG would pay into the flood limit.
async fn with_history(r: &mut Rig) -> (usize, Server) {
    let (id, mut s) = r.connect().await;
    s.say(":srv CAP murk NEW :batch chathistory message-tags server-time")
        .await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP murk ACK :batch chathistory message-tags server-time")
        .await;
    s.say("@time=2026-03-01T12:19:00.000Z :murk!u@h JOIN #a")
        .await;
    assert_eq!(
        s.until("CHATHISTORY").await.unwrap(),
        "CHATHISTORY LATEST #a * 50"
    );
    for m in 20..22 {
        s.say(&said(m, "")).await;
    }
    r.pump(|a| {
        a.find(id, Some("#a"))
            .is_some_and(|i| a.buffers[i].find_msgid("m21").is_some())
    })
    .await;
    (r.app.find(id, Some("#a")).unwrap(), s)
}

async fn answer(r: &mut Rig, s: &mut Server, minutes: std::ops::Range<u32>) {
    s.say(":srv BATCH +h chathistory #a").await;
    for m in minutes {
        s.say(&said(m, "batch=h;")).await;
    }
    s.say(":srv BATCH -h").await;
    s.say(":irc.example NOTICE murk :answered").await;
    let seen = |a: &murk_client::App| {
        a.buffers[0]
            .lines
            .iter()
            .filter(|l| l.text == "answered")
            .count()
    };
    let before = seen(&r.app);
    r.pump(|a| seen(a) > before).await;
}

#[tokio::test]
async fn history_fetched_from_the_server_stands_above_what_is_shown() {
    let mut r = Rig::new();
    let (a, mut s) = with_history(&mut r).await;
    r.app.switch(a);
    r.app.switch(0);
    r.app.alerts.clear();
    assert_eq!(chat(&r, a), names(20..22));

    r.app.load_older_in(a);
    s.until("CHATHISTORY").await.unwrap();
    answer(&mut r, &mut s, 10..15).await;
    let mut want = names(10..15);
    want.extend(names(20..22));
    assert_eq!(
        chat(&r, a),
        want,
        "older messages are not above the newer ones"
    );

    // The next page overlaps the first by one message.
    r.app.load_older_in(a);
    s.until("CHATHISTORY").await.unwrap();
    answer(&mut r, &mut s, 5..11).await;
    let mut want = names(5..15);
    want.extend(names(20..22));
    assert_eq!(chat(&r, a), want, "the second page is out of place");

    // None of it is news.
    assert_eq!(r.app.buffers[a].unread, 0);
    assert!(!r.app.buffers[a].highlighted);
    assert!(r.app.alerts.is_empty());
}

#[tokio::test]
async fn history_is_asked_for_before_a_first_line_that_has_no_msgid() {
    let mut r = Rig::new();
    let (a, mut s) = with_history(&mut r).await;
    assert_eq!(r.app.buffers[a].lines[0].kind, LineKind::Join);
    r.app.load_older_in(a);
    let asked = s.until("CHATHISTORY").await.unwrap();
    assert!(
        asked.starts_with("CHATHISTORY BEFORE #a "),
        "asked for the newest messages again: {asked}"
    );
}

fn logged(minute: u32) -> Line {
    let time: SystemTime = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + 60 * minute as u64);
    Line {
        network: 1,
        buffer: Some("#a".into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: format!("m{minute}"),
        time,
        msgid: Some(format!("m{minute}")),
        own: false,
        highlight: false,
        history: false,
        reply_to: None,
    }
}

/// A log as earlier versions left it: the older messages were written last.
#[tokio::test]
async fn history_pages_from_the_log_stay_in_order_after_a_restart() {
    let store = Store::in_memory().unwrap();
    for m in (10..16).chain(0..10) {
        store.insert("Test", &logged(m)).unwrap();
    }
    let mut config = Config {
        networks: vec![network("Test")],
        ..Default::default()
    };
    config.ui.scrollback_page = 4;
    let mut r = Rig::with(config, Some(store));
    let (id, _s) = r.connect().await;
    let a = r.app.buffer_index(id, Some("#a"));
    assert_eq!(chat(&r, a), names(12..16));
    for _ in 0..4 {
        r.app.load_older_in(a);
    }
    assert_eq!(
        chat(&r, a),
        names(0..16),
        "paging back lost or moved messages"
    );
}
