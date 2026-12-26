//! The line that opens a conversation used to be shown twice: once from the log it
//! had just been written to, and once for itself.

mod rig;
use murk_config::Config;
use murk_store::Store;
use rig::*;

fn one_network() -> Config {
    Config {
        networks: vec![network("Test")],
        ..Default::default()
    }
}

async fn message_from_zed(r: &mut Rig) -> (Vec<String>, Server) {
    let (id, mut s) = r.connect().await;
    s.say(":zed!u@h PRIVMSG murk :hi").await;
    r.sync(&mut s).await;
    let i = r.app.find(id, Some("zed")).unwrap();
    assert_eq!(r.app.buffers[i].unread, 1);
    let texts = r.texts(i).iter().map(|t| t.to_string()).collect();
    (texts, s)
}

fn logged(r: &Rig) -> Vec<String> {
    let store = r.app.store.as_ref().unwrap();
    let page = store.page("Test", "zed", None, 100).unwrap();
    page.into_iter().map(|l| l.text).collect()
}

#[tokio::test]
async fn a_first_message_is_shown_and_logged_once() {
    let mut r = Rig::new();
    assert_eq!(message_from_zed(&mut r).await.0, ["hi"]);
    assert_eq!(logged(&r), ["hi"]);
}

#[tokio::test]
async fn a_first_message_is_shown_once_without_a_log() {
    let mut r = Rig::with(one_network(), None);
    assert_eq!(message_from_zed(&mut r).await.0, ["hi"]);
}

#[tokio::test]
async fn a_first_message_follows_what_was_logged_before() {
    let mut earlier = Rig::new();
    let (_, mut s) = message_from_zed(&mut earlier).await;
    s.say(":zed!u@h PRIVMSG murk :bye").await;
    earlier.sync(&mut s).await;
    let store: Store = earlier.app.store.take().unwrap();

    let mut r = Rig::with(one_network(), Some(store));
    assert_eq!(message_from_zed(&mut r).await.0, ["hi", "bye", "hi"]);
    assert_eq!(logged(&r), ["hi", "bye", "hi"]);
}

/// Scripts were not affected: they hear about a line before it is shown.
#[tokio::test]
async fn scripts_see_a_first_message_once() {
    let mut r = Rig::new();
    let mut host = murk_script::ScriptHost::new().unwrap();
    host.load(
        "count",
        r##"
        local n = 0
        murk.on("message", function(m)
          if m.nick == "zed" then n = n + 1; murk.say("#log", "seen " .. n) end
        end)
        "##,
    )
    .unwrap();
    r.app.scripts = Some(host);
    let (_, mut s) = message_from_zed(&mut r).await;
    assert_eq!(s.until("PRIVMSG").await.unwrap(), "PRIVMSG #log :seen 1");
    r.app.submit_to(0, "/msg #log end");
    assert_eq!(s.until("PRIVMSG").await.unwrap(), "PRIVMSG #log end");
}
