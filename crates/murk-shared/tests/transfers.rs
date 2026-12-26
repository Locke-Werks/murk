//! What a transfer list says about each transfer, and what it lets the user do.

use murk_client::dcc::{State, Unreachable};
use murk_client::{App, Network};
use murk_core::{ConnState, Engine};
use murk_shared::transfers::{Actions, Item, active, items};

fn app() -> App {
    let mut app = App::bare(Engine::new(), None, Default::default());
    app.networks.insert(
        1,
        Network {
            name: "Test".into(),
            state: ConnState::Connected,
            nick: "murk".into(),
            detail: None,
        },
    );
    app
}

fn offer(app: &mut App, args: &str) -> usize {
    let offer = murk_proto::dcc::parse(args).unwrap();
    app.transfers.offered(1, "bob", offer).unwrap();
    app.transfers.list.len() - 1
}

fn newest(app: &App) -> Item {
    items(app).remove(0)
}

#[test]
fn a_download_from_offer_to_end() {
    let mut app = app();
    offer(&mut app, "SEND first.txt 1 5000 10");
    let i = offer(&mut app, "SEND ../a.txt 1 5000 2048");
    assert_eq!(items(&app).len(), 2);
    let it = newest(&app);
    assert_eq!((it.filename.as_str(), it.state), ("a.txt", "offered"));
    assert_eq!((it.network.as_str(), it.nick.as_str()), ("Test", "bob"));
    assert_eq!((it.direction, it.detail.as_str()), ("incoming", "2.0 KB"));
    let answer = Actions {
        accept: true,
        decline: true,
        ..Default::default()
    };
    assert_eq!(it.actions, answer);
    assert_eq!(active(&app), 0);

    let stop = Actions {
        cancel: true,
        ..Default::default()
    };
    app.transfers.list[i].state = State::Active;
    let it = newest(&app);
    assert_eq!((it.state, it.actions), ("waiting", stop));
    assert_eq!(active(&app), 1);

    app.transfers.list[i].connected = true;
    app.transfers.list[i].done = 512;
    let it = newest(&app);
    assert_eq!((it.state, it.actions), ("active", stop));
    assert_eq!((it.progress, it.done, it.total), (0.25, 512, Some(2048)));
    assert_eq!(it.detail, "512 B of 2.0 KB");
    assert_eq!(it.path, None);

    app.transfers.list[i].state = State::Done;
    app.transfers.list[i].path = Some("a.txt".into());
    let it = newest(&app);
    assert_eq!((it.state, it.progress), ("done", 1.0));
    assert_eq!(it.path.as_deref(), Some("a.txt"));
    assert!(it.actions.open && !it.actions.cancel);
    assert_eq!(active(&app), 0);
}

#[test]
fn a_send_that_ends_early_can_be_tried_again() {
    let mut app = app();
    let i = offer(&mut app, "SEND a.txt 1 5000 10");
    let t = &mut app.transfers.list[i];
    t.outgoing = true;
    t.path = Some("a.txt".into());
    t.state = State::Failed("no".into());
    t.unreachable = Some(Unreachable::Us);
    let it = newest(&app);
    assert_eq!((it.state, it.detail.as_str()), ("failed", "no"));
    assert_eq!((it.direction, it.unreachable), ("outgoing", Some("us")));
    assert!(it.actions.retry && !it.actions.open && !it.resumable);

    app.transfers.list[i].cancelled = true;
    let it = newest(&app);
    assert_eq!((it.state, it.actions.retry), ("cancelled", true));
}

#[test]
fn a_partial_download_says_it_can_be_resumed() {
    let dir = std::env::temp_dir().join(format!("murk-items-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt.part"), "abc").unwrap();
    let mut app = app();
    let i = offer(&mut app, "SEND a.txt 1 5000 10");
    app.transfers.list[i].state = State::Failed("lost".into());
    app.transfers.list[i].path = Some(dir.join("a.txt"));
    let it = newest(&app);
    assert!(it.resumable && !it.actions.retry);
    assert!(it.detail.starts_with("lost; "));
    // Under another name than the offer's it would not be found again.
    app.transfers.list[i].path = Some(dir.join("a (1).txt"));
    assert!(!newest(&app).resumable);
    let _ = std::fs::remove_dir_all(&dir);
}
