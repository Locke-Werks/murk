//! What commands and settings do that front ends only pass on.

mod rig;
use murk_client::ViewRequest;
use murk_core::ConnState;
use rig::*;
use std::time::Duration;

const ECHO: &str = "echo-message message-tags server-time";

fn server_page<'a>(r: &'a Rig, start: &str) -> Vec<&'a str> {
    let lines = r.app.buffers[0].lines.iter().map(|l| l.text.as_str());
    lines.filter(|t| t.starts_with(start)).collect()
}

async fn down(r: &mut Rig) {
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == ConnState::Disconnected)
    })
    .await;
}

#[tokio::test]
async fn typing_is_not_told_when_that_is_switched_off() {
    let mut r = Rig::new();
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with("message-tags").await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.submit_text("/query bob");
    let bob = r.app.find(id, Some("bob")).unwrap();
    r.app.config.ui.hide_typing = true;
    r.app.typing_in(a, "hel");
    r.app.config.ui.hide_typing = false;
    r.app.typing_in(bob, "hel");
    let told = r.until(&mut s, "@+typing").await;
    assert!(told.ends_with("TAGMSG bob"), "{told}");
}

#[tokio::test]
async fn messages_with_hidden_words_are_neither_shown_nor_counted() {
    let mut r = Rig::new();
    r.app.config.ui.hidden_words = vec![" Spoiler".into(), "".into()];
    let (id, mut s) = r.in_channel().await;
    s.say(":bob!b@h PRIVMSG #a :murk: a \x02SPOILER\x02, sorry")
        .await;
    s.say(":bob!b@h PRIVMSG murk :spoiler").await;
    s.say(":bob!b@h PRIVMSG #a :spoilers are words of their own")
        .await;
    s.say(":murk!u@h TOPIC #a :spoiler").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    assert_eq!(r.app.buffers[a].unread, 1);
    assert!(r.app.alerts.is_empty());
    assert!(r.app.find(id, Some("bob")).is_none());
    let texts = r.texts(a);
    assert!(!texts.iter().any(|t| t.contains("sorry")), "{texts:?}");
    assert!(texts.contains(&"spoiler"), "a topic is not hidden");
    r.app.switch(a);
    r.app.submit_text("my own spoiler");
    r.pump(|p| {
        p.buffers[a]
            .lines
            .iter()
            .any(|l| l.text == "my own spoiler")
    })
    .await;
}

#[tokio::test]
async fn a_ctcp_question_reads_as_one() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    r.app.submit_text("/ctcp bob ping 123");
    let sent = r.until(&mut s, "PRIVMSG").await;
    assert_eq!(sent, "PRIVMSG bob :\x01PING 123\x01");
    r.sync(&mut s).await;
    assert_eq!(server_page(&r, "CTCP"), ["CTCP PING to bob"]);
    assert!(r.app.find(id, Some("bob")).is_none());

    // On a server that repeats what we say.
    let mut r = Rig::new();
    r.app.connect("Test").unwrap();
    let mut s = r.accept_with(ECHO).await;
    r.app.submit_text("/ctcp bob version");
    r.until(&mut s, "PRIVMSG").await;
    s.say(":murk!u@h PRIVMSG bob :\x01VERSION\x01").await;
    s.say(":bob!b@h NOTICE murk :\x01VERSION x 1\x01").await;
    r.sync(&mut s).await;
    let want = ["CTCP VERSION to bob", "CTCP VERSION from bob x 1"];
    assert_eq!(server_page(&r, "CTCP"), want);

    r.refuse(true);
    drop(s);
    down(&mut r).await;
    r.app.submit_text("/ctcp bob time");
    let told = server_page(&r, "This will be sent");
    assert_eq!(told, ["This will be sent after reconnecting: CTCP TIME"]);
}

#[tokio::test]
async fn history_says_when_there_is_none_and_scrolling_does_not() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);
    r.app.load_older();
    r.sync(&mut s).await;
    let says = |r: &Rig| {
        r.texts(a)
            .iter()
            .filter(|t| t.contains("no history"))
            .count()
    };
    assert_eq!(says(&r), 0);
    r.app.submit_text("/history");
    assert_eq!(says(&r), 1);
}

#[tokio::test]
async fn help_knows_every_command_and_only_the_keys_there_are() {
    let mut r = Rig::new();
    let (_, _s) = r.in_channel().await;
    r.app.submit_text("/help");
    assert_eq!(server_page(&r, "Keys: ").len(), 1);
    for c in ["/halfop", "/who <", "/ctcp"] {
        assert_eq!(server_page(&r, c).len(), 1, "{c}");
    }
    r.app.options.key_help = None;
    r.app.submit_text("/help");
    assert_eq!(server_page(&r, "Keys: ").len(), 1);
}

#[tokio::test]
async fn commands_open_views_where_there_are_some() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    let asked = |r: &mut Rig, text: &str| {
        r.app.submit_text(text);
        r.app.view_request.take()
    };
    assert_eq!(asked(&mut r, "/dcc"), None);
    r.app.options.has_views = true;
    s.sent().await;
    let before = r.app.buffers[0].lines.len();
    let channels = ViewRequest::Channels {
        network: id,
        query: "*rust*".into(),
    };
    assert_eq!(asked(&mut r, "/list *rust*"), Some(channels));
    let search = |words: &str, within| ViewRequest::Search {
        words: words.into(),
        within,
    };
    assert_eq!(asked(&mut r, "/search a b"), Some(search("a b", None)));
    let here = Some((id, None));
    assert_eq!(asked(&mut r, "/grep -here a"), Some(search("a", here)));
    assert_eq!(
        asked(&mut r, "/search -hereby"),
        Some(search("-hereby", None))
    );
    assert_eq!(asked(&mut r, "/dcc list"), Some(ViewRequest::Transfers));
    assert_eq!(r.app.buffers[0].lines.len(), before);
    assert!(s.sent().await.is_empty());
    assert_eq!(asked(&mut r, "/dcc decline x"), None);
}

#[tokio::test(start_paused = true)]
async fn commands_lost_with_the_connection_are_told() {
    let mut r = Rig::new();
    // Hardly anything leaves before the connection is gone.
    r.room(64);
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept().await;
    s.sent().await;
    for i in 0..12 {
        r.app.submit_text(&format!("/quote KNOCK #k{i}"));
    }
    for secret in [
        "/quote PRIVMSG NickServ :id me hunter2",
        "/quote JOIN #a hunter2",
        "/quote MODE #a +k hunter2",
        "/quote OPER me hunter2",
    ] {
        r.app.submit_text(secret);
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    r.refuse(true);
    drop(s);
    down(&mut r).await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    r.drain();
    let told = server_page(&r, "The connection ended before");
    let last = "The connection ended before this was sent: KNOCK";
    assert!(told.contains(&last), "{told:?}");
    let private = told.iter().filter(|t| t.contains("may hold a password"));
    assert_eq!(private.count(), 1, "{told:?}");
    assert!(!told.iter().any(|t| t.contains("hunter2")));
    assert!(r.app.find(id, Some("NickServ")).is_none());
}

#[tokio::test]
async fn an_ignore_mask_of_user_and_host_matches() {
    let mut r = Rig::new();
    r.app.config.ignore = vec!["*@spam.example".into()];
    let (id, mut s) = r.in_channel().await;
    s.say(":bob!b@spam.example PRIVMSG #a :one").await;
    s.say(":spam!b@h PRIVMSG #a :two").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    assert!(!r.texts(a).contains(&"one") && r.texts(a).contains(&"two"));
}

#[tokio::test]
async fn a_file_is_offered_on_a_network_that_is_not_shown() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    let dir = std::env::temp_dir().join(format!("murk-offer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    r.app.transfers.passive = true;
    r.app.dcc_send("bob", file.to_str().unwrap());
    let told = server_page(&r, "Offered to bob");
    assert_eq!(told.len(), 1);
    assert!(told[0].contains("connects to theirs"));

    let lines = r.app.buffers[0].lines.len();
    let t = r.app.dcc_send_on(id, "amy", file.clone()).unwrap();
    assert_eq!(r.app.buffers[0].lines.len(), lines);
    s.until("PRIVMSG amy").await.unwrap();
    assert!(!r.app.transfers.remove(t), "still under way");
    r.app.transfers.cancel(t);
    r.app.transfers.poll();
    assert!(r.app.transfers.remove(t) && !r.app.transfers.remove(t));
    assert_eq!(r.app.transfers.list.len(), 1);
    assert!(r.app.dcc_send_on(id + 1, "amy", file).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn commands_without_a_connection_do_not_disappear() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    r.app.submit_text("/join #b,#c secret");
    r.until(&mut s, "JOIN").await;
    s.say(":murk!u@h JOIN #b").await;
    r.sync(&mut s).await;
    r.refuse(true);
    drop(s);
    down(&mut r).await;
    let cut = server_page(&r, "The connection ended before");
    assert_eq!(cut, ["The connection ended before #c was joined"]);
    let b = r.app.find(id, Some("#b")).unwrap();
    r.app.switch(b);
    r.app.submit_text("/topic new");
    let lines = r.app.buffers.iter().flat_map(|b| &b.lines);
    let told = lines.filter(|l| l.text.starts_with("Not connected, so"));
    assert_eq!(told.count(), 1);
}

#[tokio::test]
async fn hidden_messages_are_back_when_the_word_is_taken_out() {
    let mut r = Rig::new();
    r.app.config.ui.hidden_words = vec!["Goal".into()];
    r.app.options.count_missed = true;
    let (id, mut s) = r.in_channel().await;
    // What is said in the millisecond we join does not count as missed.
    tokio::time::sleep(Duration::from_millis(5)).await;
    for text in ["one", "a GOAL!", "two", "goals", "murk: goal", "three"] {
        s.say(&format!(":bob!b@h PRIVMSG #a :{text}")).await;
    }
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let said = |r: &Rig| -> Vec<String> {
        let lines = r.app.buffers[a].lines.iter().filter(|l| l.is_chat());
        lines.map(|l| l.text.clone()).collect()
    };
    let found = |r: &Rig, what: &str| {
        let store = r.app.store.as_ref().unwrap();
        store.search(what, None, None, 9).unwrap().len()
    };
    let mentions = |r: &Rig| r.app.store.as_ref().unwrap().mentions(9).unwrap().len();
    let few = ["one", "two", "goals", "three"];
    let all = ["one", "a GOAL!", "two", "goals", "murk: goal", "three"];
    assert_eq!(said(&r), few);
    assert_eq!((r.app.buffers[a].unread, r.app.buffers[a].mentions), (4, 0));
    assert_eq!((found(&r, "goal"), mentions(&r)), (0, 0));
    assert!(r.app.alerts.is_empty());

    r.app.config.ui.hidden_words.clear();
    r.app.tick();
    assert_eq!(said(&r), all);
    assert_eq!((r.app.buffers[a].unread, r.app.buffers[a].mentions), (6, 1));
    assert_eq!((found(&r, "goal"), mentions(&r)), (2, 1));

    // Added later, it hides what is on screen as well.
    r.app.config.ui.hidden_words = vec!["goal".into()];
    r.app.apply_hidden_words();
    assert_eq!(said(&r), few);
    assert_eq!(r.app.buffers[a].unread, 4);
    r.app.config.ui.hidden_words = vec!["two".into()];
    r.app.apply_hidden_words();
    assert_eq!(said(&r), ["one", "a GOAL!", "goals", "murk: goal", "three"]);

    let mut out = Vec::new();
    let store = r.app.store.as_ref().unwrap();
    let format = murk_store::Format::Text;
    store.export(None, None, format, &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("two"));
}
