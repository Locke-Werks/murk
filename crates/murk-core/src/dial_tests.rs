//! Attempts to connect that never end, and what is said before they begin.

use crate::conn::{Connecting, Endpoint, Transport};
use crate::event::{Command, ConnState, Event};
use crate::link_tests::{config, quick};
use crate::{Engine, NetworkId};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Counts the attempts, none of which ends.
#[derive(Default)]
struct Hangs {
    asked: Mutex<Vec<Endpoint>>,
    open: Arc<AtomicUsize>,
}

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Transport for Hangs {
    fn connect(&self, to: Endpoint) -> Connecting {
        self.asked.lock().unwrap().push(to);
        self.open.fetch_add(1, Ordering::SeqCst);
        let open = Open(Arc::clone(&self.open));
        Box::pin(async move {
            let _open = open;
            std::future::pending().await
        })
    }
}

fn hanging() -> (Arc<Hangs>, Engine, NetworkId) {
    let hangs = Arc::new(Hangs::default());
    let engine = Engine::with_transport(hangs.clone());
    let id = engine.add_network(config(quick()));
    (hangs, engine, id)
}

#[tokio::test(start_paused = true)]
async fn an_attempt_that_never_ends_is_given_up() {
    let (hangs, engine, _) = hanging();
    let mut events = engine.subscribe();
    let detail = tokio::time::timeout(Duration::from_secs(600), async {
        loop {
            if let Event::State {
                state: ConnState::Disconnected,
                detail,
                ..
            } = events.recv().await.unwrap()
            {
                return detail;
            }
        }
    })
    .await
    .expect("waits for ever");
    assert_eq!(detail.as_deref(), Some("the server did not answer in time"));
    assert_eq!(hangs.open.load(Ordering::SeqCst), 0);
    // And tried again, like any lost connection.
    tokio::time::sleep(Duration::from_secs(70)).await;
    assert_eq!(hangs.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn what_was_said_before_an_attempt_counts_for_it() {
    // The task of the network has not run yet, so all of this waits for it.
    let (hangs, engine, id) = hanging();
    engine.send(id, Command::Disconnect { reason: None });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(hangs.asked.lock().unwrap().is_empty());

    let (hangs, engine, id) = hanging();
    let mut c = config(quick());
    c.host = "other.example".into();
    engine.reconfigure(id, c);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let asked = hangs.asked.lock().unwrap();
    let hosts: Vec<&str> = asked.iter().map(|e| e.host.as_str()).collect();
    assert_eq!(hosts, ["other.example"]);
}
