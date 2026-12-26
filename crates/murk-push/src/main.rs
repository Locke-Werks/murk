//! The relay as a service. Configuration is environment only:
//!   PUSH_LISTEN             127.0.0.1:port (or PORT, bound on 127.0.0.1)
//!   PUSH_DIR                where registrations are kept (default $STATE_DIRECTORY)
//!   PUSH_PUBLIC_URL         https://push.example.com, without a path
//!   PUSH_SENDERS            VAPID public keys of the IRC servers that may push,
//!                           comma-separated. `any` takes every server, for a
//!                           relay behind an app of your own
//!   PUSH_TOPIC              the app's bundle ID
//!   PUSH_TEAM_ID            the Apple team
//!   PUSH_KEY_FILE           Apple's .p8 key for production, with PUSH_KEY_ID
//!   PUSH_SANDBOX_KEY_FILE   the same for the sandbox, with PUSH_SANDBOX_KEY_ID.
//!                           An older key that is good for both may be named twice.
//!   PUSH_MAX_REGISTRATIONS  default 2000

use murk_push::{Relay, config, store::Store};
use std::time::Duration;

fn stop(why: impl std::fmt::Display) -> ! {
    eprintln!("murk-push: {why}");
    std::process::exit(2);
}

#[tokio::main]
async fn main() {
    let cfg = config::read(|key| std::env::var(key).ok()).unwrap_or_else(|e| stop(e));
    if let Err(e) = std::fs::create_dir_all(&cfg.dir) {
        stop(format!("cannot use {}: {e}", cfg.dir.display()));
    }
    let store = Store::open(cfg.dir.join("registrations.json"))
        .unwrap_or_else(|e| stop(format!("cannot read the registrations: {e}")));
    let relay = Relay::new(cfg.settings, store, cfg.apns);

    let sweeper = relay.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            sweeper.sweep().await;
        }
    });

    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .unwrap_or_else(|e| stop(format!("cannot listen on {}: {e}", cfg.listen)));
    eprintln!("murk-push: listening on {}", cfg.listen);
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = shutdown => {}
            _ = term.recv() => {}
        }
    };
    let _ = axum::serve(listener, relay.router())
        .with_graceful_shutdown(shutdown)
        .await;
    relay.settle(Duration::from_secs(5)).await;
}
