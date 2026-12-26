use crate::config::{NetworkConfig, Sasl};
use crate::event::{Command, ConnState, Event, LineKind};
use crate::session::{Session, sasl_chunks, split_message};
use murk_proto::Message;

fn session() -> Session {
    let mut c = NetworkConfig::new("test", "localhost", "murk");
    c.autojoin = vec!["#a".into()];
    Session::new(1, c)
}

fn feed(s: &mut Session, line: &str) -> crate::session::Output {
    s.handle(&Message::parse(line).unwrap())
}

fn wires(out: &crate::session::Output) -> Vec<String> {
    out.send.iter().map(Message::to_wire).collect()
}

fn lines(out: &crate::session::Output) -> Vec<crate::event::Line> {
    out.events
        .iter()
        .filter_map(|e| match e {
            Event::Line(l) => Some(l.clone()),
            _ => None,
        })
        .collect()
}

fn register(s: &mut Session) {
    s.start();
    feed(
        s,
        ":srv CAP * LS :multi-prefix server-time echo-message message-tags",
    );
    feed(s, ":srv CAP * ACK :multi-prefix server-time message-tags");
    feed(
        s,
        ":srv 005 murk PREFIX=(qaohv)~&@%+ CHANTYPES=# :are supported",
    );
    feed(s, ":srv 001 murk :Welcome");
}

#[test]
fn start_sends_registration() {
    let mut s = session();
    let out = s.start();
    assert_eq!(
        wires(&out),
        vec!["CAP LS 302", "NICK murk", "USER murk 0 * murk"]
    );
}

#[test]
fn cap_negotiation_multiline_and_end() {
    let mut s = session();
    s.start();
    let out = feed(&mut s, ":srv CAP * LS * :multi-prefix sasl=PLAIN");
    assert!(out.send.is_empty());
    let out = feed(&mut s, ":srv CAP * LS :server-time unknown-cap");
    // No SASL configured, so sasl is not requested.
    assert_eq!(wires(&out), vec!["CAP REQ :multi-prefix server-time"]);
    let out = feed(&mut s, ":srv CAP * ACK :multi-prefix server-time");
    assert_eq!(wires(&out), vec!["CAP END"]);
    assert!(s.state.has_cap("server-time"));
}

#[test]
fn no_caps_offered_ends_immediately() {
    let mut s = session();
    s.start();
    assert_eq!(wires(&feed(&mut s, ":srv CAP * LS :foo")), vec!["CAP END"]);
}

#[test]
fn sasl_plain_flow() {
    let mut c = NetworkConfig::new("t", "h", "murk");
    c.sasl = Some(Sasl::Plain {
        username: "u".into(),
        password: "p".into(),
    });
    let mut s = Session::new(1, c);
    s.start();
    assert_eq!(
        wires(&feed(&mut s, ":srv CAP * LS :sasl=PLAIN,EXTERNAL")),
        vec!["CAP REQ sasl"]
    );
    assert_eq!(
        wires(&feed(&mut s, ":srv CAP * ACK sasl")),
        vec!["AUTHENTICATE PLAIN"]
    );
    // base64("u\0u\0p")
    assert_eq!(
        wires(&feed(&mut s, "AUTHENTICATE +")),
        vec!["AUTHENTICATE dQB1AHA="]
    );
    assert_eq!(
        wires(&feed(&mut s, ":srv 903 murk :SASL successful")),
        vec!["CAP END"]
    );
}

#[test]
fn sasl_skipped_when_mech_unsupported() {
    let mut c = NetworkConfig::new("t", "h", "murk");
    c.sasl = Some(Sasl::External);
    let mut s = Session::new(1, c);
    s.start();
    assert_eq!(
        wires(&feed(&mut s, ":srv CAP * LS :sasl=PLAIN")),
        vec!["CAP END"]
    );
}

#[test]
fn a_refused_certificate_says_what_to_look_at() {
    for (tls, cert, want) in [
        (true, None, "No client certificate is set"),
        (false, Some("a.pem"), "only shown over TLS"),
        (true, Some("a.pem"), "fingerprint"),
    ] {
        let mut c = NetworkConfig::new("t", "h", "murk");
        c.sasl = Some(Sasl::External);
        c.tls = tls;
        c.client_cert = cert.map(String::from);
        let mut s = Session::new(1, c);
        s.start();
        feed(&mut s, ":srv CAP * LS :sasl=EXTERNAL");
        assert_eq!(
            wires(&feed(&mut s, ":srv CAP * ACK sasl")),
            ["AUTHENTICATE EXTERNAL"]
        );
        assert_eq!(wires(&feed(&mut s, "AUTHENTICATE +")), ["AUTHENTICATE +"]);
        let out = feed(&mut s, ":srv 904 * :SASL authentication failed");
        let said = out.events.iter().find_map(|e| match e {
            Event::Line(l) => Some(l.text.clone()),
            _ => None,
        });
        assert!(said.as_ref().is_some_and(|t| t.contains(want)), "{said:?}");
    }
}

#[test]
fn sasl_chunking() {
    assert_eq!(sasl_chunks(b""), vec!["+"]);
    // 300 bytes encode to exactly 400 base64 chars, so a terminating "+" follows.
    let c = sasl_chunks(&[0u8; 300]);
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].len(), 400);
    assert_eq!(c[1], "+");
}

#[test]
fn nick_in_use_falls_back() {
    let mut s = session();
    s.config.alt_nicks = vec!["murk2".into()];
    s.start();
    assert_eq!(
        wires(&feed(&mut s, ":srv 433 * murk :in use")),
        vec!["NICK murk2"]
    );
    assert_eq!(
        wires(&feed(&mut s, ":srv 433 * murk2 :in use")),
        vec!["NICK murk__"]
    );
}

#[test]
fn welcome_autojoins_and_sets_nick() {
    let mut s = session();
    s.start();
    let out = feed(&mut s, ":srv 001 murk_ :Welcome");
    assert_eq!(s.state.nick, "murk_");
    assert!(wires(&out).contains(&"JOIN #a".to_string()));
    assert!(out.events.iter().any(|e| matches!(
        e,
        Event::State {
            state: ConnState::Connected,
            ..
        }
    )));
}

#[test]
fn ping_pong() {
    let mut s = session();
    assert_eq!(wires(&feed(&mut s, "PING :abc")), vec!["PONG abc"]);
}

#[test]
fn join_names_mode_part() {
    let mut s = session();
    register(&mut s);
    feed(&mut s, ":murk!u@h JOIN #a");
    assert!(s.state.channel("#A").is_some());
    feed(&mut s, ":srv 353 murk = #a :~@alice +bob murk");
    feed(&mut s, ":srv 366 murk #a :End");
    let ch = s.state.channel("#a").unwrap();
    assert_eq!(ch.members.len(), 3);
    assert_eq!(ch.members["alice"].prefixes, "~@");

    feed(&mut s, ":alice!a@h MODE #a +o-v bob bob");
    assert_eq!(s.state.channel("#a").unwrap().members["bob"].prefixes, "@");
    feed(&mut s, ":alice!a@h MODE #a +h bob");
    assert_eq!(s.state.channel("#a").unwrap().members["bob"].prefixes, "@%");
    feed(&mut s, ":alice!a@h MODE #a +ntk key");
    assert_eq!(s.state.channel("#a").unwrap().modes, "nt");

    let order: Vec<String> = s
        .state
        .sorted_members("#a")
        .into_iter()
        .map(|m| m.nick)
        .collect();
    assert_eq!(order, vec!["alice", "bob", "murk"]);

    feed(&mut s, ":bob!b@h NICK robert");
    assert!(
        s.state
            .channel("#a")
            .unwrap()
            .members
            .contains_key("robert")
    );
    feed(&mut s, ":robert!b@h QUIT :bye");
    assert_eq!(s.state.channel("#a").unwrap().members.len(), 2);

    let out = feed(&mut s, ":murk!u@h PART #a :done");
    assert!(s.state.channel("#a").is_none());
    assert!(out.events.iter().any(|e| matches!(e, Event::Parted { .. })));
}

#[test]
fn messages_route_to_buffers() {
    let mut s = session();
    register(&mut s);
    let out = feed(
        &mut s,
        "@time=2026-01-01T00:00:00.000Z;msgid=x :bob!b@h PRIVMSG #a :hey murk!",
    );
    let l = &lines(&out)[0];
    assert_eq!(l.buffer.as_deref(), Some("#a"));
    assert!(l.highlight);
    assert_eq!(l.msgid.as_deref(), Some("x"));
    assert_eq!(crate::time::format(l.time), "2026-01-01T00:00:00.000Z");

    let out = feed(&mut s, ":bob!b@h PRIVMSG murk :private");
    assert_eq!(lines(&out)[0].buffer.as_deref(), Some("bob"));

    let out = feed(&mut s, ":bob!b@h PRIVMSG #a :murky waters");
    assert!(!lines(&out)[0].highlight);

    let out = feed(&mut s, ":bob!b@h PRIVMSG #a :\x01ACTION waves\x01");
    assert_eq!(lines(&out)[0].kind, LineKind::Action);

    let out = feed(&mut s, ":srv NOTICE * :Looking up your hostname");
    assert_eq!(lines(&out)[0].buffer, None);

    let out = feed(&mut s, ":bob!b@h PRIVMSG murk :\x01VERSION\x01");
    assert!(wires(&out)[0].starts_with("NOTICE bob :\x01VERSION Murk"));
}

#[test]
fn say_echoes_locally_without_echo_message() {
    let mut s = session();
    register(&mut s);
    let out = s.command(Command::Say {
        target: "#a".into(),
        text: "hi\nthere".into(),
        action: false,
    });
    assert_eq!(wires(&out), vec!["PRIVMSG #a hi", "PRIVMSG #a there"]);
    assert_eq!(lines(&out).len(), 2);
    assert!(lines(&out)[0].own);

    s.state.caps.insert("echo-message".into());
    let out = s.command(Command::Say {
        target: "#a".into(),
        text: "x".into(),
        action: true,
    });
    assert_eq!(wires(&out), vec!["PRIVMSG #a :\x01ACTION x\x01"]);
    assert!(lines(&out).is_empty());
}

#[test]
fn split_respects_utf8_and_spaces() {
    let parts = split_message("aaaa bbbb cccc", 10);
    assert_eq!(parts, vec!["aaaa bbbb", "cccc"]);
    let parts = split_message(&"é".repeat(10), 5);
    assert!(parts.iter().all(|p| p.len() <= 5 && !p.is_empty()));
    assert_eq!(parts.concat(), "é".repeat(10));
}

#[test]
fn a_message_is_sent_as_the_lines_it_is_split_into() {
    let mut s = session();
    register(&mut s);
    let text = format!("{}\nend", "some words ".repeat(100));
    for reply in [false, true] {
        let (target, text) = ("#a".to_string(), text.clone());
        let lines = s.state.split_text(&target, &text, reply);
        assert!(lines.len() > 3);
        let out = s.command(match reply {
            true => Command::Reply {
                target,
                msgid: "x".into(),
                text,
            },
            false => Command::Say {
                target,
                text,
                action: false,
            },
        });
        let sent: Vec<&str> = out.send.iter().filter_map(|m| m.param(1)).collect();
        assert_eq!(sent, lines);
    }
}

#[test]
fn history_batch_marks_lines() {
    let mut s = session();
    register(&mut s);
    feed(&mut s, ":srv BATCH +b1 chathistory #a");
    let out = feed(&mut s, "@batch=b1 :bob!b@h PRIVMSG #a :old");
    assert!(lines(&out)[0].history);
    feed(&mut s, ":srv BATCH -b1");
    let out = feed(&mut s, ":bob!b@h PRIVMSG #a :new");
    assert!(!lines(&out)[0].history);
}

#[cfg(feature = "sockets")]
#[tokio::test]
async fn engine_talks_to_a_server() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let (r, mut w) = sock.into_split();
        let mut r = BufReader::new(r).lines();
        let mut got = Vec::new();
        while let Some(l) = r.next_line().await.unwrap() {
            got.push(l.clone());
            if l.starts_with("USER") {
                w.write_all(b":srv CAP * LS :\r\n:srv 001 murk :Welcome\r\n")
                    .await
                    .unwrap();
            }
            if l.starts_with("JOIN") {
                w.write_all(b":murk!u@h JOIN #a\r\n:bob!b@h PRIVMSG #a :hello\r\n")
                    .await
                    .unwrap();
            }
            if l.starts_with("QUIT") {
                break;
            }
        }
        got
    });

    let engine = crate::Engine::new();
    let mut events = engine.subscribe();
    let mut cfg = NetworkConfig::new("local", "127.0.0.1", "murk");
    cfg.port = port;
    cfg.tls = false;
    cfg.reconnect = false;
    cfg.autojoin = vec!["#a".into()];
    let id = engine.add_network(cfg);

    let hello = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Event::Line(l) = events.recv().await.unwrap()
                && l.text == "hello"
            {
                return l;
            }
        }
    })
    .await
    .expect("message from fake server");
    assert_eq!(hello.buffer.as_deref(), Some("#a"));
    assert!(
        engine
            .with_state(id, |s| s.channel("#a").is_some())
            .unwrap()
    );

    engine.send(
        id,
        Command::Disconnect {
            reason: Some("bye".into()),
        },
    );
    let got = server.await.unwrap();
    assert!(got.contains(&"CAP END".to_string()));
    assert!(got.contains(&"QUIT bye".to_string()));
}

fn sasl_session() -> Session {
    let mut c = NetworkConfig::new("test", "localhost", "murk");
    c.sasl = Some(Sasl::Plain {
        username: "murk".into(),
        password: "pw".into(),
    });
    c.sasl_required = true;
    let mut s = Session::new(1, c);
    s.start();
    s
}

#[test]
fn required_sasl_failure_is_fatal() {
    let mut s = sasl_session();
    feed(&mut s, ":srv CAP * LS :sasl=PLAIN");
    feed(&mut s, ":srv CAP * ACK :sasl");
    feed(&mut s, "AUTHENTICATE +");
    let out = feed(&mut s, ":srv 904 * :SASL authentication failed");
    assert!(out.fatal.is_some());
    assert!(!wires(&out).iter().any(|w| w.contains("CAP")));
}

#[test]
fn required_sasl_not_offered_is_fatal() {
    let mut s = sasl_session();
    assert!(feed(&mut s, ":srv CAP * LS :server-time-x").fatal.is_some());
    let mut s = sasl_session();
    assert!(feed(&mut s, ":srv 001 murk :hi").fatal.is_some());
}

#[test]
fn required_sasl_success_continues() {
    let mut s = sasl_session();
    feed(&mut s, ":srv CAP * LS :sasl=PLAIN");
    feed(&mut s, ":srv CAP * ACK :sasl");
    feed(&mut s, "AUTHENTICATE +");
    let out = feed(&mut s, ":srv 903 * :ok");
    assert!(out.fatal.is_none());
    assert_eq!(wires(&out), vec!["CAP END"]);
    assert!(feed(&mut s, ":srv 001 murk :hi").fatal.is_none());
}

#[test]
fn ctcp_replies_can_be_turned_off() {
    let mut s = session();
    register(&mut s);
    let query = ":a!b@c PRIVMSG murk :\x01VERSION\x01";
    assert_eq!(wires(&feed(&mut s, query)).len(), 1);
    s.config.ctcp_replies = false;
    assert!(wires(&feed(&mut s, query)).is_empty());
}

#[test]
fn monitor_presence() {
    let mut s = session();
    register(&mut s);
    let out = feed(&mut s, ":srv 730 murk :alice!a@h,bob!b@h");
    assert!(out.events.iter().any(|e| matches!(e,
        Event::Presence { nicks, online: true, .. } if nicks == &vec!["alice".to_string(), "bob".to_string()])));
    let out = feed(&mut s, ":srv 731 murk :alice");
    assert!(out.events.iter().any(|e| matches!(e,
        Event::Presence { nicks, online: false, .. } if nicks == &vec!["alice".to_string()])));
}

#[test]
fn whois_is_collected_into_one_event() {
    let mut s = session();
    register(&mut s);
    feed(
        &mut s,
        ":srv 311 murk alice ~a host.example * :Alice Liddell",
    );
    feed(&mut s, ":srv 319 murk alice :@#rust +#murk");
    feed(&mut s, ":srv 312 murk alice srv.example :Example server");
    feed(&mut s, ":srv 330 murk alice alice_acct :is logged in as");
    feed(&mut s, ":srv 671 murk alice :is using a secure connection");
    feed(&mut s, ":srv 301 murk alice :gone fishing");
    feed(
        &mut s,
        ":srv 317 murk alice 42 1700000000 :seconds idle, signon time",
    );
    let out = feed(&mut s, ":srv 318 murk alice :End of /WHOIS list.");
    let w = out
        .events
        .iter()
        .find_map(|e| match e {
            Event::Whois { info, .. } => Some(info.clone()),
            _ => None,
        })
        .expect("whois event");
    assert_eq!(w.realname, "Alice Liddell");
    assert_eq!(w.channels, vec!["@#rust", "+#murk"]);
    assert_eq!(w.account.as_deref(), Some("alice_acct"));
    assert_eq!(w.away.as_deref(), Some("gone fishing"));
    assert_eq!((w.idle_secs, w.secure), (Some(42), true));
    // An away reply outside a WHOIS does not start one.
    let out = feed(&mut s, ":srv 301 murk bob :brb");
    assert!(!out.events.iter().any(|e| matches!(e, Event::Whois { .. })));
}

#[test]
fn a_marked_who_fills_in_the_member_list() {
    let mut s = session();
    register(&mut s);
    feed(&mut s, ":srv 005 murk BOT=B WHOX :are supported");
    feed(&mut s, ":murk!m@h JOIN #a");
    feed(&mut s, ":srv 353 murk = #a :murk alice bob");
    feed(&mut s, ":srv 366 murk #a :end");
    let out = feed(&mut s, ":srv 354 murk 627 alice G@ al");
    assert!(lines(&out).is_empty());
    feed(&mut s, ":srv 354 murk 627 bob HB 0");
    let members = &s.state.channel("#a").unwrap().members;
    let (alice, bob) = (&members["alice"], &members["bob"]);
    assert!(alice.away && !alice.bot);
    assert_eq!(alice.account.as_deref(), Some("al"));
    assert!(!bob.away && bob.bot && bob.account.is_none());
    // Anyone else's query is still shown.
    let out = feed(&mut s, ":srv 354 murk 1 alice G al");
    assert_eq!(lines(&out).len(), 1);
}

fn texts(out: &crate::session::Output) -> Vec<String> {
    let text = |e: &Event| match e {
        Event::Line(l) if l.kind == LineKind::Server => Some(l.text.clone()),
        _ => None,
    };
    out.events.iter().filter_map(text).collect()
}

fn is_offer(e: &Event) -> bool {
    matches!(e, Event::DccOffer { .. } | Event::DccControl { .. })
}

#[test]
fn an_offer_from_the_past_is_not_an_offer() {
    let mut s = session();
    register(&mut s);
    let send = "PRIVMSG murk :\u{1}DCC SEND a.bin 1572395042 4000 9\u{1}";
    let resume = "PRIVMSG murk :\u{1}DCC RESUME a.bin 4000 5\u{1}";
    let version = "PRIVMSG murk :\u{1}VERSION\u{1}";
    let now = crate::time::format(std::time::SystemTime::now());
    for batch in ["chathistory", "draft/chathistory", "znc.in/playback"] {
        feed(&mut s, &format!(":srv BATCH +h {batch} bob"));
        for line in [send, resume, version] {
            let out = feed(&mut s, &format!("@batch=h;time={now} :bob!b@h {line}"));
            assert!(!out.events.iter().any(is_offer), "{batch}: {line}");
            assert!(out.send.is_empty(), "{batch}: answered {line}");
        }
        let out = feed(&mut s, &format!("@batch=h;time={now} :bob!b@h {send}"));
        assert_eq!(texts(&out), ["An earlier DCC offer from bob: SEND a.bin"]);
        feed(&mut s, ":srv BATCH -h");
    }
    // Bouncers without batches only say when it was.
    let old = format!("@time=2020-01-01T00:00:00.000Z :bob!b@h {send}");
    assert!(!feed(&mut s, &old).events.iter().any(is_offer));

    let live = feed(&mut s, &format!("@time={now} :bob!b@h {send}"));
    assert!(live.events.iter().any(is_offer));
    let live = feed(&mut s, &format!(":bob!b@h {resume}"));
    assert!(live.events.iter().any(is_offer));
    assert_eq!(feed(&mut s, &format!(":bob!b@h {version}")).send.len(), 1);
}
