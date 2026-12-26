//! In what order and how fast lines are written, on a clock that only moves when
//! everybody waits.

use crate::conn::{self, BoxStream, Item, Priority, WriteQueue};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream, Lines};
use tokio::time::Instant;

struct Wire {
    queue: Option<WriteQueue>,
    lines: Lines<BufReader<DuplexStream>>,
    start: Instant,
    _reader: conn::LineReader,
}

impl Wire {
    fn new() -> Wire {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (reader, writer) = conn::split(Box::new(ours) as BoxStream);
        let (queue, _, _) = conn::spawn_writer(writer);
        Wire {
            queue: Some(queue),
            lines: BufReader::new(theirs).lines(),
            start: Instant::now(),
            _reader: reader,
        }
    }

    fn put(&self, prio: Priority, line: impl Into<String>) {
        let item = Item {
            prio,
            line: line.into(),
            key: None,
        };
        let queue = self.queue.as_ref().unwrap();
        assert!(queue.send(item).is_ok());
    }

    /// The next line and when it was written, in milliseconds.
    async fn next(&mut self) -> Option<(String, u128)> {
        let l = tokio::time::timeout(Duration::from_secs(3600), self.lines.next_line())
            .await
            .ok()?
            .unwrap()?;
        Some((l, self.start.elapsed().as_millis()))
    }

    async fn all(&mut self, n: usize) -> Vec<(String, u128)> {
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(self.next().await.unwrap());
        }
        v
    }

    /// What a connection sends until it has asked to join its channels.
    fn register(&self) {
        for l in ["CAP LS", "NICK", "USER", "CAP REQ", "CAP END", "JOIN"] {
            self.put(Priority::Normal, l);
        }
    }
}

/// How long a message waits that is written `after` the channels were joined, and
/// when the last history request is out.
async fn first_message(channels: usize, after: Duration, history: Priority) -> (u128, u128) {
    let mut w = Wire::new();
    w.register();
    w.all(6).await;
    for i in 0..channels {
        w.put(history, format!("CHATHISTORY {i}"));
    }
    tokio::time::sleep(after).await;
    let asked = w.start.elapsed().as_millis();
    w.put(Priority::Normal, "PRIVMSG");
    let (mut wait, mut last, mut next) = (0, 0, 0);
    for _ in 0..channels + 1 {
        let (l, _) = w.next().await.unwrap();
        // Written while we slept or later; the pipe does not say, so ask the clock.
        let t = w.start.elapsed().as_millis();
        if l == "PRIVMSG" {
            wait = t - asked;
        } else {
            assert_eq!(l, format!("CHATHISTORY {next}"), "lost or out of order");
            next += 1;
            last = t;
        }
    }
    (wait, last)
}

/// `cargo test -p murk-core -- --nocapture first_message` prints the table.
#[tokio::test(start_paused = true)]
async fn the_first_message_does_not_wait_for_history() {
    for channels in [5, 20] {
        for after in [0, 3000] {
            let d = Duration::from_millis(after);
            let (before, all_before) = first_message(channels, d, Priority::Normal).await;
            let (now, all_now) = first_message(channels, d, Priority::Background).await;
            println!(
                "{channels} channels, written {after} ms after joining: waited {before} ms, \
                 now {now} ms; all history asked for after {all_before} ms, now {all_now} ms"
            );
            // The burst is spent on registering; after that, on nothing else.
            assert!(now <= 2002u128.saturating_sub(after.into()), "{now} ms");
            // The same lines at the same pace, only in another order. What stays
            // free for the person makes the last request later by that much.
            assert!(all_now <= all_before + 4010, "{all_now} ms");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_flood_limit_holds_for_every_kind() {
    let mut w = Wire::new();
    for i in 0..60 {
        let prio = match i % 3 {
            0 => Priority::Background,
            _ => Priority::Normal,
        };
        w.put(prio, format!("{i}"));
    }
    let sent = w.all(60).await;
    // Six at once, then one every two seconds.
    for (i, (_, t)) in sent.iter().enumerate() {
        let earliest = i.saturating_sub(5) as u128 * 2000;
        assert!(*t >= earliest, "line {i} at {t} ms");
        assert!(*t <= earliest + 6100, "line {i} at {t} ms");
    }
}

#[tokio::test(start_paused = true)]
async fn background_gets_a_turn_and_everything_keeps_its_order() {
    let mut w = Wire::new();
    for i in 0..3 {
        w.put(Priority::Background, format!("b{i}"));
    }
    for i in 0..12 {
        w.put(Priority::Normal, format!("n{i}"));
    }
    let sent: Vec<String> = w.all(15).await.into_iter().map(|(l, _)| l).collect();
    assert_eq!(
        sent.join(" "),
        "n0 n1 n2 n3 n4 b0 n5 n6 n7 n8 n9 b1 n10 n11 b2"
    );
}

#[tokio::test(start_paused = true)]
async fn urgent_lines_pass_and_typing_gives_way() {
    let mut w = Wire::new();
    for i in 0..8 {
        w.put(Priority::Normal, format!("n{i}"));
    }
    w.all(6).await;
    w.put(Priority::Low, "typing");
    w.put(Priority::Background, "history");
    w.put(Priority::Urgent, "PONG");
    let at = w.start.elapsed().as_millis();
    assert_eq!(w.next().await.unwrap(), ("PONG".to_string(), at));
    let rest: Vec<String> = w.all(3).await.into_iter().map(|(l, _)| l).collect();
    assert_eq!(rest, ["n6", "n7", "history"]);
    w.put(Priority::Low, "typing");
    assert_eq!(w.next().await.unwrap().0, "typing");
}

#[tokio::test(start_paused = true)]
async fn leaving_does_not_wait_for_history() {
    let mut w = Wire::new();
    w.register();
    for i in 0..20 {
        w.put(Priority::Background, format!("b{i}"));
    }
    w.put(Priority::Normal, "last words");
    let by = w.start + Duration::from_secs(8);
    w.put(Priority::Last(by), "QUIT");
    w.queue = None;
    let mut sent = w.all(8).await;
    let (quit, t) = sent.pop().unwrap();
    assert_eq!((quit.as_str(), sent[6].0.as_str()), ("QUIT", "last words"));
    assert!(t <= 4100, "{t} ms");
    // Nothing follows.
    assert!(w.next().await.is_none_or(|(l, _)| l.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn the_quit_goes_out_in_time_whatever_waits() {
    let mut w = Wire::new();
    w.register();
    for i in 0..30 {
        w.put(Priority::Own, format!("JOIN {i}"));
        w.put(Priority::Normal, format!("typed {i}"));
    }
    w.put(Priority::Low, "typing");
    w.put(
        Priority::Last(w.start + Duration::from_millis(4500)),
        "QUIT",
    );
    w.queue = None;
    let mut sent = Vec::new();
    while let Some((l, t)) = w.next().await {
        sent.push((l, t));
    }
    let lines: Vec<&str> = sent.iter().map(|(l, _)| l.as_str()).collect();
    // The burst and what the pace allows after it, but nothing nobody typed.
    let (quit, typed) = lines.split_last().unwrap();
    let typed: Vec<_> = typed.iter().filter(|l| l.starts_with("typed")).collect();
    assert_eq!(*quit, "QUIT", "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("JOIN ")), "{lines:?}");
    assert!(!lines.contains(&"typing"));
    for (i, l) in typed.iter().enumerate() {
        assert_eq!(**l, format!("typed {i}"));
    }
    assert!(typed.len() >= 2, "{lines:?}");
    assert_eq!(sent.last().unwrap().1, 4500);
}
