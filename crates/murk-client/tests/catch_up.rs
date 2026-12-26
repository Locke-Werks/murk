//! What was said while we were away, fetched from the last logged message on.

mod rig;
use murk_client::{CatchUp, Progress};
use murk_config::Config;
use murk_core::{Line, LineKind, NetworkId, Reason};
use murk_store::{GapReason, Store};
use rig::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CAPS: &str = "batch draft/chathistory message-tags server-time draft/read-marker";

/// Half an hour ago, so that nothing is dated ahead.
fn at(minute: u64) -> SystemTime {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let hour = now.as_secs() / 60 - 60;
    UNIX_EPOCH + Duration::from_secs((hour + minute) * 60)
}

fn stamp(minute: u64) -> String {
    murk_core::time::format(at(minute))
}

fn logged(buffer: &str, minute: u64) -> Line {
    Line {
        network: 1,
        buffer: Some(buffer.into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text: format!("m{minute}"),
        time: at(minute),
        msgid: Some(format!("{buffer}-{minute}")),
        own: false,
        highlight: false,
        history: false,
        reply_to: None,
    }
}

fn store(lines: &[(&str, u64)]) -> Store {
    let s = Store::in_memory().unwrap();
    for (b, m) in lines {
        s.insert("Test", &logged(b, *m)).unwrap();
    }
    s
}

fn rig(store: Store, c: CatchUp) -> Rig {
    let config = Config {
        networks: vec![network("Test")],
        ..Default::default()
    };
    let mut r = Rig::with(config, Some(store));
    r.app.options.catch_up = Some(c);
    r
}

fn pages(page: u32) -> CatchUp {
    CatchUp {
        page,
        ..Default::default()
    }
}

/// Answer the open question about `buffer` with one message per minute given.
async fn answer(s: &mut Server, buffer: &str, minutes: &[u64]) {
    s.say(&format!(":srv BATCH +h chathistory {buffer}")).await;
    for m in minutes {
        let to = if buffer.starts_with('#') {
            buffer
        } else {
            "murk"
        };
        s.say(&format!(
            "@batch=h;time={};msgid={buffer}-{m} :bob!b@h PRIVMSG {to} :m{m}",
            stamp(*m)
        ))
        .await;
    }
    s.say(":srv BATCH -h").await;
}

async fn no_targets(r: &mut Rig, s: &mut Server) {
    r.until(s, "CHATHISTORY TARGETS").await;
    s.say(":srv BATCH +t draft/chathistory-targets").await;
    s.say(":srv BATCH -t").await;
}

fn chat(r: &Rig, id: NetworkId, name: &str) -> Vec<String> {
    let i = r.app.find(id, Some(name)).unwrap();
    let lines = r.app.buffers[i].lines.iter();
    lines
        .filter(|l| l.kind == LineKind::Privmsg)
        .map(|l| l.text.clone())
        .collect()
}

async fn caught_up(r: &mut Rig, id: NetworkId) {
    r.pump(|a| !a.catching_up(Some(id))).await;
}

#[tokio::test(start_paused = true)]
async fn pages_follow_the_last_logged_message() {
    let mut r = rig(store(&[("#a", 1), ("#a", 2)]), pages(2));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    let ask = r.until(&mut s, "CHATHISTORY").await;
    assert!(ask.starts_with(&format!("CHATHISTORY TARGETS timestamp={}", stamp(2))));
    s.say(":srv BATCH +t draft/chathistory-targets").await;
    s.say(":srv BATCH -t").await;

    s.say(":murk!u@h JOIN #a").await;
    let ask = r.until(&mut s, "CHATHISTORY").await;
    assert_eq!(ask, "CHATHISTORY AFTER #a msgid=#a-2 2");
    // Said while the pages come in: it belongs below them.
    s.say(&format!(
        "@time={};msgid=#a-9 :bob!b@h PRIVMSG #a :m9",
        stamp(9)
    ))
    .await;
    answer(&mut s, "#a", &[3, 4]).await;
    let ask = r.until(&mut s, "CHATHISTORY").await;
    assert_eq!(ask, "CHATHISTORY AFTER #a msgid=#a-4 2");
    r.drain();
    let a = r.app.find(id, Some("#a")).unwrap();
    assert_eq!(r.app.progress(id, "#a"), Some(&Progress::Asked { got: 2 }));
    assert_eq!(r.app.gaps(a)[0].from, at(4));

    // The server repeats a line we have.
    answer(&mut s, "#a", &[9]).await;
    caught_up(&mut r, id).await;
    assert_eq!(chat(&r, id, "#a"), ["m1", "m2", "m3", "m4", "m9"]);
    assert_eq!(r.app.progress(id, "#a"), Some(&Progress::Done { got: 3 }));
    assert_eq!(r.app.gaps(a), []);
}

#[tokio::test(start_paused = true)]
async fn an_interruption_leaves_a_gap_that_the_next_connection_fills() {
    let mut r = rig(store(&[("#a", 1)]), pages(2));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    r.until(&mut s, "CHATHISTORY AFTER").await;
    s.say(&format!(
        "@time={};msgid=#a-20 :bob!b@h PRIVMSG #a :m20",
        stamp(20)
    ))
    .await;
    answer(&mut s, "#a", &[2, 3]).await;
    r.until(&mut s, "CHATHISTORY AFTER").await;
    r.drain();
    drop(s);

    // A new start of the program: only the log is left.
    let store = r.app.store.take().unwrap();
    let mut r = rig(store, pages(2));
    let id2 = r.app.connect("Test").unwrap();
    assert_eq!(id, id2);
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    let first = r.until(&mut s, "CHATHISTORY").await;
    assert!(
        first.starts_with("CHATHISTORY BETWEEN #a timestamp="),
        "{first}"
    );
    answer(&mut s, "#a", &[3, 4]).await;
    let mut rest = [r.until(&mut s, "CHATHISTORY").await, String::new()];
    // The two ranges take turns, as answers do not say which one they are for.
    let after = rest[0].starts_with("CHATHISTORY AFTER");
    answer(&mut s, "#a", if after { &[] } else { &[5] }).await;
    rest[1] = r.until(&mut s, "CHATHISTORY").await;
    let after = rest[1].starts_with("CHATHISTORY AFTER");
    answer(&mut s, "#a", if after { &[] } else { &[5] }).await;
    caught_up(&mut r, id2).await;
    assert_eq!(chat(&r, id2, "#a"), ["m1", "m2", "m3", "m4", "m5", "m20"]);
    let a = r.app.find(id2, Some("#a")).unwrap();
    assert_eq!(r.app.gaps(a), []);
}

#[tokio::test(start_paused = true)]
async fn too_much_to_fetch_ends_with_the_newest_and_a_gap() {
    let c = CatchUp {
        page: 2,
        max_pages: 1,
        ..Default::default()
    };
    let mut r = rig(store(&[("#a", 1)]), c);
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    r.until(&mut s, "CHATHISTORY AFTER").await;
    answer(&mut s, "#a", &[2, 3]).await;
    assert_eq!(
        r.until(&mut s, "CHATHISTORY").await,
        "CHATHISTORY LATEST #a msgid=#a-3 2"
    );
    answer(&mut s, "#a", &[30, 31]).await;
    caught_up(&mut r, id).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let gap = r.app.gaps(a).remove(0);
    assert_eq!((gap.from, gap.to), (at(3), at(30)));
    assert_eq!(gap.reason, GapReason::Open);

    r.app.fill_gap(gap.id);
    r.until(&mut s, "CHATHISTORY BETWEEN #a").await;
    answer(&mut s, "#a", &[4]).await;
    caught_up(&mut r, id).await;
    assert_eq!(r.app.gaps(a), []);
    assert_eq!(chat(&r, id, "#a"), ["m1", "m2", "m3", "m4", "m30", "m31"]);
}

#[tokio::test(start_paused = true)]
async fn private_messages_are_found_without_a_conversation() {
    let mut r = rig(store(&[("#a", 1)]), pages(50));
    r.app.options.count_missed = true;
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    r.until(&mut s, "CHATHISTORY TARGETS").await;
    s.say(":srv BATCH +t draft/chathistory-targets").await;
    for t in ["bob", "#a"] {
        s.say(&format!(
            "@batch=t :srv CHATHISTORY TARGETS {t} {}",
            stamp(5)
        ))
        .await;
    }
    s.say(":srv BATCH -t").await;
    let ask = r.until(&mut s, "CHATHISTORY").await;
    assert!(ask.starts_with("CHATHISTORY AFTER bob timestamp="), "{ask}");
    answer(&mut s, "bob", &[4, 5]).await;
    caught_up(&mut r, id).await;
    assert_eq!(chat(&r, id, "bob"), ["m4", "m5"]);
    let b = &r.app.buffers[r.app.find(id, Some("bob")).unwrap()];
    assert_eq!((b.unread, b.mentions, b.highlighted), (2, 2, true));
    let missed: Vec<_> = r.app.alerts.iter().map(|a| (a.missed, a.time)).collect();
    assert_eq!(missed, [(true, at(4)), (true, at(5))]);
}

#[tokio::test(start_paused = true)]
async fn what_no_server_kept_is_a_gap_with_its_times() {
    let mut r = rig(store(&[("#a", 1)]), pages(50));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with("server-time message-tags").await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let gaps = r.app.gaps(a);
    assert_eq!(gaps.len(), 1);
    assert_eq!((gaps[0].from, gaps[0].reason), (at(1), GapReason::NotKept));
    assert!(!r.app.catching_up(None));
    assert_eq!(r.app.progress(id, "#a"), None);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_is_told_and_stays_a_gap() {
    let mut r = rig(store(&[("#a", 1)]), pages(50));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    r.until(&mut s, "CHATHISTORY AFTER").await;
    s.say(":srv FAIL CHATHISTORY INVALID_TARGET AFTER #a :Not for you")
        .await;
    caught_up(&mut r, id).await;
    match r.app.progress(id, "#a") {
        Some(Progress::Failed(e)) => {
            assert_eq!(
                (e.reason, e.text.as_str()),
                (Reason::NotAllowed, "Not for you")
            )
        }
        p => panic!("{p:?}"),
    }
    let a = r.app.find(id, Some("#a")).unwrap();
    assert_eq!(r.app.gaps(a)[0].reason, GapReason::Refused);
}

#[tokio::test(start_paused = true)]
async fn the_preferred_conversation_comes_first() {
    let c = CatchUp {
        at_once: 1,
        ..pages(50)
    };
    let mut r = rig(store(&[("#a", 1), ("#b", 1), ("#c", 1)]), c);
    let id = r.app.connect("Test").unwrap();
    r.app.prefer(vec![(id, "#C".into())]);
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    for ch in ["#a", "#b", "#c"] {
        s.say(&format!(":murk!u@h JOIN {ch}")).await;
    }
    r.until(&mut s, "CHATHISTORY AFTER #a").await;
    r.pump(|a| a.progress(id, "#c").is_some()).await;
    answer(&mut s, "#a", &[]).await;
    r.pump(|a| a.progress(id, "#a") == Some(&Progress::Done { got: 0 }))
        .await;
    let next = r.until(&mut s, "CHATHISTORY").await;
    assert!(next.starts_with("CHATHISTORY AFTER #c"), "{next}");
}

#[tokio::test(start_paused = true)]
async fn a_look_fetches_without_joining() {
    let mut config = Config {
        networks: vec![network("Test"), network("Other")],
        ..Default::default()
    };
    config.networks[0].autojoin = vec!["#a".into()];
    let mut r = Rig::with(config, Some(store(&[("#a", 1)])));
    r.app.options.catch_up = Some(pages(50));
    r.app.options.open_views = true;
    r.app
        .store
        .as_ref()
        .unwrap()
        .set_open("Test", "#a", true)
        .unwrap();
    let id = r.app.restore("Test").unwrap();
    let other = r.app.restore("Other").unwrap();
    assert_eq!(chat(&r, id, "#a"), ["m1"]);
    r.no_connection().await;

    r.app.refresh(&[id]);
    assert!(r.app.catching_up(Some(id)) && !r.app.catching_up(Some(other)));
    let mut s = r.accept_with(CAPS).await;
    r.until(&mut s, "CHATHISTORY TARGETS").await;
    s.say(":srv BATCH +t draft/chathistory-targets").await;
    s.say(":srv BATCH -t").await;
    // The question about the channel went out before or after; both are fine.
    answer(&mut s, "#a", &[2]).await;
    caught_up(&mut r, id).await;
    assert_eq!(chat(&r, id, "#a"), ["m1", "m2"]);
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.starts_with("JOIN")), "{sent:?}");
    r.no_connection().await;

    r.app.resume();
    assert_eq!(r.until(&mut s, "JOIN").await, "JOIN #a");
}

#[tokio::test(start_paused = true)]
async fn read_places_go_both_ways() {
    let mut r = rig(store(&[("#a", 1), ("#a", 2), ("#a", 3)]), pages(50));
    r.app.options.sync_read = true;
    r.app.options.count_missed = true;
    r.app.set_views(Some(Vec::new()));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    s.say(&format!(":srv MARKREAD #a timestamp={}", stamp(1)))
        .await;
    r.pump(|a| {
        a.find(id, Some("#a"))
            .is_some_and(|i| a.buffers[i].unread == 2)
    })
    .await;
    // Read on another device.
    s.say(&format!(":srv MARKREAD #a timestamp={}", stamp(2)))
        .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.pump(|p| p.buffers[a].unread == 1).await;
    assert_eq!(r.app.buffers[a].read_marker, Some(at(2)));

    r.app.mark_read_at(a);
    let told = r.until(&mut s, "MARKREAD").await;
    assert_eq!(told, format!("MARKREAD #a timestamp={}", stamp(3)));
    // Its echo changes nothing and is not answered.
    s.say(&format!(":srv {told}")).await;
    r.sync(&mut s).await;
    assert!(!s.sent().await.iter().any(|l| l.starts_with("MARKREAD")));
}

#[tokio::test(start_paused = true)]
async fn a_new_device_takes_the_place_the_server_knows() {
    let mut r = rig(store(&[]), pages(50));
    r.app.options.sync_read = true;
    r.app.options.count_missed = true;
    r.app.set_views(Some(Vec::new()));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    no_targets(&mut r, &mut s).await;
    s.say(":murk!u@h JOIN #a").await;
    s.say(&format!(":srv MARKREAD #a timestamp={}", stamp(1)))
        .await;
    s.say(":murk!u@h JOIN #new").await;
    s.say(":srv MARKREAD #new *").await;
    for _ in 0..2 {
        let ask = r.until(&mut s, "CHATHISTORY LATEST").await;
        let name = ask.split(' ').nth(2).unwrap().to_string();
        answer(&mut s, &name, &[1, 2, 3]).await;
    }
    caught_up(&mut r, id).await;
    let unread = |name: &str| r.app.buffers[r.app.find(id, Some(name)).unwrap()].unread;
    assert_eq!((unread("#a"), unread("#new")), (2, 0));
    let sent = s.sent().await;
    assert!(
        !sent.iter().any(|l| l.starts_with("MARKREAD #a")),
        "{sent:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_of_this_happens_unasked() {
    let config = Config {
        networks: vec![network("Test")],
        ..Default::default()
    };
    let mut r = Rig::with(config, Some(store(&[("#a", 1)])));
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    s.say(":murk!u@h JOIN #a").await;
    assert_eq!(
        r.until(&mut s, "CHATHISTORY").await,
        "CHATHISTORY LATEST #a * 50"
    );
    answer(&mut s, "#a", &[2]).await;
    s.say(&format!(":srv MARKREAD #a timestamp={}", stamp(9)))
        .await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.mark_read_at(a);
    let b = &r.app.buffers[a];
    assert_eq!((b.unread, b.highlighted), (0, false));
    assert_eq!(b.read_marker, Some(at(2)));
    assert!(r.app.alerts.is_empty());
    assert!(!s.sent().await.iter().any(|l| l.starts_with("MARKREAD")));
}
