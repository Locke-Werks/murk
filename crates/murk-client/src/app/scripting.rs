//! Carrying out what scripts ask for, and what they may not have.

use super::App;
use murk_core::{Command, LineKind};
use murk_script::{Action, Ctx};
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// Next to the scripts. A script may offer what is in here to others.
pub(super) const FILES: &str = "files";
/// A script can run a command of its own, which runs it again. For everything that
/// follows from one thing that happened.
const RUNS: usize = 1000;
const TIME: Duration = Duration::from_secs(1);

impl App {
    /// The file a script means, if it may send it. Anyone could write the message that
    /// makes a script offer something, so it gets no further than its own folder.
    pub(super) fn script_file(&self, path: &str) -> Result<PathBuf, String> {
        let folder = self.host.scripts.as_ref().map(|s| s.join(FILES));
        let folder = folder.ok_or("Scripts cannot send files here")?;
        let refused = || format!("Scripts can only send files from {}", folder.display());
        let path = Path::new(path.trim().trim_matches('"'));
        let path = path.strip_prefix(&folder).unwrap_or(path);
        // Before anything looks for it: on Windows a path can name another computer,
        // which would be asked, and told who is asking.
        let plain = |c| matches!(c, Component::Normal(_) | Component::CurDir);
        if !path.components().all(plain) {
            return Err(refused());
        }
        let file = folder.join(path);
        // Follows links.
        let real = file.canonicalize().map_err(|_| refused())?;
        let home = folder.canonicalize().map_err(|_| refused())?;
        if !real.starts_with(home) || !real.is_file() {
            return Err(refused());
        }
        Ok(file)
    }

    /// Carry out what scripts asked for, in that order. What a line run by one makes
    /// others ask for comes right after it.
    pub(super) fn run_script_actions(&mut self) {
        // One that is already at it sees to these as well.
        if self.acting {
            return;
        }
        self.acting = true;
        let mut waiting = VecDeque::new();
        let (began, mut runs) = (Instant::now(), 0);
        loop {
            for a in self.asked().into_iter().rev() {
                waiting.push_front(a);
            }
            let Some((ctx, action)) = waiting.pop_front() else {
                break;
            };
            if let Action::Run(_) = action {
                runs += 1;
                if runs > RUNS || began.elapsed() > TIME {
                    self.info("Scripts asked for too much at once. The rest was dropped.");
                    break;
                }
            }
            self.act(ctx, action);
        }
        self.acting = false;
    }

    fn asked(&self) -> Vec<(Ctx, Action)> {
        self.scripts
            .as_ref()
            .map(|s| s.take_actions())
            .unwrap_or_default()
    }

    fn act(&mut self, ctx: Ctx, action: Action) {
        let net = ctx.network;
        let say = |target, text, action| Command::Say {
            target,
            text,
            action,
        };
        match action {
            Action::Say { target, text } => {
                self.engine.send(net, say(target, text, false));
            }
            Action::Action { target, text } => {
                self.engine.send(net, say(target, text, true));
            }
            Action::Raw(line) => {
                self.engine.send(net, Command::Raw(line));
            }
            Action::Print(text) => {
                if self.networks.contains_key(&net) {
                    self.local_line(net, ctx.buffer, LineKind::Server, &text);
                } else {
                    self.info(&text);
                }
            }
            Action::React { msgid, emoji } => {
                if let Some(target) = ctx.buffer {
                    let react = Command::React {
                        target,
                        msgid,
                        emoji,
                        remove: false,
                    };
                    self.engine.send(net, react);
                }
            }
            Action::Run(line) => self.run_for_script(&ctx, &line),
        }
    }

    /// Run a line as if typed where the script was called, which may not be on screen.
    fn run_for_script(&mut self, ctx: &Ctx, line: &str) {
        let place = |a: &App| a.current().map(|b| (b.network, b.name.clone()));
        let shown = place(self);
        let there = self
            .find(ctx.network, ctx.buffer.as_deref())
            .or_else(|| self.find(ctx.network, None));
        // What is read is what was there before, see `viewed`.
        let first = self.on_screen.is_none();
        if first {
            self.on_screen = shown.clone();
        }
        if let Some(i) = there {
            self.active = i;
        }
        let there = place(self);
        let outer = std::mem::replace(&mut self.running_script, true);
        self.run_line(line);
        self.running_script = outer;
        if first {
            self.on_screen = None;
        }
        // Unless the line was there to show something else.
        let find = |a: &App, p: &Option<(_, Option<String>)>| {
            let (net, name) = p.as_ref()?;
            a.find(*net, name.as_deref())
        };
        let closed = find(self, &there).is_none();
        if (closed || place(self) == there)
            && let Some(i) = find(self, &shown)
        {
            self.active = i;
        }
        self.sync_draft();
    }
}
