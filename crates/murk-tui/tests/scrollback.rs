//! What the chat pane shows while somebody reads back. The crate is a binary, so the
//! module that draws is compiled into this test.
#![allow(dead_code)]

/// Stands in for the real one, which waits for a terminal to answer. No pictures here.
mod media {
    use ratatui_image::protocol::Protocol;

    pub enum Entry {
        Loading,
        Ready { proto: Protocol, video: bool },
        VideoNoPoster,
        Nothing,
    }

    #[derive(Default)]
    pub struct Media {
        pub drawn: Vec<(String, ratatui::layout::Rect)>,
    }

    impl Media {
        pub fn request(&mut self, _: &str) {}

        pub fn get(&self, _: &str) -> Option<&Entry> {
            None
        }

        pub fn is_playing(&self, _: &str) -> bool {
            false
        }
    }

    pub fn links(_: &str) -> Vec<String> {
        Vec::new()
    }
}
#[path = "../../murk-client/tests/rig/mod.rs"]
mod rig;
#[path = "../src/ui.rs"]
mod ui;

use murk_client::{App, Network};
use murk_config::Config;
use murk_core::{ConnState, Engine, Event, Line, LineKind};
use murk_store::Store;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::{Duration, UNIX_EPOCH};

const HEIGHT: usize = 11;
/// 2026-03-01, in seconds.
const BASE: u64 = 1_772_323_200;

struct Screen {
    app: App,
    media: media::Media,
    hits: ui::Hits,
    term: Terminal<TestBackend>,
}

impl Screen {
    fn new(mut app: App) -> Screen {
        app.sidebar_hidden = true;
        app.config.ui.nicklist = false;
        app.config.ui.inline_media = false;
        // The status bar and the input take a row each.
        let term = Terminal::new(TestBackend::new(60, HEIGHT as u16 + 2)).unwrap();
        Screen {
            app,
            media: media::Media::default(),
            hits: ui::Hits::default(),
            term,
        }
    }

    /// Draw once, and return the rows of the chat pane.
    fn draw(&mut self) -> Vec<String> {
        let Screen {
            app,
            media,
            hits,
            term,
        } = self;
        term.draw(|f| ui::draw(f, app, media, hits, 0, None))
            .unwrap();
        hits.chat
            .iter()
            .map(|(_, _, text, _)| text.trim().to_string())
            .collect()
    }

    fn scroll_up(&mut self, rows: usize) -> Vec<String> {
        let active = self.app.active;
        self.app.buffers[active].scroll += rows;
        self.draw()
    }

    fn lines(&self) -> usize {
        self.app.buffers[self.app.active].lines.len()
    }

    /// Up to the first line of the log, with nothing left to load.
    fn scroll_to_top(&mut self) -> Vec<String> {
        for _ in 0..10_000 {
            let before = self.lines();
            let rows = self.scroll_up(1_000);
            if self.app.buffers[self.app.active].history_exhausted && self.lines() == before {
                return rows;
            }
        }
        panic!("no end to paging");
    }
}

/// One row on the screen, or three.
#[derive(Clone, Copy, PartialEq)]
enum Size {
    Short,
    Long,
}
use Size::*;

fn said(n: u64, size: Size, history: bool) -> Line {
    let text = match size {
        Short => format!("m{n}."),
        Long => format!("m{n}.a{0} m{n}.b{0} m{n}.c{0}", "x".repeat(30)),
    };
    Line {
        network: 1,
        buffer: Some("#a".into()),
        kind: LineKind::Privmsg,
        sender: Some("bob".into()),
        sender_host: None,
        text,
        time: UNIX_EPOCH + Duration::from_secs(BASE + n),
        msgid: Some(format!("id{n}")),
        own: false,
        highlight: false,
        history,
        reply_to: None,
    }
}

fn join(n: u64) -> Line {
    Line {
        kind: LineKind::Join,
        sender: Some(format!("guest{n}")),
        text: String::new(),
        msgid: None,
        ..said(n, Short, false)
    }
}

/// #a on screen, with `log` in the log and the last `page` of it loaded.
fn screen(log: impl Iterator<Item = u64>, size: Size, page: u32) -> Screen {
    let store = Store::in_memory().unwrap();
    for n in log {
        store.insert("Test", &said(n, size, false)).unwrap();
    }
    let mut config = Config::default();
    config.ui.scrollback_page = page;
    let mut app = App::bare(Engine::new(), Some(store), config);
    app.networks.insert(
        1,
        Network {
            name: "Test".into(),
            state: ConnState::Connected,
            nick: "murk".into(),
            detail: None,
        },
    );
    let a = app.buffer_index(1, Some("#a"));
    app.switch(a);
    let mut s = Screen::new(app);
    s.draw();
    s
}

#[track_caller]
fn same_place(before: &[String], after: &[String]) {
    assert_eq!(before.len(), HEIGHT);
    assert_eq!(before, after, "the reading place moved");
}

/// Read from the middle of 100 lines while `lines` arrive.
#[track_caller]
fn stays_while(size: Size, show_joins: bool, lines: impl Iterator<Item = Line>) {
    let mut s = screen(1000..1100, size, 200);
    s.app.config.ui.show_joins_parts = show_joins;
    let before = s.scroll_up(30);
    for l in lines {
        s.app.handle_event(Event::Line(l));
    }
    same_place(&before, &s.draw());
}

/// Read from the top while the server's answer, 20 older lines, comes in.
#[track_caller]
fn stays_at_the_top(size: Size) {
    let mut s = screen(1000..1100, size, 200);
    let before = s.scroll_to_top();
    assert!(before[0].contains("m1000."), "{before:?}");
    for n in 900..920 {
        s.app.handle_event(Event::Line(said(n, size, true)));
    }
    assert_eq!(s.lines(), 120);
    same_place(&before, &s.draw());
}

#[test]
fn a_page_from_the_log_keeps_the_place_and_every_line_is_reached() {
    for size in [Short, Long] {
        let mut s = screen(1000..1100, size, 12);
        let mut seen = s.draw().join("\n");
        let mut pages = 0;
        for _ in 0..200 {
            let lines = s.lines();
            let rows = s.scroll_up(5);
            seen += &rows.join("\n");
            if s.lines() > lines {
                pages += 1;
                assert_eq!(rows, s.draw(), "the reading place moved");
            }
        }
        assert!(pages > 6);
        for n in 1000..1100 {
            assert!(seen.contains(&format!("m{n}.")), "m{n} never on screen");
        }
    }
}

#[test]
fn an_answer_at_the_top_keeps_the_place_with_short_lines() {
    stays_at_the_top(Short);
}

#[test]
fn an_answer_at_the_top_keeps_the_place_with_wrapped_lines() {
    stays_at_the_top(Long);
}

/// Lines that belong below the ones on screen.
fn missed(size: Size) -> impl Iterator<Item = Line> {
    (0..5).map(move |i| {
        let mut l = said(5000 + i, size, true);
        l.time = UNIX_EPOCH + Duration::from_secs(BASE + 1097);
        l
    })
}

#[test]
fn an_answer_below_the_place_keeps_it_with_short_lines() {
    stays_while(Short, true, missed(Short));
}

#[test]
fn an_answer_below_the_place_keeps_it_with_wrapped_lines() {
    stays_while(Long, true, missed(Long));
}

#[test]
fn live_short_lines_keep_the_place() {
    stays_while(Short, true, (2000..2005).map(|n| said(n, Short, false)));
}

#[test]
fn live_wrapped_lines_keep_the_place() {
    stays_while(Short, true, (2000..2005).map(|n| said(n, Long, false)));
}

#[test]
fn live_hidden_joins_keep_the_place() {
    stays_while(Short, false, (2000..2005).map(join));
}

#[test]
fn live_folded_joins_keep_the_place() {
    stays_while(Short, true, (2000..2005).map(join));
}

/// The first line on screen, by number.
fn first(rows: &[String]) -> u64 {
    let row = rows.iter().find(|r| r.contains('m')).unwrap();
    let from = row.rfind('m').unwrap() + 1;
    row[from..].trim_end_matches('.').parse().unwrap()
}

#[test]
fn lines_dropped_at_the_cap_are_reached_again_in_order() {
    let mut s = screen(10_000..15_000, Short, 5000);
    assert_eq!(first(&s.scroll_to_top()), 10_000);
    let a = s.app.active;
    s.app.buffers[a].scroll = 0;
    s.draw();
    for n in 20_000..20_030 {
        s.app.handle_event(Event::Line(said(n, Short, false)));
    }
    assert_eq!(s.lines(), 5000);
    s.draw();
    assert_eq!(first(&s.scroll_to_top()), 10_000);
    let shown: Vec<String> = s.app.buffers[a]
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect();
    let want: Vec<String> = (10_000..15_000)
        .chain(20_000..20_030)
        .map(|n| format!("m{n}."))
        .collect();
    assert!(shown == want, "lost, repeated or out of order");
}

#[test]
fn the_cap_does_not_move_a_reader_at_the_top() {
    let mut s = screen(10_000..15_000, Short, 5000);
    let before = s.scroll_to_top();
    for n in 20_000..20_030 {
        s.app.handle_event(Event::Line(said(n, Short, false)));
    }
    s.draw();
    same_place(&before, &s.draw());
}

/// How many older pages the client asks for until it has been quiet for a while.
async fn requests(server: &mut rig::Server) -> usize {
    let mut n = 0;
    while let Ok(Some(_)) =
        tokio::time::timeout(Duration::from_millis(4500), server.until("CHATHISTORY")).await
    {
        n += 1;
    }
    n
}

/// At the top of #a on a server that keeps history, with nothing left in the log.
async fn at_the_top() -> (Screen, rig::Rig, rig::Server) {
    let mut r = rig::Rig::new();
    let (id, mut server) = r.connect().await;
    server
        .say(":srv CAP murk NEW :batch chathistory message-tags server-time")
        .await;
    server.until("CAP REQ").await.unwrap();
    server
        .say(":srv CAP murk ACK :batch chathistory message-tags server-time")
        .await;
    server.say(":murk!u@h JOIN #a").await;
    server.until("CHATHISTORY LATEST").await.unwrap();
    for n in 0..30 {
        server
            .say(&format!("@msgid=id{n} :bob!b@h PRIVMSG #a :m{n}."))
            .await;
    }
    r.pump(|a| {
        a.find(id, Some("#a"))
            .is_some_and(|i| a.buffers[i].find_msgid("id29").is_some())
    })
    .await;
    let a = r.app.find(id, Some("#a")).unwrap();
    r.app.switch(a);
    // The rig keeps an empty app in its place; the engine lives on in ours.
    let app = std::mem::replace(
        &mut r.app,
        App::bare(Engine::new(), None, Config::default()),
    );
    let mut s = Screen::new(app);
    s.draw();
    (s, r, server)
}

#[tokio::test]
async fn redrawing_at_the_top_asks_the_server_once() {
    let (mut s, _r, mut server) = at_the_top().await;
    s.scroll_up(1_000);
    for _ in 0..50 {
        s.draw();
    }
    assert_eq!(requests(&mut server).await, 1);
}

#[tokio::test]
async fn scrolling_against_the_top_asks_the_server_once() {
    let (mut s, _r, mut server) = at_the_top().await;
    for _ in 0..5 {
        s.scroll_up(10);
    }
    s.scroll_to_top();
    for _ in 0..5 {
        s.scroll_up(10);
    }
    assert_eq!(requests(&mut server).await, 1);
}
