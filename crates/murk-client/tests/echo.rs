//! Servers that repeat our messages without saying which one they mean: with
//! `echo-message`, but without `labeled-response`. Our line is in the log only once it
//! was repeated, so until then the message has to be kept.

mod rig;
use murk_client::Queued;
use murk_core::{ConnState, NetworkId};
use murk_store::Store;
use rig::*;

const CAPS: &str = "batch echo-message message-tags server-time";

/// A log on disk, gone with this.
struct Log(std::path::PathBuf);

impl Log {
    fn new(name: &str) -> Log {
        let dir = std::env::temp_dir().join(format!("murk-echo-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Log(dir)
    }

    fn open(&self) -> Store {
        Store::open(self.0.join("murk.db")).unwrap()
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Connected and in #a.
async fn in_channel(r: &mut Rig) -> (NetworkId, usize, Server) {
    r.app.options.quiet_outbox = true;
    r.app.options.keep_unsent = true;
    r.app.rejoin = true;
    let id = r.app.connect("Test").unwrap();
    let mut s = r.accept_with(CAPS).await;
    s.say(":murk!u@h JOIN #a").await;
    r.pump(|a| a.find(id, Some("#a")).is_some_and(|i| a.buffers[i].joined))
        .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    (id, a, s)
}

/// Both messages reach the server, which has repeated only the first so far.
async fn one_of_two_repeated(r: &mut Rig, a: usize, s: &mut Server) {
    r.app.submit_to(a, "first");
    r.app.submit_to(a, "second");
    assert_eq!(r.until(s, "PRIVMSG").await, "PRIVMSG #a first");
    assert_eq!(r.until(s, "PRIVMSG").await, "PRIVMSG #a second");
    s.say("@msgid=x1 :murk!u@h PRIVMSG #a :first").await;
    r.sync(s).await;
    let shown = r.texts(a);
    assert!(shown.contains(&"first"), "{shown:?}");
    assert!(!shown.contains(&"second"), "{shown:?}");
}

/// The second message is offered as one that may have arrived, the first is settled.
fn only_the_second_is_in_doubt(outbox: &[Queued]) {
    let back: Vec<_> = outbox
        .iter()
        .map(|q| (q.target.as_str(), q.text.as_str(), q.expired, q.in_doubt))
        .collect();
    assert_eq!(
        back,
        [("#a", "second", true, true)],
        "the message that was written and not repeated is lost"
    );
}

#[tokio::test(start_paused = true)]
async fn echo_missing_when_the_program_is_killed() {
    let log = Log::new("killed");
    let mut r = Rig::new();
    r.app.store = Some(log.open());
    let (_, a, mut s) = in_channel(&mut r).await;
    one_of_two_repeated(&mut r, a, &mut s).await;
    let config = r.app.config.clone();
    drop(r);

    let mut r = Rig::with(config, Some(log.open()));
    let (_, _, mut s) = in_channel(&mut r).await;
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
    only_the_second_is_in_doubt(&r.app.outbox);
}

#[tokio::test(start_paused = true)]
async fn echo_missing_when_the_connection_ends() {
    let mut r = Rig::new();
    let (id, a, mut s) = in_channel(&mut r).await;
    one_of_two_repeated(&mut r, a, &mut s).await;
    drop(s);
    r.pump(|a| a.networks[&id].state == ConnState::Disconnected)
        .await;
    only_the_second_is_in_doubt(&r.app.outbox);

    // It does not go out by itself after the reconnect.
    let (_, _, mut s) = in_channel(&mut r).await;
    let sent = s.sent().await;
    assert!(!sent.iter().any(|l| l.contains("PRIVMSG")), "{sent:?}");
    only_the_second_is_in_doubt(&r.app.outbox);
}
