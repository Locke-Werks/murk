//! Patterns that would take for ever.
//!
//! Lua cannot be stopped while it looks for a pattern, and one with several `.-` in it
//! can take years on a long text, which may be a message from anybody. Such a search is
//! first made here, step by step under the clock, and only then by Lua. This follows
//! `lstrlib.c` of Lua 5.4; what Lua would raise an error for ends the search, as Lua
//! itself then says what is wrong.

/// Searches of no more steps than this are left to Lua at once.
const QUICK: f64 = 1e7;
/// How deep Lua goes before it finds a pattern too complex.
const DEPTH: u32 = 200;
const CAPTURES: usize = 32;

/// Why a search ended early.
pub enum End {
    /// The clock says so.
    Stopped,
    /// Lua raises an error here.
    Error,
}

/// Whether looking for `pattern` in a text that long is over soon in any case. Each
/// part that repeats, and the start, may be tried at every place.
pub fn is_quick(length: usize, pattern: &[u8]) -> bool {
    let repeats = pattern.iter().filter(|c| b"*+-".contains(c)).count();
    let one = (length + 1) as f64;
    one.powi(repeats as i32 + 1) * (pattern.len() + 1) as f64 <= QUICK
}

/// Look for `pattern` from `at` on, for `all` places where it is or only the first.
/// `go_on` is asked now and then.
pub fn search(
    text: &[u8],
    pattern: &[u8],
    at: usize,
    all: bool,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<(), End> {
    let anchored = pattern.first() == Some(&b'^');
    let mut m = Matcher {
        text,
        pattern: &pattern[usize::from(anchored)..],
        captures: Vec::new(),
        depth: 0,
        steps: 0,
        go_on,
    };
    let (mut s, mut last) = (at, None);
    while s <= text.len() {
        m.captures.clear();
        match m.matches(s, 0)? {
            Some(e) if Some(e) != last => {
                if !all {
                    return Ok(());
                }
                s = e;
                last = Some(e);
            }
            _ => s += 1,
        }
        if anchored {
            break;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Length {
    Open,
    Place,
    Of(usize),
}

struct Matcher<'a> {
    text: &'a [u8],
    pattern: &'a [u8],
    captures: Vec<(usize, Length)>,
    depth: u32,
    steps: usize,
    go_on: &'a mut dyn FnMut() -> bool,
}

type Found = Result<Option<usize>, End>;

impl Matcher<'_> {
    fn work(&mut self, steps: usize) -> Result<(), End> {
        self.steps += steps + 1;
        if self.steps > 10_000 {
            self.steps = 0;
            if !(self.go_on)() {
                return Err(End::Stopped);
            }
        }
        Ok(())
    }

    fn matches(&mut self, s: usize, p: usize) -> Found {
        if self.depth == DEPTH {
            return Err(End::Error);
        }
        self.depth += 1;
        let found = self.go(s, p);
        self.depth -= 1;
        found
    }

    fn go(&mut self, mut s: usize, mut p: usize) -> Found {
        loop {
            self.work(0)?;
            let Some(&c) = self.pattern.get(p) else {
                return Ok(Some(s));
            };
            let next = self.pattern.get(p + 1).copied();
            match (c, next) {
                (b'(', Some(b')')) => return self.open(s, p + 2, Length::Place),
                (b'(', _) => return self.open(s, p + 1, Length::Open),
                (b')', _) => return self.close(s, p + 1),
                (b'$', None) => return Ok((s == self.text.len()).then_some(s)),
                (b'%', Some(b'b')) => match self.balance(s, p + 2)? {
                    Some(e) => (s, p) = (e, p + 4),
                    None => return Ok(None),
                },
                (b'%', Some(b'f')) => {
                    p += 2;
                    if self.pattern.get(p) != Some(&b'[') {
                        return Err(End::Error);
                    }
                    let end = self.class_end(p)?;
                    let before = s.checked_sub(1).map_or(0, |i| self.text[i]);
                    let here = self.text.get(s).copied().unwrap_or(0);
                    self.work(end - p)?;
                    if self.in_set(before, p, end - 1) || !self.in_set(here, p, end - 1) {
                        return Ok(None);
                    }
                    p = end;
                }
                (b'%', Some(d @ b'0'..=b'9')) => {
                    let which = usize::from(d).wrapping_sub(usize::from(b'1'));
                    let Some(&(from, Length::Of(n))) = self.captures.get(which) else {
                        return Err(End::Error);
                    };
                    self.work(n)?;
                    if self.text[s..].len() < n || self.text[from..from + n] != self.text[s..s + n]
                    {
                        return Ok(None);
                    }
                    (s, p) = (s + n, p + 2);
                }
                _ => {
                    let end = self.class_end(p)?;
                    let how = self.pattern.get(end).copied();
                    match how {
                        Some(b'*') => return self.longest(s, p, end),
                        Some(b'-') => return self.shortest(s, p, end),
                        _ => {}
                    }
                    let fits = self.fits(s, p, end)?;
                    match how {
                        Some(b'?') => {
                            if fits && let Some(e) = self.matches(s + 1, end + 1)? {
                                return Ok(Some(e));
                            }
                            p = end + 1;
                        }
                        _ if !fits => return Ok(None),
                        Some(b'+') => return self.longest(s + 1, p, end),
                        _ => (s, p) = (s + 1, end),
                    }
                }
            }
        }
    }

    fn open(&mut self, s: usize, p: usize, length: Length) -> Found {
        if self.captures.len() == CAPTURES {
            return Err(End::Error);
        }
        let level = self.captures.len();
        self.captures.push((s, length));
        let found = self.matches(s, p)?;
        if found.is_none() {
            self.captures.truncate(level);
        }
        Ok(found)
    }

    fn close(&mut self, s: usize, p: usize) -> Found {
        let open = self.captures.iter().rposition(|c| c.1 == Length::Open);
        let level = open.ok_or(End::Error)?;
        self.captures[level].1 = Length::Of(s - self.captures[level].0);
        let found = self.matches(s, p)?;
        if found.is_none() {
            self.captures[level].1 = Length::Open;
        }
        Ok(found)
    }

    fn balance(&mut self, s: usize, p: usize) -> Found {
        let &[open, close, ..] = &self.pattern[p..] else {
            return Err(End::Error);
        };
        if self.text.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut level = 1;
        for i in s + 1..self.text.len() {
            self.work(0)?;
            let c = self.text[i];
            if c == close {
                level -= 1;
                if level == 0 {
                    return Ok(Some(i + 1));
                }
            } else if c == open {
                level += 1;
            }
        }
        Ok(None)
    }

    fn longest(&mut self, s: usize, p: usize, end: usize) -> Found {
        let mut i = 0;
        while self.fits(s + i, p, end)? {
            i += 1;
        }
        loop {
            if let Some(e) = self.matches(s + i, end + 1)? {
                return Ok(Some(e));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn shortest(&mut self, mut s: usize, p: usize, end: usize) -> Found {
        loop {
            if let Some(e) = self.matches(s, end + 1)? {
                return Ok(Some(e));
            }
            if !self.fits(s, p, end)? {
                return Ok(None);
            }
            s += 1;
        }
    }

    /// Where the single character class at `p` ends.
    fn class_end(&self, p: usize) -> Result<usize, End> {
        let at = |i: usize| self.pattern.get(i).copied();
        match self.pattern[p] {
            b'%' => at(p + 1).map(|_| p + 2).ok_or(End::Error),
            b'[' => {
                let mut i = p + 1;
                if at(i) == Some(b'^') {
                    i += 1;
                }
                // The first character is one of the set, even if it is `]`.
                loop {
                    let c = at(i).ok_or(End::Error)?;
                    i += if c == b'%' { 2 } else { 1 };
                    if at(i) == Some(b']') {
                        return Ok(i + 1);
                    }
                }
            }
            _ => Ok(p + 1),
        }
    }

    fn fits(&mut self, s: usize, p: usize, end: usize) -> Result<bool, End> {
        self.work(end - p)?;
        let Some(&c) = self.text.get(s) else {
            return Ok(false);
        };
        Ok(match self.pattern[p] {
            b'.' => true,
            b'%' => in_class(c, self.pattern[p + 1]),
            b'[' => self.in_set(c, p, end - 1),
            other => other == c,
        })
    }

    /// `p` is at the `[` and `last` at the `]`.
    fn in_set(&self, c: u8, mut p: usize, last: usize) -> bool {
        let set = self.pattern;
        let mut inside = true;
        if set[p + 1] == b'^' {
            inside = false;
            p += 1;
        }
        p += 1;
        while p < last {
            if set[p] == b'%' {
                p += 1;
                if in_class(c, set[p]) {
                    return inside;
                }
            } else if set[p + 1] == b'-' && p + 2 < last {
                if (set[p]..=set[p + 2]).contains(&c) {
                    return inside;
                }
                p += 2;
            } else if set[p] == c {
                return inside;
            }
            p += 1;
        }
        !inside
    }
}

fn in_class(c: u8, class: u8) -> bool {
    let is = match class.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => c.is_ascii_whitespace() || c == 0x0b,
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        _ => return class == c,
    };
    is != class.is_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the first match is, as `string.find` gives it.
    fn ours(text: &str, pattern: &str) -> Option<(usize, usize)> {
        let (anchored, rest) = match pattern.strip_prefix('^') {
            Some(p) => (true, p),
            None => (false, pattern),
        };
        let mut go_on = || true;
        let mut m = Matcher {
            text: text.as_bytes(),
            pattern: rest.as_bytes(),
            captures: Vec::new(),
            depth: 0,
            steps: 0,
            go_on: &mut go_on,
        };
        let starts = 0..if anchored { 1 } else { text.len() + 1 };
        for s in starts {
            m.captures.clear();
            if let Some(e) = m.matches(s, 0).ok()? {
                return Some((s + 1, e));
            }
        }
        None
    }

    #[test]
    fn finds_what_lua_finds() {
        let lua = mlua::Lua::new();
        let find: mlua::Function = lua
            .load("return function(...) local ok, a, b = pcall(string.find, ...) if ok then return a, b end end")
            .eval()
            .unwrap();
        let texts = [
            "",
            "hello world",
            "key = value; other=2",
            "f(a(b)c) THE (quick) fox",
            "a-b]c^d%e",
            "aaaaaaaab",
            "\"it's\" \"x\" 0xBEEF\t\u{e9}\n",
        ];
        let patterns = [
            "",
            "^",
            "$",
            "^$",
            "l+",
            "(%w+) = (%w+)",
            "(%w+)%s*=%s*(%w+)$",
            "%b()",
            "%f[%w]%w+%f[%W]",
            "%f[%a]THE",
            "[]]",
            "[^]]",
            "[a-]",
            "[%a-]+",
            "[%w_]-%s",
            "[^%s=]+=",
            "(['\"])(.-)%1",
            "()ll()",
            "a-b",
            "a?a?ab",
            ".-b",
            "^.*o",
            "x*",
            "%x%x+",
            "[a-f0-9]+",
            "%u%u",
            "%",
            "[a",
            "(a",
            "a)",
            "%1",
            "%b(",
            "%fa",
            "%$",
            "a$b",
            "%c",
            "%p%p",
            "[%]]",
            "%S+$",
            "\u{e9}",
        ];
        for t in texts {
            for p in patterns {
                let theirs: (Option<usize>, Option<usize>) = find.call((t, p)).unwrap();
                // An unfinished capture is only noticed when it is read.
                if p == "(a" {
                    continue;
                }
                let ours = ours(t, p);
                assert_eq!(
                    (ours.map(|o| o.0), ours.map(|o| o.1)),
                    theirs,
                    "{t:?} {p:?}"
                );
            }
        }
    }

    #[test]
    fn a_long_search_asks_whether_to_go_on() {
        let (text, pattern) = ("a".repeat(100_000), ".-".repeat(8) + "b");
        assert!(!is_quick(text.len(), pattern.as_bytes()));
        let mut asked = 0;
        let mut go_on = || {
            asked += 1;
            asked < 5
        };
        let end = search(text.as_bytes(), pattern.as_bytes(), 0, false, &mut go_on);
        assert!(matches!(end, Err(End::Stopped)));
        assert!(is_quick(400, b"^!(%w+)"));
    }
}
