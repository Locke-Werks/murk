//! What a script cannot do: read files, run without an end, or fill the memory.

use super::*;

fn ctx() -> Ctx {
    Ctx {
        network: 1,
        buffer: Some("#murk".into()),
    }
}

/// Run `f` elsewhere and fail, rather than hang, when it does not come back.
pub(crate) fn within(limit: Duration, f: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    rx.recv_timeout(limit)
        .expect("the script was not stopped, or a check in it failed");
}

/// The error of a command with this body, which has to come within a few seconds.
fn stopped(body: &'static str) {
    within(Duration::from_secs(10), move || {
        let mut h = ScriptHost::new().unwrap();
        let src = format!("murk.command('go', function() {body} end)");
        h.load("s", &src).unwrap();
        // Twice, since what one call leaves behind may be used by the next.
        for _ in 0..2 {
            let e = h.run_command(&ctx(), "go", "").unwrap().unwrap_err();
            assert!(e.contains("stopped after 100 ms"), "{body}: {e}");
        }
        let info = h.scripts().remove(0);
        assert_eq!(info.stopped.as_deref(), Some("stopped after 100 ms"));
    });
}

#[test]
fn no_script_reads_a_file() {
    let dir = std::env::temp_dir().join(format!("murk-script-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("other.lua");
    std::fs::write(&file, "return 1").unwrap();
    let path = file.to_string_lossy().replace('\\', "/");
    let mut h = ScriptHost::new().unwrap();
    for call in ["dofile", "loadfile"] {
        let r = h.load("s", &format!("assert({call}('{path}'))"));
        assert!(r.is_err(), "{call} opened a file");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn compiled_code_is_refused_and_text_is_not() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "s",
        r#"
        local code = string.dump(function() return 7 end)
        for _, mode in ipairs({"b", "bt", "t"}) do
          assert(load(code, "x", mode) == nil, "compiled code was taken")
        end
        assert(load(code) == nil, "compiled code was taken")
        assert(load("return 7")() == 7)
        assert(load("return x", "x", "t", {x = 8})() == 8)
        local parts = {"return ", "9"}
        assert(load(function() return table.remove(parts, 1) end)() == 9)
        "#,
    )
    .unwrap();
}

#[test]
fn a_script_that_never_finishes_loading_is_stopped() {
    within(Duration::from_secs(20), || {
        let mut h = ScriptHost::new().unwrap();
        let e = h.load("s", "while true do end").unwrap_err();
        assert!(e.contains("stopped after"), "{e}");
        let info = h.scripts().remove(0);
        assert!(!info.loaded && info.stopped.is_some());
        assert_eq!(info.last_error.unwrap().line, Some(1));
        h.load("fine", "murk.print('ok')").unwrap();
    });
}

#[test]
fn what_catches_the_end_of_time_does_not_escape_it() {
    stopped("xpcall(function() while true do end end, function() while true do end end)");
    stopped("load(function() while true do end end) while true do end");
}

#[test]
fn nothing_runs_when_an_object_is_collected() {
    within(Duration::from_secs(10), || {
        let mut h = ScriptHost::new().unwrap();
        let src = "setmetatable({}, {__gc = function() while true do end end}) collectgarbage()";
        assert!(h.load("s", src).unwrap_err().contains("__gc"));
        h.load(
            "t",
            "assert(getmetatable(setmetatable({}, {__index = {}})))",
        )
        .unwrap();
    });
}

#[test]
fn what_closes_with_a_stopped_coroutine_does_not_escape() {
    stopped(
        "local x <close> = setmetatable({}, {__close = function() while true do end end}) \
         while true do end",
    );
    stopped(
        "coroutine.wrap(function() \
         local x <close> = setmetatable({}, {__close = function() while true do end end}) \
         while true do end end)()",
    );
}

#[test]
fn a_stopped_coroutine_cannot_be_closed_by_the_next_call() {
    within(Duration::from_secs(10), || {
        let mut h = ScriptHost::new().unwrap();
        h.load(
            "s",
            r#"
            murk.command("go", function()
              kept = coroutine.create(function()
                local x <close> = setmetatable({}, {__close = function() while true do end end})
                -- Refused, and no reason to forget that this one was running.
                coroutine.resume(kept)
                while true do end
              end)
              coroutine.resume(kept)
            end)
            murk.command("close", function() coroutine.close(kept) end)
            "#,
        )
        .unwrap();
        let e = h.run_command(&ctx(), "go", "").unwrap().unwrap_err();
        assert!(e.contains("stopped after 100 ms"), "{e}");
        let e = h.run_command(&ctx(), "close", "").unwrap().unwrap_err();
        assert!(e.contains("cannot close this coroutine"), "{e}");
    });
}

#[test]
fn closing_a_coroutine_that_waits_takes_no_longer_than_allowed() {
    stopped(
        "local co = coroutine.create(function() \
         local x <close> = setmetatable({}, {__close = function() while true do end end}) \
         coroutine.yield() end) coroutine.resume(co) coroutine.close(co) while true do end",
    );
}

#[test]
fn a_mistake_with_a_table_is_found_by_its_line() {
    let mut h = ScriptHost::new().unwrap();
    for call in [
        "table.insert(nil, 1)",
        "table.remove(nil)",
        "table.sort(nil)",
        "setmetatable(nil, {})",
    ] {
        h.load("s", &format!("\n\n{call}")).unwrap_err();
        let e = h.scripts().remove(0).last_error.unwrap();
        assert_eq!(e.line, Some(3), "{e:?}");
        assert!(e.message.contains("table expected, got nil"), "{e:?}");
    }
}

#[test]
fn coroutines_and_error_handlers_work_as_ever() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "s",
        r#"
        local seen = {}
        for v in coroutine.wrap(function() for i = 1, 3 do coroutine.yield(i) end end) do
          seen[#seen + 1] = v
        end
        assert(table.concat(seen, ",") == "1,2,3")
        local ok, e = pcall(coroutine.wrap(function() error("inside") end))
        assert(not ok and e:find("inside"))
        local thing = {}
        ok, e = pcall(coroutine.wrap(function() error(thing) end))
        assert(not ok and e == thing)

        local closed = 0
        local co = coroutine.create(function()
          local x <close> = setmetatable({}, {__close = function() closed = closed + 1 end})
          coroutine.yield()
        end)
        assert(coroutine.resume(co))
        assert(coroutine.close(co) and closed == 1)
        assert(coroutine.status(co) == "dead")

        local r = table.pack(xpcall(function(a, b) return a + b, nil end, error, 1, 2))
        assert(r.n == 3 and r[1] and r[2] == 3)
        ok, e = xpcall(function() error("bad", 0) end, function(m) return "seen " .. m end)
        assert(not ok and e == "seen bad")
        -- Also across a yield.
        co = coroutine.wrap(function() return pcall(function() return coroutine.yield(1) end) end)
        assert(co() == 1)
        ok, e = co("back")
        assert(ok and e == "back")
        "#,
    )
    .unwrap();
}

#[test]
fn texts_work_as_ever() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "s",
        r#"
        local long = ("key = value; "):rep(500)
        assert(#long == 6500 and (""):rep(1 << 60) == "" and ("x"):rep(3, "-") == "x-x-x")
        local _, n = long:gsub("(%w+)%s*=%s*(%w+)%s*;%s*", "%2")
        assert(n == 500)
        n = 0
        for k, v in long:gmatch("(%w+)%s*=%s*(%w+)") do n = n + (k == "key" and v == "value" and 1 or 0) end
        assert(n == 500)
        assert(long:find("(%w+)%s*=%s*(%w+)", -13) == #long - 12)
        assert(long:find("=%s*;*%s*$") == nil and long:find("; k", 1, true) == 12)
        assert(string.match(12345, "^%d+$") == "12345")
        assert(table.concat({1, 2, 3}, "-") == "1-2-3" and table.concat({1, 2, 3}, "", 2) == "23")
        local ok, e = pcall(string.rep)
        assert(not ok and e:find("string expected"), e)
        ok, e = pcall(string.find, long, "[a+*-")
        assert(not ok and e:find("malformed pattern"), e)
        "#,
    )
    .unwrap();
}

#[test]
fn moving_values_that_are_not_there_has_an_end() {
    within(Duration::from_secs(10), || {
        let mut h = ScriptHost::new().unwrap();
        for src in [
            "table.move({}, 1, 1 << 60, 1)",
            "table.move({}, 1.0, 2.0^60, 2)",
            "table.insert(setmetatable({}, {__len = function() return 1 << 60 end}), 1, 1)",
            "table.remove(setmetatable({}, {__len = function() return 1 << 60 end}), 1)",
            "table.sort(setmetatable({}, {__len = function() return 1 << 30 end}), rawequal)",
            "table.concat(setmetatable({}, {__index = table.concat}), '', 1, 1 << 60)",
            "table.concat(setmetatable({}, {__index = string.rep, __len = function() return 1 << 60 end}))",
            "('a'):rep(100000):find(('.-'):rep(8) .. 'b')",
            "pcall(string.match, ('a'):rep(100000), ('.-'):rep(8) .. 'b')",
            "string.gsub(('a'):rep(100000), ('a*'):rep(8) .. 'b', '')",
            "for _ in ('a'):rep(100000):gmatch(('a*'):rep(8) .. 'b') do end",
        ] {
            assert!(h.load("s", src).is_err(), "{src}");
        }
        h.load(
            "fine",
            r#"
            local t = table.move({1, 2, 3}, 1, 3, 2, {0})
            table.insert(t, 4)
            table.insert(t, 1, 9)
            assert(table.remove(t) == 4 and table.remove(t, 1) == 9)
            table.sort(t, function(a, b) return a > b end)
            assert(table.concat(t) == "3210")
            local list = setmetatable({}, {__index = table})
            list:insert("a")
            assert(#list == 1)
            "#,
        )
        .unwrap();
    });
}

#[test]
fn a_call_asks_for_so_much_and_no_more() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "s",
        r#"
        murk.command("flood", function(what) while true do murk[what]("x", "y") end end)
        murk.command("caught", function() while true do pcall(murk.print, "x") end end)
        murk.command("long", function() murk.say(("x"):rep(1000000)) end)
        murk.command("some", function() for i = 1, 300 do print(i) end end)
        "#,
    )
    .unwrap();
    for what in ["say", "me", "raw", "print", "run", "react"] {
        let e = h.run_command(&ctx(), "flood", what).unwrap().unwrap_err();
        assert!(e.contains("too many"), "{e}");
        assert_eq!(h.take_actions().len(), 1000);
    }
    h.run_command(&ctx(), "caught", "").unwrap().unwrap_err();
    assert_eq!(h.take_actions().len(), 1000);
    let e = h.run_command(&ctx(), "long", "").unwrap().unwrap_err();
    assert!(e.contains("too long"), "{e}");
    assert!(h.take_actions().is_empty());
    h.run_command(&ctx(), "some", "").unwrap().unwrap();
    assert_eq!(h.take_actions().len(), 300);
    // Nobody takes them away.
    for _ in 0..20 {
        let _ = h.run_command(&ctx(), "flood", "print").unwrap();
    }
    assert_eq!(h.take_actions().len(), 10_000);
}

#[test]
fn hooks_and_timers_have_an_end() {
    let mut h = ScriptHost::new().unwrap();
    let e = h
        .load("s", "while true do murk.timer(9, print) end")
        .unwrap_err();
    assert!(e.contains("too many timers"), "{e}");
    let e = h
        .load("t", "while true do murk.on('join', print) end")
        .unwrap_err();
    assert!(e.contains("too many hooks"), "{e}");
}

#[test]
fn a_timer_can_be_as_far_away_as_it_likes() {
    let mut h = ScriptHost::new().unwrap();
    h.load(
        "s",
        "for _, s in ipairs({1e19, 1e300, 1e8}) do murk.timer(s, print) murk.timer(s, print, true) end",
    )
    .unwrap();
    assert!(h.load("t", "murk.timer(1/0, print)").is_err());
    assert!(h.load("u", "murk.timer(0/0, print)").is_err());
    assert!(
        h.tick(Instant::now() + Duration::from_secs(3600))
            .is_empty()
    );
    assert!(h.take_actions().is_empty());
    // Due, and set again.
    h.tick(Instant::now() + Duration::from_secs(200_000_000));
    assert_eq!(h.take_actions().len(), 6);
}

/// The machine being busy with something else is not the script's fault.
#[test]
fn only_the_time_a_script_works_counts() {
    let mut h = ScriptHost::new().unwrap();
    let nap = |ms: u64| {
        move |_: &Lua, ()| {
            std::thread::sleep(Duration::from_millis(ms));
            Ok(())
        }
    };
    let globals = h.lua.globals();
    let short = h.lua.create_function(nap(250)).unwrap();
    globals.set("nap", short).unwrap();
    let long = h.lua.create_function(nap(2100)).unwrap();
    globals.set("sleep", long).unwrap();
    h.load(
        "s",
        r#"
        local function work() for i = 1, 5000 do end end
        murk.command("nap", function() nap() work() end)
        murk.command("sleep", function() sleep() work() end)
        "#,
    )
    .unwrap();
    h.run_command(&ctx(), "nap", "").unwrap().unwrap();
    // But the client waits, so that has an end too.
    let e = h.run_command(&ctx(), "sleep", "").unwrap().unwrap_err();
    assert!(e.contains("stopped after 2000 ms"), "{e}");
}
