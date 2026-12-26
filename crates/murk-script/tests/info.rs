//! What is told about each script.

use murk_script::{Ctx, Message, ScriptError, ScriptHost, ScriptInfo};
use std::time::{Duration, Instant};

fn info(h: &ScriptHost, name: &str) -> ScriptInfo {
    h.scripts().into_iter().find(|s| s.name == name).unwrap()
}

fn error(script: &str, line: Option<u32>, message: &str) -> Option<ScriptError> {
    Some(ScriptError {
        script: script.into(),
        line,
        message: message.into(),
    })
}

#[test]
fn everything_registered_belongs_to_a_script() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "one",
        r#"
        murk.on("join", function() end)
        murk.on("message", function() end)
        murk.on("message", function() end)
        murk.command("both", function() end, "from one")
        murk.command("more", function()
          murk.on("part", function() end)
          murk.timer(1, function() end)
        end)
        "#,
    )
    .unwrap();
    h.load(
        "two",
        r#"
        murk.command("both", function() end, "from two")
        murk.timer(1, function() end)
        murk.timer(1, function() end, true)
        "#,
    )
    .unwrap();
    // Registered while called, after another script was loaded.
    h.run_command(&Ctx::default(), "more", "").unwrap().unwrap();

    let one = info(&h, "one");
    assert_eq!(one.events, ["message", "join", "part"]);
    assert_eq!(one.commands, [("more".to_string(), "/more".to_string())]);
    assert_eq!(one.timers, 1);
    let two = info(&h, "two");
    assert!(two.events.is_empty() && two.loaded);
    assert_eq!(two.commands, [("both".to_string(), "from two".to_string())]);
    assert_eq!((two.timers, two.stopped, two.last_error), (2, None, None));

    h.tick(Instant::now() + Duration::from_secs(5));
    assert_eq!((info(&h, "one").timers, info(&h, "two").timers), (0, 1));
}

#[test]
fn a_mistake_is_found_by_its_line() {
    let mut h = ScriptHost::new().unwrap();
    let e = h.load("syntax", "local a = 1\nlocal = 2").unwrap_err();
    assert!(e.starts_with("syntax: syntax error: syntax.lua:2: "), "{e}");
    let s = info(&h, "syntax");
    assert!(!s.loaded);
    let got = s.last_error.unwrap();
    assert_eq!((got.script.as_str(), got.line), ("syntax", Some(2)));
    assert!(got.message.starts_with("<name> expected"), "{got:?}");

    // Raised by us, not by Lua: the line comes from the call.
    h.load("event", "\n\nmurk.on('nonsense', function() end)")
        .unwrap_err();
    let got = info(&h, "event").last_error.unwrap();
    assert_eq!((got.script.as_str(), got.line), ("event", Some(3)));
    assert!(got.message.starts_with("unknown event 'nonsense'"));

    // Lua shortens this name in what it says.
    let long = "a-script-with-a-name-that-is-longer-than-lua-cares-to-print-in-full";
    h.load(long, "\nerror('no')").unwrap_err();
    assert_eq!(info(&h, long).last_error, error(long, Some(2), "no"));
    assert!(h.loaded().is_empty());

    // Loading it again, repaired, clears the mistake.
    h.load("syntax", "local a = 1").unwrap();
    let s = info(&h, "syntax");
    assert!(s.loaded && s.last_error.is_none());
    assert_eq!(h.scripts().len(), 3);
}

#[test]
fn an_error_names_the_script_its_line_is_in() {
    let mut h = ScriptHost::new().unwrap();
    h.load("lib", "function helper()\n  error('broken')\nend")
        .unwrap();
    h.load("user", "murk.on('message', function() helper() end)")
        .unwrap();
    let e = h
        .on_message(&Ctx::default(), &Message::default())
        .unwrap_err();
    assert_eq!(e, "runtime error: lib.lua:2: broken");
    assert_eq!(info(&h, "user").last_error, error("lib", Some(2), "broken"));
    assert_eq!(info(&h, "lib").last_error, None);
    // A mistake is not the time limit.
    assert_eq!(info(&h, "user").stopped, None);
}

#[test]
fn a_script_that_took_too_long_says_so() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "slow",
        "murk.command('slow', function()\n  while true do end\nend)\n\
         murk.command('liar', function() error('stopped after 100 ms') end)",
    )
    .unwrap();
    let c = Ctx::default();
    h.run_command(&c, "liar", "").unwrap().unwrap_err();
    assert_eq!(info(&h, "slow").stopped, None);

    h.run_command(&c, "slow", "").unwrap().unwrap_err();
    let s = info(&h, "slow");
    assert_eq!(s.stopped.as_deref(), Some("stopped after 100 ms"));
    assert_eq!(s.last_error, error("slow", Some(2), "stopped after 100 ms"));
}

#[test]
fn a_file_that_cannot_be_read_is_listed() {
    let dir = std::env::temp_dir().join(format!("murk-script-info-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bad.lua"), [0xff, 0xfe]).unwrap();
    std::fs::write(dir.join("good.lua"), "").unwrap();
    let mut h = ScriptHost::new().unwrap();
    let errors = h.load_dir(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(errors.len(), 1);
    let bad = info(&h, "bad");
    assert!(!bad.loaded);
    assert_eq!(bad.last_error.unwrap().line, None);
    assert!(info(&h, "good").loaded);
}
