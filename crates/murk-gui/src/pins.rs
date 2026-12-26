//! What the window is given, pinned: the logic behind it is shared with other
//! front ends, and a change there must not change the desktop by accident.

#[path = "../../murk-client/tests/rig/mod.rs"]
pub mod rig;

use crate::view;
use murk_shared::rows::Shown;
use rig::*;
use serde_json::Value;
use std::time::{Duration, SystemTime};

/// Compact JSON of an object without its empty and false fields, and without
/// `skip`, which depend on the time zone.
fn brief(v: &Value, skip: &[&str]) -> String {
    let mut m = v.as_object().unwrap().clone();
    m.retain(|k, v| {
        !(skip.contains(&k.as_str())
            || v.is_null()
            || *v == Value::Bool(false)
            || *v == ""
            || v.as_array().is_some_and(Vec::is_empty))
    });
    Value::Object(m).to_string()
}

fn check(got: Vec<String>, want: &[&str]) {
    assert_eq!(got, want, "\n{}\n", got.join("\n"));
}

const CLOCK: &[&str] = &["time", "stamp", "day"];

/// In #a, with every kind of line. All in 2024, minutes apart.
async fn full() -> (Rig, usize, Server) {
    let mut r = Rig::new();
    let (id, mut s) = r.connect().await;
    s.say(":srv CAP murk NEW :message-tags server-time").await;
    s.until("CAP REQ").await.unwrap();
    s.say(":srv CAP murk ACK :message-tags server-time").await;
    for l in [
        "@time=2024-05-01T12:00:00Z :murk!u@h JOIN #a",
        "@time=2024-05-01T12:00:01Z :srv 353 murk = #a :murk @Zoe +[bob] alice",
        "@time=2024-05-01T12:00:01Z :srv 366 murk #a :End",
        "@time=2024-05-01T12:00:02Z :Zoe!u@h TOPIC #a :all about \x02murk\x02 http://x.org",
        "@time=2024-05-01T12:00:03Z :Zoe!u@h MODE #a +m",
        "@time=2024-05-01T12:01:00Z;msgid=m1 :alice!u@h PRIVMSG #a :see <http://x.org/a?b=1&c=2>, `cargo <b>`",
        "@time=2024-05-01T12:05:59Z;msgid=m2 :alice!u@h PRIVMSG #a :\x0304red\x03 *bold* https://y.org.",
        "@time=2024-05-01T12:10:59Z :alice!u@h PRIVMSG #a :five minutes later",
        "@time=2024-05-01T12:11:00Z;+draft/reply=m1 :alice!u@h PRIVMSG #a :murk: an answer",
        "@time=2024-05-01T12:11:01Z;+draft/reply=gone :[bob]!u@h PRIVMSG #a :\x01ACTION waves\x01",
        "@time=2024-05-01T12:11:02Z;+draft/react=\u{1f44d};+draft/reply=m2 :Zoe!u@h TAGMSG #a",
        "@time=2024-05-01T12:11:03Z :alice!u@h NOTICE #a :a notice",
        "@time=2024-05-01T12:12:00Z :carol!u@h JOIN #a",
        "@time=2024-05-01T12:12:01Z :carol!u@h PART #a :bye",
        "@time=2024-05-01T12:12:02Z :dave!u@h JOIN #a",
        "@time=2024-05-01T12:13:00Z :Zoe!u@h KICK #a dave :enough",
        "@time=2024-05-03T12:00:00Z :Zoe!u@h PRIVMSG #a :two days on",
        "@time=2024-05-03T12:00:30Z :erin!u@h JOIN #a",
    ] {
        s.say(l).await;
    }
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    (r, a, s)
}

fn at(text: &str, r: &Rig, a: usize) -> usize {
    let lines = &r.app.buffers[a].lines;
    lines.iter().position(|l| l.text.contains(text)).unwrap()
}

#[tokio::test]
async fn rows() {
    let (mut r, a, _s) = full().await;
    // Read up to the second message.
    let i = at("red", &r, a);
    r.app.buffers[a].read_marker = Some(r.app.buffers[a].lines[i].time);
    let b = &r.app.buffers[a];
    let rows = (0..b.lines.len())
        .map(|i| brief(&view::line(b, i, "murk"), CLOCK))
        .collect();
    check(
        rows,
        &[
            r##"{"color":"#89b4fa","event":"murk joined","initial":"M","kind":"join","newDay":true,"own":true,"sender":"murk"}"##,
            r##"{"body":"all about <span style=\"font-weight:bold;\">murk</span> <a href=\"http://x.org\" style=\"color:#0a0b0c\">http://x.org</a>","color":"#f2cdcd","event":"Zoe changed the topic","initial":"Z","kind":"topic","plain":"all about murk http://x.org","sender":"Zoe"}"##,
            r##"{"color":"#f2cdcd","event":"Zoe set mode +m","initial":"Z","kind":"mode","plain":"+m","sender":"Zoe"}"##,
            r##"{"body":"see &lt;<a href=\"http://x.org/a?b=1&amp;c=2\" style=\"color:#0a0b0c\">http://x.org/a?b=1&amp;c=2</a>&gt;, <code style=\"font-family:monospace;background-color:rgba(140,140,170,0.22);\">&nbsp;cargo &lt;b&gt;&nbsp;</code>","color":"#b4befe","initial":"A","kind":"msg","msgid":"m1","plain":"see <http://x.org/a?b=1&c=2>, `cargo <b>`","sender":"alice"}"##,
            r##"{"body":"<span style=\"color:#ff0000;\">red</span> <span style=\"font-style:italic;\">bold</span> <a href=\"https://y.org\" style=\"color:#0a0b0c\">https://y.org</a>.","color":"#b4befe","grouped":true,"initial":"A","kind":"msg","msgid":"m2","plain":"red *bold* https://y.org.","reactions":[{"count":1,"emoji":"👍","mine":false,"who":"Zoe"}],"sender":"alice"}"##,
            r##"{"body":"five minutes later","color":"#b4befe","digest":"4 new messages from alice, [bob] and 1 other  ·  1 mention you","initial":"A","kind":"msg","plain":"five minutes later","sender":"alice","unread":true}"##,
            r##"{"body":"murk: an answer","color":"#b4befe","highlight":true,"initial":"A","kind":"msg","plain":"murk: an answer","reply":{"color":"#b4befe","sender":"alice","text":"see <http://x.org/a?b=1&c=2>, `cargo <b>`"},"sender":"alice"}"##,
            r##"{"body":"waves","color":"#f5e0dc","initial":"B","kind":"action","plain":"waves","reply":{"color":"","sender":"","text":"an earlier message"},"sender":"[bob]"}"##,
            r##"{"body":"a notice","color":"#b4befe","initial":"A","kind":"notice","plain":"a notice","sender":"alice"}"##,
            r##"{"color":"#f5c2e7","event":"carol joined","folded":true,"initial":"C","kind":"join","sender":"carol"}"##,
            r##"{"color":"#f5c2e7","event":"carol left (bye)","folded":true,"initial":"C","kind":"leave","sender":"carol"}"##,
            r##"{"color":"#a6e3a1","event":"carol joined and left, dave joined","initial":"D","kind":"join","sender":"dave","summary":true}"##,
            r##"{"color":"#f2cdcd","event":"dave was kicked by Zoe (enough)","initial":"Z","kind":"leave","sender":"Zoe"}"##,
            r##"{"body":"two days on","color":"#f2cdcd","initial":"Z","kind":"msg","newDay":true,"plain":"two days on","sender":"Zoe"}"##,
            r##"{"color":"#f2cdcd","event":"erin joined","initial":"E","kind":"join","sender":"erin"}"##,
        ],
    );
}

#[tokio::test]
async fn server_rows_read_as_a_log() {
    let (mut r, _, mut s) = full().await;
    s.say("@time=2024-05-01T12:00:00Z :irc.srv NOTICE murk :*** <hello>")
        .await;
    r.sync(&mut s).await;
    let b = &r.app.buffers[0];
    let i = b.lines.iter().position(|l| l.text.contains("hello"));
    let row = view::line(b, i.unwrap(), "murk");
    check(
        vec![brief(&row, &["time", "stamp", "day", "newDay"])],
        &[
            r##"{"body":"<b>irc.srv</b>&nbsp; *** &lt;hello&gt;","color":"#94e2d5","initial":"I","kind":"server","plain":"*** <hello>","sender":"irc.srv"}"##,
        ],
    );
}

#[tokio::test]
async fn spoilers_and_parties() {
    let (mut r, _, mut s) = full().await;
    s.say("@time=2024-05-04T12:00:00Z :Zoe!u@h PRIVMSG #a :||\u{1f389} *x* http://x.org/|| ok")
        .await;
    s.say(":Zoe!u@h PRIVMSG #a :Party!").await;
    r.sync(&mut s).await;
    let a = r
        .app
        .buffers
        .iter()
        .position(|b| b.name.as_deref() == Some("#a"));
    let b = &r.app.buffers[a.unwrap()];
    let i = b.lines.iter().position(|l| l.text.contains("||")).unwrap();
    let v = view::line(b, i, "murk");
    let spoiler = &v["spoiler"];
    assert_eq!(spoiler["concealed"], "[spoiler] ok");
    assert_eq!(spoiler["plain"], "\u{1f389} x http://x.org/ ok");
    assert_eq!(spoiler["masked"], "\u{1f389}");
    let link = "href=\"http://x.org/\"";
    assert!(spoiler["body"].as_str().unwrap().contains(link));
    assert!(!v["body"].as_str().unwrap().contains(link));
    assert_eq!(v["plain"], "||\u{1f389} *x* http://x.org/|| ok");
    let party = view::line(b, b.lines.len() - 1, "murk");
    assert_eq!(party["celebrate"], true);
    assert!(party.get("spoiler").is_none());
}

#[tokio::test]
async fn the_palette_runs_what_was_typed() {
    let (r, a, _s) = full().await;
    let app = &r.app;
    let all = view::palette(app, &[], "/join #x ");
    assert_eq!(
        all.to_string(),
        r##"[{"hint":"command","id":"/join #x","kind":"run","title":"Run /join #x"}]"##
    );
    let found = view::palette(app, &[], "#a");
    assert_eq!(found[0]["id"], format!("buffer:{a}"));
    assert_eq!(found[0]["kind"], "channel");
    assert_eq!(view::palette(app, &[], "paper")[0]["id"], "theme:paper");
    assert_eq!(view::preview("*a*\n<b>").matches("<br>").count(), 1);
    assert_eq!(view::preview("a"), "");
}

#[tokio::test]
async fn days() {
    let (mut r, a, _s) = full().await;
    let day = Duration::from_secs(86400);
    let noon = {
        use chrono::{Local, NaiveTime, TimeZone};
        let d = Local::now().date_naive().and_time(NaiveTime::MIN) + chrono::Duration::hours(12);
        SystemTime::from(Local.from_local_datetime(&d).unwrap())
    };
    let b = &mut r.app.buffers[a];
    b.lines.truncate(3);
    b.lines[0].time = noon - 9 * day;
    b.lines[1].time = noon - day;
    b.lines[2].time = noon;
    let v: Vec<_> = (0..3).map(|i| view::line(b, i, "")).collect();
    let date = chrono::DateTime::<chrono::Local>::from(noon - 9 * day);
    assert_eq!(v[0]["day"], date.format("%A, %B %-d, %Y").to_string());
    assert_eq!(
        v[0]["stamp"],
        date.format("%A, %B %-d %Y, %H:%M:%S").to_string()
    );
    assert_eq!(v[1]["day"], "Yesterday");
    assert_eq!(v[2]["day"], "Today");
    assert_eq!(v[2]["time"], "12:00");
    assert!(v.iter().all(|l| l["newDay"] == true));
}

#[tokio::test]
async fn conversations() {
    let (mut r, a, mut s) = full().await;
    let now = SystemTime::now();
    for (n, ago) in [(0, 1), (1, 60), (2, 60), (3, 1700), (4, 1801)] {
        let i = r.app.buffers[a].lines.len() - 1 - n;
        let l = &mut r.app.buffers[a].lines[i];
        l.kind = murk_core::LineKind::Privmsg;
        l.time = now - Duration::from_secs(ago);
    }
    let id = r.app.buffers[a].network;
    r.app.buffer_index(id, Some("zed"));
    s.say(":zed!u@h PRIVMSG murk :hi").await;
    s.say(":murk!u@h JOIN #b").await;
    s.say(":murk!u@h PART #b").await;
    r.sync(&mut s).await;
    let list = view::buffer_list(&r.app);
    let list = list.as_array().unwrap();
    check(
        list.iter().map(|b| brief(b, &[])).collect(),
        &[
            r##"{"firstOfNetwork":true,"index":0,"joined":true,"name":"Test","network":"Test","notify":"default","server":true,"state":"connected","unread":0}"##,
            r##"{"active":true,"channel":true,"index":1,"joined":true,"name":"#a","network":"Test","notify":"default","pulse":[2,0,0,0,0,0,0,0,0,0,0,4],"state":"connected","unread":0}"##,
            r##"{"highlight":true,"index":2,"joined":true,"name":"zed","network":"Test","notify":"default","pulse":[0,0,0,0,0,0,0,0,0,0,0,2],"state":"connected","unread":1}"##,
            r##"{"channel":true,"index":3,"name":"#b","network":"Test","notify":"default","state":"connected","unread":0}"##,
        ],
    );
}

#[tokio::test]
async fn header() {
    let (mut r, a, mut s) = full().await;
    let show = |r: &Rig| {
        let h = view::header(&r.app);
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            h.title, h.network, h.topic, h.modes, h.kind, h.nick, h.typing, h.nicks
        )
    };
    r.app.switch(a);
    let mut got = vec![show(&r)];
    for who in ["alice", "Zoe", "[bob]"] {
        s.say(&format!("@+typing=active :{who}!u@h TAGMSG #a"))
            .await;
        r.sync(&mut s).await;
        got.push(view::header(&r.app).typing);
    }
    r.app.switch(0);
    got.push(show(&r));
    drop(s);
    r.pump(|a| {
        a.networks
            .values()
            .all(|n| n.state == murk_core::ConnState::Disconnected)
    })
    .await;
    for n in r.app.networks.values_mut() {
        n.detail = Some("no <route> to http://x.org".into());
    }
    got.push(show(&r));
    check(
        got,
        &[
            r##"#a|Test|all about <span style="font-weight:bold;">murk</span> <a href="http://x.org" style="color:#0a0b0c">http://x.org</a>|+m|channel|murk||[{"away":false,"color":"#f2cdcd","initial":"Z","nick":"Zoe","prefix":"@"},{"away":false,"color":"#f5e0dc","initial":"B","nick":"[bob]","prefix":"+"},{"away":false,"color":"#b4befe","initial":"A","nick":"alice","prefix":""},{"away":false,"color":"#f2cdcd","initial":"E","nick":"erin","prefix":""},{"away":false,"color":"#f38ba8","initial":"M","nick":"murk","prefix":""}]"##,
            "alice is typing",
            "Zoe and alice are typing",
            "3 people are typing",
            "Test|Test|||server|murk||[]",
            "Test|Test|Disconnected: no &lt;route&gt; to http://x.org||server|murk||[]",
        ],
    );
}

#[tokio::test]
async fn only_what_changed_is_sent() {
    let (mut r, a, mut s) = full().await;
    r.app.switch(a);
    let mut shown = Shown::default();
    let mut step = |r: &Rig, dirty: &[&str]| {
        let dirty: Vec<String> = dirty.iter().map(|s| s.to_string()).collect();
        let (next, c) = view::changes(&r.app, &shown, &dirty);
        shown = next;
        let n = r.app.buffers.get(r.app.active).map_or(0, |b| b.lines.len());
        (
            c.reset.map(|v| v.len() == n),
            c.appended.map_or(0, |v| v.len()),
            c.changed
                .iter()
                .map(|(i, _)| *i as usize)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(step(&r, &[]), (Some(true), 0, vec![]));
    assert_eq!(step(&r, &[]), (None, 0, vec![]));
    // The join at the end is folded into the one after it.
    let n = r.app.buffers[a].lines.len();
    s.say(":finn!u@h JOIN #a").await;
    s.say(":finn!u@h PRIVMSG #a :hi").await;
    r.sync(&mut s).await;
    assert_eq!(step(&r, &[]), (None, 2, vec![n - 1]));
    // A reaction changes its line only.
    s.say("@+draft/react=x;+draft/reply=m1 :Zoe!u@h TAGMSG #a")
        .await;
    r.sync(&mut s).await;
    let m1 = at("cargo", &r, a);
    assert_eq!(step(&r, &["m1", "unknown"]), (None, 0, vec![m1]));
    // Another conversation, and lines gone from this one.
    r.app.switch(0);
    assert_eq!(step(&r, &[]).0, Some(true));
    r.app.switch(a);
    step(&r, &[]);
    r.app.buffers[a].lines.clear();
    r.app.buffers[a].rev += 1;
    assert_eq!(step(&r, &[]).0, Some(true));
    r.app.buffers.clear();
    assert_eq!(step(&r, &[]).0, Some(true));
    assert_eq!(step(&r, &[]), (None, 0, vec![]));
}

#[test]
fn logged_lines() {
    let hit = |text: &str| murk_store::Stored {
        id: 1,
        network: "Test".into(),
        buffer: "#a".into(),
        kind: murk_core::LineKind::Privmsg,
        sender: Some("_bob".into()),
        text: text.into(),
        time: SystemTime::UNIX_EPOCH,
        msgid: None,
        own: false,
        highlight: false,
        reply_to: None,
    };
    let html = |text: &str, q: Option<&str>| {
        view::stored(&[hit(text)], q)[0]["html"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        html("The \x02Cargo\x02 <book>, cargo", Some("\"cargo\" x bo")),
        "The <b><u>Cargo</u></b> &lt;<b><u>bo</u></b>ok&gt;, <b><u>cargo</u></b>"
    );
    // Lowercasing changes the length, so nothing can be marked safely.
    assert_eq!(html("\u{130} cargo", Some("cargo")), "\u{130} cargo");
    assert_eq!(html("a & b", None), "a &amp; b");
    let all = view::stored(&[hit("x")], None);
    check(
        vec![brief(&all[0], &["when"])],
        &[
            r##"{"buffer":"#a","color":"#f2cdcd","html":"x","initial":"B","network":"Test","sender":"_bob"}"##,
        ],
    );
}

#[test]
fn profile() {
    let w = |idle, on| murk_core::Whois {
        nick: "zoe".into(),
        user: "u".into(),
        host: "h".into(),
        realname: "\x02Zoe\x02".into(),
        channels: vec!["#a".into()],
        idle_secs: Some(idle),
        signon: Some(on),
        secure: true,
        ..Default::default()
    };
    let now = 1_000_000;
    let got = [
        w(59, now - 60),
        w(3599, now - 3600 - 120),
        w(86399, now - 86400 * 2 - 7200),
    ]
    .map(|w| brief(&view::profile(w, now), &[]));
    check(
        got.to_vec(),
        &[
            r##"{"channels":["#a"],"color":"#f2cdcd","idle":"59s","initial":"Z","mask":"u@h","nick":"zoe","online":"1m","realname":"Zoe","secure":true}"##,
            r##"{"channels":["#a"],"color":"#f2cdcd","idle":"59m","initial":"Z","mask":"u@h","nick":"zoe","online":"1h 2m","realname":"Zoe","secure":true}"##,
            r##"{"channels":["#a"],"color":"#f2cdcd","idle":"23h 59m","initial":"Z","mask":"u@h","nick":"zoe","online":"2d 2h","realname":"Zoe","secure":true}"##,
        ],
    );
}
