//! How long a script may run, and what in Lua itself would let it go on for longer.

use crate::patterns;
use mlua::{Lua, Table, Value, ffi};
use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// For one call of a hook, command or timer. The client waits for each of them.
pub const CALL: Duration = Duration::from_millis(100);
/// For loading a script, which happens once and may fill tables.
pub const LOAD: Duration = Duration::from_millis(500);
/// The time above is that in which the script works. On a busy machine that takes
/// longer, but no more than this many times as long.
const PATIENCE: u32 = 20;

struct Run {
    since: Instant,
    worked: Duration,
    time: Duration,
}

#[derive(Default)]
pub struct Limit {
    run: RefCell<Option<Run>>,
    /// Set for good once the time is up, until the next run.
    over: Cell<Option<Duration>>,
    /// Where the script was when told to stop, as `name.lua:12: `. Lua does not add
    /// it to this error.
    place: RefCell<Option<String>>,
}

impl Limit {
    pub fn start(self: &Rc<Self>, time: Duration) {
        RUNNING.set(Some(self.clone()));
        self.over.set(None);
        self.place.take();
        *self.run.borrow_mut() = Some(Run {
            since: Instant::now(),
            worked: worked(),
            time,
        });
    }

    /// Ends a run. If it was stopped, returns where and why.
    pub fn end(&self) -> Option<(String, String)> {
        RUNNING.set(None);
        self.run.take();
        let why = message(self.over.take()?);
        Some((self.place.take().unwrap_or_default(), why))
    }

    fn check(&self) -> Option<Duration> {
        if self.over.get().is_none()
            && let Some(r) = &*self.run.borrow()
        {
            let waited = r.since.elapsed();
            let all = r.time * PATIENCE;
            if waited >= all {
                self.over.set(Some(all));
            } else if waited >= r.time && worked().saturating_sub(r.worked) >= r.time {
                self.over.set(Some(r.time));
            }
        }
        self.over.get()
    }
}

fn message(after: Duration) -> String {
    format!("stopped after {} ms", after.as_millis())
}

/// How long this thread has been at work.
#[cfg(windows)]
fn worked() -> Duration {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let none = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut made, mut ended, mut kernel, mut user) = (none, none, none, none);
    // SAFETY: the handle always means the calling thread and is not to be closed, and
    // the four places live until the call returns.
    let fine = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut made,
            &mut ended,
            &mut kernel,
            &mut user,
        )
    };
    if fine == 0 {
        return since_start();
    }
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

#[cfg(unix)]
fn worked() -> Duration {
    // SAFETY: a timespec is two numbers, for which zero is a value.
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: `t` lives until the call returns.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } != 0 {
        return since_start();
    }
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[cfg(not(any(windows, unix)))]
fn worked() -> Duration {
    since_start()
}

/// Where the system does not tell, all time counts.
fn since_start() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

thread_local! {
    /// The limit of the script that runs in this thread. There is only one at a time.
    static RUNNING: RefCell<Option<Rc<Limit>>> = const { RefCell::new(None) };
}

/// Lua calls this every so many steps of a script.
///
/// mlua has hooks of its own, but to raise an error it empties the stack while still in
/// the hook. That closes what the script has to close, by calling the script, and Lua
/// calls no hook inside a hook: whatever runs then runs for as long as it likes.
unsafe extern "C-unwind" fn clock(state: *mut ffi::lua_State, ar: *mut ffi::lua_Debug) {
    let limit = RUNNING.with_borrow(|l| l.as_ref().map(|l| (l.check(), Rc::as_ptr(l))));
    let Some((Some(after), limit)) = limit else {
        return;
    };
    // SAFETY: Lua gives a live `state` and `ar`. RUNNING keeps the limit until the call
    // of the script has come back, which is after this.
    unsafe {
        if ffi::lua_getinfo(state, c"Sl".as_ptr(), ar) != 0 {
            let source = CStr::from_ptr((*ar).short_src.as_ptr()).to_string_lossy();
            let place = format!("{source}:{}: ", (*ar).currentline);
            (*limit).place.borrow_mut().get_or_insert(place);
        }
    }
    // From here on nothing may need to be dropped: the error jumps over this function.
    let mut text = [0u8; 64];
    let left = {
        let mut rest = &mut text[..];
        let _ = write!(rest, "stopped after {} ms", after.as_millis());
        rest.len()
    };
    // SAFETY: the text is as long as said, and Lua keeps room for it in a hook.
    unsafe {
        ffi::lua_pushlstring(state, text.as_ptr().cast(), text.len() - left);
        ffi::lua_error(state)
    }
}

/// Puts the limit into `lua`. Functions of Lua's own are not interrupted, only the
/// script between them.
pub fn install(lua: &Lua, limit: &Rc<Limit>) -> mlua::Result<()> {
    // Coroutines take the hook over from the thread that makes them.
    // SAFETY: the hook is a function that is always there, and nothing is left on the
    // stack.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            ffi::lua_sethook(state, Some(clock), ffi::LUA_MASKCOUNT, 1000)
        })?;
    }
    let l = limit.clone();
    let check = lua.create_function(move |_, ()| match l.check() {
        Some(after) => Err(mlua::Error::runtime(message(after))),
        None => Ok(()),
    })?;
    // Past `__metatable`, which would hide it.
    let made_up = lua.create_function(|_, t: Value| {
        let meta = t.as_table().and_then(Table::metatable);
        Ok(meta.is_some_and(|m| m.raw_get("__len").is_ok_and(|v: Value| !v.is_nil())))
    })?;
    let l = limit.clone();
    let search = lua.create_function(
        move |_, (text, pattern, at, all): (mlua::LuaString, mlua::LuaString, usize, bool)| {
            let (text, pattern) = (text.as_bytes(), pattern.as_bytes());
            let mut go_on = || l.check().is_none();
            match patterns::search(&text, &pattern, at, all, &mut go_on) {
                Err(patterns::End::Stopped) => {
                    Err(mlua::Error::runtime(message(l.check().unwrap_or_default())))
                }
                _ => Ok(()),
            }
        },
    )?;
    let quick = lua.create_function(|_, (length, pattern): (usize, mlua::LuaString)| {
        Ok(patterns::is_quick(length, &pattern.as_bytes()))
    })?;
    lua.load(include_str!("limit.lua"))
        .set_name("=murk")
        .call((check, made_up, quick, search))
}
