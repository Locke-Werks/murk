//! Two programs with one log: no waiting message goes out twice, and none is lost
//! without a word, whichever of them ends first and however.

mod rig;
use murk_core::{ConnState, NetworkId};
use murk_store::Store;
use rig::*;
use std::path::PathBuf;

struct Log(PathBuf);

impl Log {
    fn new(name: &str) -> Log {
        let dir = std::env::temp_dir().join(format!("murk-share-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Log(dir)
    }

    /// A program with this log. `shared` when another one looks after it.
    fn program(&self, shared: bool) -> Rig {
        let mut r = Rig::new();
        r.app.store = Some(Store::open(self.0.join("logs.db")).unwrap());
        r.app.options.keep_unsent = true;
        r.app.options.log_shared = shared;
        r.app.rejoin = true;
        r
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn join(r: &mut Rig) -> Server {
    let mut s = r.accept().await;
    s.say(":murk!u@h JOIN #a").await;
    r.sync(&mut s).await;
    s
}

/// Was in #a, and has no connection now.
async fn offline(r: &mut Rig) -> (NetworkId, usize) {
    let id = r.app.connect("Test").unwrap();
    let s = join(r).await;
    drop(s);
    r.pump(|a| {
        let mut all = a.networks.values();
        all.all(|n| n.state == ConnState::Disconnected)
    })
    .await;
    r.refuse(true);
    let a = r.app.find(id, Some("#a")).unwrap();
    (id, a)
}

/// What it sends once it is back in #a.
async fn sends(r: &mut Rig) -> Vec<String> {
    r.refuse(false);
    r.app.reconnect_now(None);
    let mut s = join(r).await;
    said(r, &mut s).await
}

async fn said(r: &mut Rig, s: &mut Server) -> Vec<String> {
    // Longer than the send limit holds back a handful.
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    let sent = s.sent().await;
    r.drain();
    let text = |l: &String| {
        l.strip_prefix("PRIVMSG #a ")
            .map(|t| t.trim_start_matches(':').into())
    };
    sent.iter().filter_map(text).collect()
}

fn told(r: &Rig, text: &str) -> usize {
    let lines = r.app.buffers.iter().flat_map(|b| &b.lines);
    lines.filter(|l| l.text.ends_with(text)).count()
}

#[tokio::test(start_paused = true)]
async fn a_second_program_leaves_what_waits_in_the_first() {
    let log = Log::new("second");
    let mut first = log.program(false);
    let (_, a) = offline(&mut first).await;
    first.app.submit_to(a, "one");

    let mut second = log.program(true);
    second.app.connect("Test").unwrap();
    let mut s = join(&mut second).await;
    assert_eq!(said(&mut second, &mut s).await, [""; 0]);
    assert_eq!(told(&second, "one"), 0);
    assert_eq!(sends(&mut first).await, ["one"]);
}

#[tokio::test(start_paused = true)]
async fn the_second_takes_over_from_a_killed_first() {
    let log = Log::new("takes-over");
    let mut first = log.program(false);
    let (_, a) = offline(&mut first).await;
    first.app.submit_to(a, "one");
    let mut second = log.program(true);
    second.app.connect("Test").unwrap();
    let mut s = join(&mut second).await;
    drop(first);

    second.app.take_over_unsent();
    assert_eq!(said(&mut second, &mut s).await, ["one"]);
    // Nothing is left for a third.
    let mut third = log.program(false);
    third.app.connect("Test").unwrap();
    let mut s = join(&mut third).await;
    assert_eq!(said(&mut third, &mut s).await, [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn what_the_second_has_itself_goes_out_once_after_it_took_over() {
    let log = Log::new("own");
    let first = log.program(false);
    let mut second = log.program(true);
    let (_, a) = offline(&mut second).await;
    second.app.submit_to(a, "mine");
    drop(first);
    second.app.take_over_unsent();
    assert_eq!(told(&second, "last time: mine"), 0);
    let kept = |r: &Rig| r.app.store.as_ref().unwrap().unsent("Test").unwrap();
    // From here on it survives a kill as one that goes out by itself.
    assert!(matches!(&kept(&second)[..], [u] if !u.held && !u.in_doubt));
    assert_eq!(sends(&mut second).await, ["mine"]);
    assert!(kept(&second).is_empty());
}

#[tokio::test(start_paused = true)]
async fn what_a_killed_second_had_is_told_and_not_sent() {
    let log = Log::new("killed-second");
    let mut second = log.program(true);
    let (_, a) = offline(&mut second).await;
    second.app.submit_to(a, "one");
    // One that starts while the second still runs must not send it either.
    let mut next = log.program(false);
    next.app.connect("Test").unwrap();
    let mut s = join(&mut next).await;
    assert_eq!(said(&mut next, &mut s).await, [""; 0]);
    assert_eq!(told(&next, "This may not have arrived last time: one"), 1);
    let at = next.app.networks.keys().next().copied().unwrap();
    let conversation = next.app.find(at, Some("#a")).unwrap();
    assert!(
        next.texts(conversation)
            .contains(&"This may not have arrived last time: one")
    );
}

#[tokio::test(start_paused = true)]
async fn what_a_closed_second_had_waits_for_the_next_start() {
    let log = Log::new("closed-second");
    let mut second = log.program(true);
    let (_, a) = offline(&mut second).await;
    second.app.submit_to(a, "one");
    second.app.submit_quit();
    drop(second);
    let mut next = log.program(false);
    next.app.connect("Test").unwrap();
    let mut s = join(&mut next).await;
    assert_eq!(said(&mut next, &mut s).await, ["one"]);
}

#[tokio::test(start_paused = true)]
async fn a_password_for_a_service_is_not_kept_by_a_second_program_either() {
    let log = Log::new("password");
    let mut second = log.program(true);
    let (id, _) = offline(&mut second).await;
    let to = second.app.buffer_index(id, Some("NickServ"));
    second.app.submit_to(to, "IDENTIFY hunter2");
    second.app.submit_quit();
    let store = second.app.store.as_ref().unwrap();
    assert!(store.unsent("Test").unwrap().is_empty());
}
