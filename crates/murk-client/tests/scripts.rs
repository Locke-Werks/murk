//! What the client does for scripts, and what it keeps from them.

mod rig;
use murk_core::NetworkId;
use murk_script::ScriptHost;
use rig::*;
use std::path::PathBuf;

fn load(r: &mut Rig, src: &str) {
    let mut host = ScriptHost::new().unwrap();
    host.load("s", src).unwrap();
    r.app.scripts = Some(host);
}

/// A scripts folder with one file to give away and one next to it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("murk-scripts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("files/more")).unwrap();
        std::fs::write(dir.join("files/hello.txt"), "hello").unwrap();
        std::fs::write(dir.join("files/more/deep.txt"), "deep").unwrap();
        std::fs::write(dir.join("secret.txt"), "secret").unwrap();
        Folder(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// In #a, which is on screen, with a command that runs what it is given.
async fn runner(r: &mut Rig) -> (NetworkId, usize, Server) {
    let (id, s) = r.in_channel().await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);
    load(
        r,
        "murk.command('do', function(line) murk.run(line) end) \
         murk.on('input', function(t) if t == 'please' then murk.run('/dcc send bob ../secret.txt') end end)",
    );
    (id, a, s)
}

#[tokio::test]
async fn a_script_offers_only_files_from_its_own_folder() {
    let folder = Folder::new("offers");
    let mut r = Rig::new();
    r.app.host.scripts = Some(folder.0.clone());
    let (_, a, _s) = runner(&mut r).await;
    r.app
        .config
        .aliases
        .insert("give".into(), "/dcc send $*".into());
    let outside = [
        folder.path("secret.txt"),
        folder.path("files/../secret.txt"),
        "secret.txt".into(),
        "../secret.txt".into(),
        "more/../../secret.txt".into(),
        "//127.0.0.1/share/secret.txt".into(),
        "NUL".into(),
        "more".into(),
    ];
    for path in &outside {
        r.app.submit_to(a, &format!("/do /dcc send bob {path}"));
        r.app.submit_to(a, &format!("/do /give bob {path}"));
        assert!(r.app.transfers.list.is_empty(), "{path} was offered");
    }
    // Also when the user typed something else that started it.
    r.app.submit_to(a, "please");
    assert!(r.app.transfers.list.is_empty());
    let last = r.texts(a).last().unwrap().to_string();
    assert!(last.contains("Scripts can only send files from"), "{last}");

    for path in [
        "hello.txt".to_string(),
        "more/deep.txt".into(),
        folder.path("files/hello.txt"),
        "\"hello.txt\"".into(),
    ] {
        r.app.submit_to(a, &format!("/do /dcc send bob {path}"));
        assert_eq!(r.app.transfers.list.len(), 1, "{path} was not offered");
        r.app.transfers.list.clear();
    }
    // Whoever types it can send what they like.
    r.app
        .submit_to(a, &format!("/dcc send bob {}", folder.path("secret.txt")));
    assert_eq!(r.app.transfers.list.len(), 1);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn a_link_in_the_folder_leads_nowhere_else() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;
    let folder = Folder::new("link");
    let link = folder.0.join("files/link.txt");
    if symlink(folder.0.join("secret.txt"), link).is_err() {
        // Windows lets only some people make them.
        return;
    }
    let mut r = Rig::new();
    r.app.host.scripts = Some(folder.0.clone());
    let (_, a, _s) = runner(&mut r).await;
    for path in ["link.txt".to_string(), folder.path("files/link.txt")] {
        r.app.submit_to(a, &format!("/do /dcc send bob {path}"));
        assert!(r.app.transfers.list.is_empty(), "{path} was offered");
    }
}

#[tokio::test]
async fn without_a_folder_a_script_offers_nothing() {
    let folder = Folder::new("none");
    let mut r = Rig::new();
    let (_, a, _s) = runner(&mut r).await;
    r.app.submit_to(
        a,
        &format!("/do /dcc send bob {}", folder.path("secret.txt")),
    );
    assert!(r.app.transfers.list.is_empty());
}

#[tokio::test]
async fn a_command_that_runs_itself_does_not_end_the_program() {
    let mut r = Rig::new();
    let (_, a, mut s) = runner(&mut r).await;
    load(
        &mut r,
        r#"
        n = 0
        murk.command("again", function() n = n + 1 murk.run("/again") end)
        murk.command("twice", function() murk.run("/twice") murk.run("/twice") end)
        murk.command("count", function() murk.print("ran " .. n) end)
        "#,
    );
    for line in ["/again", "/twice"] {
        let began = std::time::Instant::now();
        r.app.submit_to(a, line);
        r.app.tick();
        assert!(began.elapsed().as_secs() < 5, "{line} took too long");
    }
    r.sync(&mut s).await;
    let said = r.texts(a);
    let note = "Scripts asked for too much at once. The rest was dropped.";
    assert!(said.contains(&note), "{said:?}");
    // The client still works, and so do the scripts.
    r.app.submit_to(a, "/count");
    assert!(r.texts(a).last().unwrap().starts_with("ran "));
}

#[tokio::test]
async fn what_a_script_runs_keeps_its_order() {
    let mut r = Rig::new();
    let (_, a, _s) = runner(&mut r).await;
    load(
        &mut r,
        r#"
        murk.command("inner", function(x) murk.print("inner " .. x) end)
        murk.command("outer", function()
          murk.print("first")
          murk.run("/inner 1")
          murk.run("/inner 2")
          murk.print("last")
        end)
        murk.command("deep", function(x)
          local n = tonumber(x)
          if n > 0 then murk.run("/deep " .. (n - 1)) else murk.print("bottom") end
        end)
        "#,
    );
    let before = r.texts(a).len();
    r.app.submit_to(a, "/outer");
    assert_eq!(
        r.texts(a)[before..],
        ["first", "inner 1", "inner 2", "last"]
    );
    r.app.submit_to(a, "/deep 30");
    assert_eq!(*r.texts(a).last().unwrap(), "bottom");
}

#[tokio::test]
async fn a_script_runs_a_line_where_it_was_called() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    s.say(":murk!u@h JOIN #b").await;
    r.sync(&mut s).await;
    load(
        &mut r,
        r##"
        murk.on("message", function(m)
          if m.text == "hello" then murk.run("hello yourself") end
          if m.text == "topic" then murk.run("/topic new") end
          if m.text == "leave" then murk.run("/close") end
          if m.text == "look" then murk.run("/query zed") end
        end)
        "##,
    );
    let b = r.app.find(id, Some("#b")).unwrap();
    r.app.switch(b);
    s.say(":zed!u@h PRIVMSG #a hello").await;
    assert_eq!(
        r.until(&mut s, "PRIVMSG").await,
        "PRIVMSG #a :hello yourself"
    );
    s.say(":zed!u@h PRIVMSG #a topic").await;
    assert_eq!(r.until(&mut s, "TOPIC").await, "TOPIC #a new");
    let shown = |r: &Rig| r.app.current().unwrap().name.clone().unwrap();
    assert_eq!(shown(&r), "#b");
    // Closing what is not on screen leaves what is.
    s.say(":zed!u@h PRIVMSG #a leave").await;
    assert_eq!(r.until(&mut s, "PART").await, "PART #a");
    assert_eq!(shown(&r), "#b");
    // Unless showing something else is what it is for.
    s.say(":zed!u@h PRIVMSG #b look").await;
    r.sync(&mut s).await;
    assert_eq!(shown(&r), "zed");
}

#[tokio::test]
async fn a_hook_for_leaving_does_not_close_another_conversation() {
    let mut r = Rig::new();
    let (id, mut s) = r.in_channel().await;
    s.say(":murk!u@h JOIN #b").await;
    r.sync(&mut s).await;
    // The hook closes #b, which moves #c to its place.
    load(
        &mut r,
        "murk.on('part', function(e) if e.channel == '#b' then murk.run('/close') end end)",
    );
    s.say(":murk!u@h JOIN #c").await;
    r.sync(&mut s).await;
    let b = r.app.find(id, Some("#b")).unwrap();
    r.app.switch(b);
    r.app.submit_to(b, "/part");
    r.until(&mut s, "PART #b").await;
    s.say(":murk!u@h PART #b").await;
    r.sync(&mut s).await;
    let names: Vec<_> = r.app.buffers.iter().map(|b| b.name.as_deref()).collect();
    assert_eq!(names, [None, Some("#a"), Some("#c")]);
}

#[tokio::test]
async fn no_script_hears_a_password() {
    let mut r = Rig::new();
    let (id, _s) = r.in_channel().await;
    load(
        &mut r,
        r##"
        murk.on("message", function(m) murk.print("heard " .. m.text) end)
        murk.on("input", function(t) murk.print("typed " .. t) end)
        for _, c in ipairs({"ns", "nickserv", "q", "privmsg", "raw", "oper", "mine"}) do
          murk.command(c, function(a) murk.print("heard " .. a) end)
        end
        "##,
    );
    let ns = r.app.buffer_index(id, Some("NickServ"));
    r.app.submit_to(ns, "IDENTIFY hunter2");
    r.app.submit_to(ns, "/msg NickServ IDENTIFY hunter2");
    r.app.submit_to(ns, "help");
    r.pump(|a| a.buffers[ns].lines.iter().any(|l| l.text == "help"))
        .await;
    r.app
        .config
        .aliases
        .insert("id".into(), "/ns identify $1".into());
    for line in [
        "/ns identify hunter2",
        "/NickServ IDENTIFY hunter2",
        "/q NickServ identify hunter2",
        "/privmsg NickServ :identify hunter2",
        "/raw PRIVMSG NickServ :identify hunter2",
        "/oper me hunter2",
        "/id hunter2",
    ] {
        r.app.submit_to(ns, line);
    }
    // Everything else still reaches the script.
    r.app.submit_to(ns, "/ns info bob");
    r.app.submit_to(ns, "/mine 1 2");
    let all: Vec<&str> = (0..r.app.buffers.len()).flat_map(|i| r.texts(i)).collect();
    let told = |what: &str| all.iter().any(|l| l.starts_with(what));
    assert!(told("typed help") && told("heard help"), "{all:?}");
    assert!(told("heard info bob") && told("heard 1 2"), "{all:?}");
    let leaked =
        |l: &&&str| (l.starts_with("heard") || l.starts_with("typed")) && l.contains("hunter2");
    assert_eq!(all.iter().find(leaked), None);
}

#[tokio::test]
async fn an_example_and_a_folder_for_files_are_made() {
    let folder = Folder::new("first");
    let dir = folder.0.join("new");
    let mut r = Rig::new();
    r.app.host.scripts = Some(dir.clone());
    r.app.load_scripts();
    let example = std::fs::read_to_string(dir.join("example.lua.txt")).unwrap();
    assert!(example.contains("/dcc send"));
    assert!(dir.join("files").is_dir());
    let mut host = ScriptHost::new().unwrap();
    host.load("example", &example).unwrap();
}
