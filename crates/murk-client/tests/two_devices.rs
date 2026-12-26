//! One account on two devices, on a server that keeps them alike: it repeats what one
//! of them does to the other.

mod rig;
use murk_client::App;
use murk_core::NetworkId;
use rig::*;
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

const CAPS: &str = "batch draft/read-marker echo-message labeled-response message-tags server-time";

struct Device {
    r: Rig,
    s: Server,
    id: NetworkId,
}

/// The server's part, and both of its clients.
struct Pair {
    on: [Device; 2],
    marks: HashMap<String, String>,
    said: u32,
    caps: String,
}

/// The value of a tag in the front of a line, and the line without its tags.
fn untag<'a>(line: &'a str, tag: &str) -> (Option<&'a str>, &'a str) {
    let Some((tags, rest)) = line.strip_prefix('@').and_then(|l| l.split_once(' ')) else {
        return (None, line);
    };
    let value = tags.split(';').find_map(|t| t.split_once('='));
    (value.filter(|(k, _)| *k == tag).map(|(_, v)| v), rest)
}

/// Minutes from now on, as a test is over within a few milliseconds.
fn stamp(minute: u32) -> String {
    let start = SystemTime::now();
    murk_core::time::format(start + Duration::from_secs(60) * minute)
}

impl Pair {
    async fn new(caps: &str) -> Pair {
        let device = async || {
            let mut r = Rig::new();
            r.app.options.sync_read = true;
            let id = r.app.connect("Test").unwrap();
            let s = r.accept_with(caps).await;
            Device { r, s, id }
        };
        Pair {
            on: [device().await, device().await],
            marks: HashMap::new(),
            said: 0,
            caps: caps.into(),
        }
    }

    async fn both(&mut self, line: &str) {
        for d in &mut self.on {
            d.s.say(line).await;
        }
    }

    /// Somebody else says something.
    async fn hear(&mut self, nick: &str, target: &str, text: &str) {
        self.said += 1;
        let line = format!(
            "@msgid=h{};time={} :{nick}!u@h PRIVMSG {target} :{text}",
            self.said,
            stamp(self.said)
        );
        self.both(&line).await;
        self.settle().await;
    }

    /// Answer and repeat until neither device has anything more to say. Returns the
    /// read marks they sent.
    async fn settle(&mut self) -> Vec<(usize, String)> {
        let mut told = Vec::new();
        let mut quiet = 0;
        for _ in 0..30 {
            quiet += 1;
            for i in 0..2 {
                // Longer than the pause between two marks.
                tokio::time::sleep(Duration::from_secs(10)).await;
                self.on[i].r.app.tick();
                self.on[i].r.drain();
                tokio::time::sleep(Duration::from_secs(1)).await;
                for line in self.on[i].s.sent().await {
                    quiet = 0;
                    self.serve(i, &line, &mut told).await;
                }
                self.on[i].r.drain();
            }
            // What the last round brought may still have an answer.
            if quiet > 2 {
                return told;
            }
        }
        panic!("they never stop: {told:?}");
    }

    async fn serve(&mut self, from: usize, line: &str, told: &mut Vec<(usize, String)>) {
        let (label, line) = untag(line, "label");
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let target = rest.split(' ').next().unwrap_or("").to_string();
        match command {
            "PRIVMSG" => {
                self.said += 1;
                let tags = format!("msgid=o{};time={}", self.said, stamp(self.said));
                for (i, d) in self.on.iter_mut().enumerate() {
                    let label = match label.filter(|_| i == from) {
                        Some(l) => format!(";label={l}"),
                        None => String::new(),
                    };
                    let line = format!("@{tags}{label} :murk!u@h {line}");
                    d.s.say(&line).await;
                }
            }
            "MARKREAD" => {
                assert!(self.caps.contains("read-marker"), "not asked for: {line}");
                let now = self.marks.entry(target.to_lowercase()).or_default();
                let Some((_, time)) = rest.split_once(" timestamp=") else {
                    let known = match now.as_str() {
                        "" => "*".to_string(),
                        t => format!("timestamp={t}"),
                    };
                    let answer = format!(":srv MARKREAD {target} {known}");
                    self.on[from].s.say(&answer).await;
                    return;
                };
                told.push((from, target.clone()));
                if now.as_str() < time {
                    *now = time.to_string();
                    let news = format!(":srv MARKREAD {target} timestamp={time}");
                    self.both(&news).await;
                } else {
                    let news = format!(":srv MARKREAD {target} timestamp={now}");
                    self.on[from].s.say(&news).await;
                }
            }
            "JOIN" | "PART" => {
                self.both(&format!(":murk!u@h {command} {target}")).await;
                if command == "JOIN" && self.caps.contains("read-marker") {
                    self.both(&format!(":srv MARKREAD {target} *")).await;
                }
            }
            _ => {}
        }
    }

    fn at(&self, i: usize, name: &str) -> usize {
        let d = &self.on[i];
        d.r.app.find(d.id, Some(name)).unwrap()
    }

    fn unread(&self, i: usize, name: &str) -> u32 {
        self.on[i].r.app.buffers[self.at(i, name)].unread
    }

    fn show(&mut self, i: usize, name: &str) {
        let at = self.at(i, name);
        self.on[i].r.app.switch(at);
    }

    fn app(&mut self, i: usize) -> &mut App {
        &mut self.on[i].r.app
    }

    fn chat(&self, i: usize, name: &str) -> Vec<(bool, String)> {
        let lines = &self.on[i].r.app.buffers[self.at(i, name)].lines;
        let chat = lines.iter().filter(|l| l.is_chat());
        chat.map(|l| (l.own, l.text.clone())).collect()
    }

    /// Both in #a and #b, with the server's own conversation on screen.
    async fn joined(caps: &str) -> Pair {
        let mut p = Pair::new(caps).await;
        for name in ["#a", "#b"] {
            p.app(0).submit_to(0, &format!("/join {name}"));
            p.settle().await;
        }
        for i in 0..2 {
            p.app(i).switch(0);
        }
        p.settle().await;
        p
    }
}

#[tokio::test(start_paused = true)]
async fn what_is_read_on_one_is_read_on_the_other() {
    let mut p = Pair::joined(CAPS).await;
    p.hear("bob", "#a", "one").await;
    p.hear("bob", "murk", "psst").await;
    assert_eq!((p.unread(1, "#a"), p.unread(1, "bob")), (1, 1));
    for name in ["#a", "bob"] {
        // Showing it is not reading it, when nobody is there.
        p.show(0, name);
        p.app(0).set_reading(false);
        assert!(p.settle().await.is_empty());
        assert_eq!(p.unread(1, name), 1);

        p.app(0).set_reading(true);
        // One mark, and no answer from the other one.
        assert_eq!(p.settle().await, [(0, name.to_string())]);
        assert_eq!(p.unread(1, name), 0);
    }
    // What comes in while somebody reads is read, too.
    p.show(0, "#a");
    p.hear("bob", "#a", "two").await;
    assert_eq!(p.unread(1, "#a"), 0);
    // Now the other one goes on, and the first is away.
    p.app(0).set_reading(false);
    p.app(0).switch(0);
    p.hear("bob", "#a", "three").await;
    assert_eq!((p.unread(0, "#a"), p.unread(1, "#a")), (1, 1));
    p.show(1, "#a");
    p.app(1).set_reading(true);
    p.settle().await;
    assert_eq!(p.unread(0, "#a"), 0);
}

#[tokio::test(start_paused = true)]
async fn the_line_between_old_and_new_stays_while_one_reads() {
    let mut p = Pair::joined(CAPS).await;
    p.hear("bob", "#a", "one").await;
    p.show(0, "#a");
    p.app(0).set_reading(true);
    let a = p.at(0, "#a");
    let before = p.app(0).buffers[a].read_marker;
    assert_eq!(p.settle().await.len(), 1);
    assert_eq!(p.app(0).buffers[a].read_marker, before);
    // It is gone once the conversation was left, and that is no news to anybody.
    p.app(0).switch(0);
    assert!(p.app(0).buffers[a].read_marker > before);
    assert!(p.settle().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_mark_never_goes_back() {
    let mut p = Pair::joined(CAPS).await;
    p.hear("bob", "#a", "one").await;
    p.show(0, "#a");
    p.app(0).set_reading(true);
    p.settle().await;
    let mark = p.marks["#a"].clone();
    let a = p.at(1, "#a");
    let here = p.app(1).buffers[a].read_marker;
    // Said late, by a device that was behind.
    p.both(":srv MARKREAD #a timestamp=2020-01-01T00:00:00.000Z")
        .await;
    p.both(":srv MARKREAD #a *").await;
    p.settle().await;
    assert_eq!(p.app(1).buffers[a].read_marker, here);
    assert_eq!(p.marks["#a"], mark);
    // Also where no conversation is open.
    let new = ":srv MARKREAD #closed timestamp=2026-01-02T00:00:00.000Z";
    p.both(new).await;
    p.both(":srv MARKREAD #closed timestamp=2026-01-01T00:00:00.000Z")
        .await;
    p.settle().await;
    let store = p.app(1).store.as_ref().unwrap();
    let kept = store.read_marker("Test", "#closed").unwrap().unwrap();
    assert_eq!(murk_core::time::format(kept), "2026-01-02T00:00:00.000Z");
}

#[tokio::test(start_paused = true)]
async fn a_private_conversation_is_asked_about_on_connecting() {
    let mut p = Pair::joined(CAPS).await;
    p.hear("bob", "murk", "psst").await;
    assert_eq!(p.unread(1, "bob"), 1);
    // The other device reads it while this one has no connection.
    let caps = p.caps.clone();
    let d = &mut p.on[1];
    let id = d.id;
    d.r.app.disconnect(id);
    d.r.pump(|a| a.networks[&id].state == murk_core::ConnState::Disconnected)
        .await;
    p.marks.insert("bob".into(), stamp(p.said + 1));
    let d = &mut p.on[1];
    d.r.app.engine.send(id, murk_core::Command::Connect);
    d.s = d.r.accept_with(&caps).await;
    p.settle().await;
    assert_eq!(p.unread(1, "bob"), 0);
}

/// A script that shows something else says nothing about the conversation it was
/// called in.
#[tokio::test(start_paused = true)]
async fn a_script_reads_nothing() {
    let mut p = Pair::joined(CAPS).await;
    let mut host = murk_script::ScriptHost::new().unwrap();
    let hook =
        "murk.on('message', function(m) if m.text == 'go' then murk.run('/window #b') end end)";
    host.load("s", hook).unwrap();
    p.app(0).scripts = Some(host);
    let before = p.marks.clone();
    p.hear("bob", "#a", "go").await;
    assert_eq!(p.at(0, "#b"), p.app(0).active);
    assert_eq!(p.marks, before);
    assert_eq!((p.unread(0, "#a"), p.unread(1, "#a")), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn own_words_are_no_news_to_the_other_device() {
    let mut p = Pair::joined(CAPS).await;
    p.show(0, "#a");
    p.app(0).set_reading(true);
    let a = p.at(0, "#a");
    p.app(0).submit_to(a, "hello");
    assert!(p.settle().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_server_without_marks_is_not_bothered() {
    let caps = "batch echo-message labeled-response message-tags server-time";
    let mut p = Pair::joined(caps).await;
    p.hear("bob", "#a", "one").await;
    p.hear("bob", "murk", "psst").await;
    p.show(0, "#a");
    p.app(0).set_reading(true);
    assert!(p.settle().await.is_empty());
    assert_eq!((p.unread(0, "#a"), p.unread(1, "#a")), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn own_messages_appear_once_on_both() {
    let mut p = Pair::joined(CAPS).await;
    for quiet in [false, true] {
        for i in 0..2 {
            // The way the clients keep a message until the server has it.
            p.app(i).options.keep_unsent = quiet;
        }
        for (i, name) in [(0, "#a"), (1, "#a"), (0, "bob"), (1, "bob")] {
            let text = format!("hello {i} {quiet}");
            p.app(i).submit_to(0, &format!("/msg {name} {text}"));
            // The same words again are another message.
            p.app(i).submit_to(0, &format!("/msg {name} {text}"));
            p.settle().await;
            for on in 0..2 {
                let same = |l: &&(bool, String)| **l == (true, text.clone());
                let shown = p.chat(on, name);
                assert_eq!(
                    shown.iter().filter(same).count(),
                    2,
                    "{on} {name}: {shown:?}"
                );
                assert_eq!(p.unread(on, name), 0);
            }
        }
    }
    // Not taken for a conversation with ourselves.
    assert!(
        p.on.iter()
            .all(|d| d.r.app.find(d.id, Some("murk")).is_none())
    );
    assert!(p.on.iter().all(|d| d.r.app.outbox.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn coming_and_going_is_followed() {
    let mut p = Pair::joined(CAPS).await;
    for i in 0..2 {
        p.show(i, "#b");
    }
    p.app(0).submit_to(0, "/join #new");
    p.settle().await;
    let joined = |p: &Pair, i: usize, name: &str| p.on[i].r.app.buffers[p.at(i, name)].joined;
    assert!(joined(&p, 0, "#new") && joined(&p, 1, "#new"));
    let shown = |p: &Pair, i: usize| p.on[i].r.app.current().unwrap().name.clone();
    // Only where it was asked for does it come up.
    assert_eq!(shown(&p, 0).as_deref(), Some("#new"));
    assert_eq!(shown(&p, 1).as_deref(), Some("#b"));

    p.app(0).submit_to(0, "/part #new");
    p.settle().await;
    let d = &p.on[0];
    assert_eq!(d.r.app.find(d.id, Some("#new")), None);
    // What was said stays to be read where nobody closed it.
    assert!(!joined(&p, 1, "#new"));
    assert_eq!(shown(&p, 1).as_deref(), Some("#b"));
}
