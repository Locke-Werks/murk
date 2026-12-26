//! Programs that share one log, as real processes that get killed. A server on this
//! machine counts what arrives: nothing twice, and nothing missing without a word.

use murk_client::App;
use murk_config::{Config, Network};
use murk_core::{Engine, Pacing};
use murk_desktop::Keeper;
use murk_store::Store;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DIR: &str = "MURK_TEST_PROGRAM_DIR";
const PORT: &str = "MURK_TEST_PROGRAM_PORT";

/// What the window and the terminal client do with the log, without either of them.
/// Does nothing unless a test below starts it.
#[tokio::test]
async fn program() {
    let (Some(dir), Ok(port)) = (std::env::var_os(DIR), std::env::var(PORT)) else {
        return;
    };
    let dir = Path::new(&dir);
    let config = Config {
        networks: vec![Network {
            name: "Test".into(),
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            tls: false,
            nick: Some("murk".into()),
            autojoin: vec!["#a".into()],
            ..Default::default()
        }],
        ..Config::empty()
    };
    let engine = Engine::new();
    let mut events = engine.subscribe();
    let store = Store::open(dir.join("logs.db")).unwrap();
    let mut app = App::bare(engine, Some(store), config);
    app.rejoin = true;
    app.pacing = Pacing {
        first: Duration::from_millis(100),
        max: Duration::from_millis(100),
        ..Default::default()
    };
    let mut keeper = Keeper::new(dir, &mut app);
    let id = app.connect("Test").unwrap();

    let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for l in std::io::stdin().lines().map_while(Result::ok) {
            let _ = tx.send(l);
        }
    });
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            e = events.recv() => app.handle_event(e.unwrap()),
            _ = tick.tick() => {
                keeper.tick(&mut app);
                app.tick();
            }
            l = asked.recv() => {
                let Some(l) = l else { return };
                let a = app.find(id, Some("#a"));
                if let Some(text) = l.strip_prefix("say ") {
                    app.submit_to(a.unwrap(), text);
                } else if l == "quit" {
                    app.submit_quit();
                } else if l == "lines" {
                    for l in app.buffers.iter().flat_map(|b| &b.lines) {
                        println!("> {}", l.text);
                    }
                }
                let joined = a.is_some_and(|i| app.buffers[i].joined);
                println!("= {joined} {}", app.options.log_shared);
            }
        }
    }
}

struct Program {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Program {
    fn start(dir: &Path, server: &Server) -> Program {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "program", "--nocapture"])
            .env(DIR, dir)
            .env(PORT, server.port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        Program {
            process,
            input,
            output,
        }
    }

    /// Its lines, whether it is in #a, and whether another one looks after the log.
    fn ask(&mut self, what: &str) -> (Vec<String>, bool, bool) {
        writeln!(self.input, "{what}").unwrap();
        let mut lines = Vec::new();
        loop {
            let mut l = String::new();
            assert_ne!(self.output.read_line(&mut l).unwrap(), 0, "it ended");
            let l = l.trim_end();
            if let Some(text) = l.split_once("> ").map(|(_, t)| t) {
                lines.push(text.to_string());
            } else if let Some((_, state)) = l.split_once("= ") {
                let (joined, shared) = state.split_once(' ').unwrap();
                return (lines, joined == "true", shared == "true");
            }
        }
    }

    fn say(&mut self, text: &str) {
        self.ask(&format!("say {text}"));
    }

    fn joined(&mut self) {
        until("in #a", || self.ask("").1);
    }

    fn told(&mut self, text: &str) -> bool {
        self.ask("lines").0.iter().any(|l| l == text)
    }

    /// Like the power going out for it.
    fn kill(mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Default)]
struct Shared {
    away: bool,
    open: Vec<TcpStream>,
}

struct Server {
    port: u16,
    shared: Arc<Mutex<Shared>>,
    said: Receiver<String>,
    got: Vec<String>,
}

impl Server {
    fn new() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, said) = channel();
        let state = Arc::clone(&shared);
        std::thread::spawn(move || {
            for s in listener.incoming().map_while(Result::ok) {
                let mut state = state.lock().unwrap();
                // Dropping it is the refusal.
                if state.away {
                    continue;
                }
                state.open.push(s.try_clone().unwrap());
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    for l in BufReader::new(s).lines().map_while(Result::ok) {
                        let answer = match l.split_once(' ') {
                            Some(("USER", _)) => ":srv 001 murk :Welcome\r\n".into(),
                            Some(("JOIN", _)) => ":murk!u@h JOIN #a\r\n".into(),
                            Some(("PING", t)) => format!(":srv PONG srv {t}\r\n"),
                            Some(("PRIVMSG", text)) => {
                                let text = text.trim_start_matches("#a ").trim_start_matches(':');
                                let _ = tx.send(text.to_string());
                                continue;
                            }
                            _ => continue,
                        };
                        let _ = w.write_all(answer.as_bytes());
                    }
                });
            }
        });
        Server {
            port,
            shared,
            said,
            got: Vec::new(),
        }
    }

    /// Cuts every connection and takes no new one, until it is back.
    fn away(&self, yes: bool) {
        let mut s = self.shared.lock().unwrap();
        s.away = yes;
        if yes {
            for c in s.open.drain(..) {
                let _ = c.shutdown(Shutdown::Both);
            }
        }
    }

    /// All that arrived, once nothing has for longer than the send limit holds back.
    fn all(&mut self) -> Vec<String> {
        while let Ok(l) = self.said.recv_timeout(Duration::from_secs(4)) {
            self.got.push(l);
        }
        let mut v = self.got.clone();
        v.sort();
        v
    }
}

fn offline(p: &mut Program) {
    until("offline", || !p.ask("").1);
}

#[test]
fn killed_while_messages_wait_for_the_connection() {
    let (dir, mut server) = (tempfile::tempdir().unwrap(), Server::new());
    let mut p = Program::start(dir.path(), &server);
    p.joined();
    server.away(true);
    offline(&mut p);
    for i in 0..3 {
        p.say(&format!("line {i}"));
    }
    p.kill();
    server.away(false);
    let _p = Program::start(dir.path(), &server);
    assert_eq!(server.all(), ["line 0", "line 1", "line 2"]);
}

#[test]
fn killed_while_ten_are_on_their_way() {
    let (dir, mut server) = (tempfile::tempdir().unwrap(), Server::new());
    let mut p = Program::start(dir.path(), &server);
    p.joined();
    for i in 0..10 {
        p.say(&format!("line {i}"));
    }
    p.kill();
    let mut p = Program::start(dir.path(), &server);
    p.joined();
    let got = server.all();
    let mut once = got.clone();
    once.dedup();
    assert_eq!(got, once);
    assert!(got.len() < 10, "killed too late to show anything");
    for i in 0..10 {
        let line = format!("line {i}");
        assert!(
            got.contains(&line) || p.told(&format!("This may not have arrived last time: {line}")),
            "{line} is missing without a word"
        );
    }
}

#[test]
fn two_on_one_log_and_the_first_is_killed() {
    let (dir, mut server) = (tempfile::tempdir().unwrap(), Server::new());
    let mut first = Program::start(dir.path(), &server);
    first.joined();
    let mut second = Program::start(dir.path(), &server);
    second.joined();
    assert!(!first.ask("").2 && second.ask("").2);
    server.away(true);
    offline(&mut first);
    offline(&mut second);
    first.say("first 0");
    first.say("first 1");
    second.say("second 0");
    second.say("second 1");
    first.kill();
    until("taken over", || !second.ask("").2);
    server.away(false);
    assert_eq!(server.all(), ["first 0", "first 1", "second 0", "second 1"]);
}

#[test]
fn two_on_one_log_and_the_second_is_killed() {
    let (dir, mut server) = (tempfile::tempdir().unwrap(), Server::new());
    let mut first = Program::start(dir.path(), &server);
    first.joined();
    let mut second = Program::start(dir.path(), &server);
    second.joined();
    server.away(true);
    offline(&mut first);
    offline(&mut second);
    first.say("first");
    second.say("second");
    second.kill();
    server.away(false);
    assert_eq!(server.all(), ["first"]);
    drop(first);
    let mut next = Program::start(dir.path(), &server);
    next.joined();
    assert_eq!(server.all(), ["first"]);
    assert!(next.told("This may not have arrived last time: second"));
}
