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

#[tokio::test]
async fn a_first_private_message_counts_once() {
    for count_missed in [true, false] {
        let mut r = Rig::new();
        r.app.options.count_missed = count_missed;
        let (id, mut s) = r.connect().await;
        r.app.bell = false;
        s.say(":amy!a@h PRIVMSG murk :hello").await;
        r.sync(&mut s).await;
        let amy = r.app.find(id, Some("amy")).unwrap();
        let b = &r.app.buffers[amy];
        assert_eq!((b.unread, b.mentions), (1, 1), "{count_missed}");
        assert!(b.highlighted && r.app.bell, "{count_missed}");
        assert_eq!(r.app.alerts.len(), 1);
        s.say(":amy!a@h PRIVMSG murk :again").await;
        r.sync(&mut s).await;
        assert_eq!(r.app.buffers[amy].unread, 2, "{count_missed}");
    }
}

#[tokio::test]
async fn only_a_username_somebody_chose_needs_a_new_connection() {
    let mut r = Rig::new();
    r.app.config.identity.quit_message = "gone fishing".into();
    let (_, mut s) = r.connect().await;
    r.app.config.networks[0].nick = Some("murk2".into());
    r.app.apply_network("Test").unwrap();
    // Not a QUIT first: that would end the stream, and this with it.
    s.until("NICK murk2").await.unwrap();
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.starts_with("QUIT")), "{sent:?}");

    // Also when it is changed to the same word as the nick.
    for (nick, user) in [("murk2", "other"), ("murk3", "murk3"), ("murk4", "murk4")] {
        let net = &mut r.app.config.networks[0];
        net.nick = Some(nick.into());
        net.username = Some(user.into());
        r.app.apply_network("Test").unwrap();
        assert_eq!(s.until("QUIT").await.unwrap(), "QUIT :gone fishing");
        drop(s);
        s = r.accept().await;
    }
}

/// A network that requires its account, with something to do once connected.
fn with_account() -> Rig {
    let mut r = Rig::new();
    let net = &mut r.app.config.networks[0];
    net.sasl_required = true;
    net.sasl = Some(murk_config::SaslConfig::Plain {
        username: "murk".into(),
        password: murk_config::Secret::Inline("wrong".into()),
    });
    net.autojoin = vec!["#a".into()];
    net.perform = vec!["PRIVMSG amy :hi".into()];
    r
}

enum End {
    Refused,
    NotOffered,
    /// It does not know capabilities either and lets us in.
    Old,
    Silent,
    HungUp,
}

/// Let the server fail the next connection's sign-in and return all it was sent.
async fn fail(r: &mut Rig, end: &End) -> Vec<String> {
    let mut s = r.open().await;
    let mut got = Vec::new();
    match end {
        End::Old => s.say(":srv 001 murk :Welcome").await,
        End::NotOffered => {
            s.say(":srv CAP * LS :batch").await;
            got.push(s.until("CAP REQ").await.unwrap());
            s.say(":srv CAP * ACK :batch").await;
        }
        _ => {
            s.say(":srv CAP * LS :sasl=PLAIN").await;
            got.push(s.until("CAP REQ").await.unwrap());
            s.say(":srv CAP * ACK :sasl").await;
            got.push(s.until("AUTHENTICATE PLAIN").await.unwrap());
        }
    }
    match end {
        End::Refused => s.say(":srv 904 murk :Invalid password").await,
        End::HungUp => {
            drop(s);
            r.pump(|a| {
                a.networks
                    .values()
                    .all(|n| n.state == murk_core::ConnState::Disconnected)
            })
            .await;
            return got;
        }
        _ => {}
    }
    // Longer than the time the server gets for its answer.
    tokio::time::sleep(std::time::Duration::from_secs(31)).await;
    while let Some(l) = s.until("").await {
        got.push(l);
    }
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == murk_core::ConnState::Disconnected)
    })
    .await;
    got
}

#[tokio::test(start_paused = true)]
async fn without_the_required_account_nothing_is_sent() {
    for end in [
        End::Refused,
        End::NotOffered,
        End::Old,
        End::Silent,
        End::HungUp,
    ] {
        let mut r = with_account();
        let id = r.app.connect("Test").unwrap();
        let ann = r.app.buffer_index(id, Some("ann"));
        r.app.submit_to(ann, "waiting");
        // The retry is no different from the first attempt.
        for _ in 0..2 {
            let sent = fail(&mut r, &end).await;
            for l in &sent {
                let word = l.split(' ').next().unwrap();
                // A PING only asks whether the connection still answers.
                let registration = ["CAP", "NICK", "USER", "AUTHENTICATE", "PING", "QUIT"];
                assert!(registration.contains(&word), "{sent:?}");
            }
            assert!(!sent.iter().any(|l| l == "CAP END"), "{sent:?}");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            r.app.tick();
            r.app.tick();
            let page = r.app.find(id, None).unwrap();
            let texts = r.texts(page).join("\n");
            let why = match end {
                End::Refused => "the login was refused: Invalid password",
                End::NotOffered | End::Old => "the server did not accept a SASL login",
                End::Silent | End::HungUp => "the server did not answer in time",
            };
            assert!(texts.contains(why), "{texts}");
            let next = match end {
                End::Refused => "Not trying again by itself",
                _ => "Trying again in ",
            };
            let told = texts.lines().filter(|l| l.starts_with(next)).count();
            let failed = texts.lines().filter(|l| l.contains(why)).count();
            assert_eq!(told, failed, "{texts}");
            assert!(texts.contains("/connect Test"), "{texts}");
            // "Try now", long before the pause is over.
            r.app.submit_to(page, "/connect Test");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_network_that_requires_its_account_says_why_it_is_away() {
    let mut r = with_account();
    let id = r.app.connect("Test").unwrap();
    let mut s = r.open().await;
    s.say(":srv CAP * LS :sasl=PLAIN").await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP * ACK :sasl").await;
    s.until("AUTHENTICATE PLAIN").await.unwrap();
    s.say(":srv 904 murk :Invalid password").await;
    r.pump(|a| a.sign_in_failed.contains_key(&id)).await;
    let refused = murk_core::SignInFailure::Refused("Invalid password".into());
    assert_eq!(r.app.sign_in_failed[&id], refused);

    r.app.connect_without_account(id);
    let mut s = r.open().await;
    s.say(":srv 001 murk :Welcome").await;
    r.pump(|a| a.sign_in_failed.is_empty()).await;
    assert!(r.app.config.networks[0].sasl_required);
}
