//! The first message written after connecting used to wait behind one history
//! request for every channel joined.

use murk_core::{
    BoxStream, Command, Connecting, Endpoint, Engine, Event, NetworkConfig, Transport,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;

const CHANNELS: usize = 5;

struct Pipes(mpsc::UnboundedSender<DuplexStream>);

impl Transport for Pipes {
    fn connect(&self, _: Endpoint) -> Connecting {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let _ = self.0.send(theirs);
        Box::pin(async move { Ok(Box::new(ours) as BoxStream) })
    }
}

async fn soon<T>(f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), f)
        .await
        .expect("timed out")
}

#[tokio::test]
async fn history_requests_do_not_hold_up_the_first_message() {
    let (accept, mut incoming) = mpsc::unbounded_channel();
    let engine = Engine::with_transport(Arc::new(Pipes(accept)));
    let mut events = engine.subscribe();
    let mut cfg = NetworkConfig::new("Test", "irc.example", "murk");
    cfg.autojoin = (0..CHANNELS).map(|i| format!("#c{i}")).collect();
    let id = engine.add_network(cfg);

    let (read, mut write) = tokio::io::split(soon(incoming.recv()).await.unwrap());
    let mut lines = BufReader::new(read).lines();
    // Registration, up to the JOIN for the autojoin list.
    soon(async {
        loop {
            let l = lines.next_line().await.unwrap().expect("hung up");
            let answer = match l.split(' ').next().unwrap() {
                "CAP" if l.starts_with("CAP LS") => {
                    ":srv CAP * LS :batch chathistory echo-message message-tags server-time\r\n"
                        .to_string()
                }
                "CAP" if l.starts_with("CAP REQ") => {
                    let caps = l.split_once(':').unwrap().1;
                    format!(":srv CAP * ACK :{caps}\r\n")
                }
                "CAP" => ":srv 001 murk :Welcome\r\n".to_string(),
                "JOIN" => (0..CHANNELS)
                    .map(|i| format!(":murk!u@h JOIN #c{i}\r\n"))
                    .collect(),
                _ => continue,
            };
            write.write_all(answer.as_bytes()).await.unwrap();
            if l.starts_with("JOIN") {
                break;
            }
        }
    })
    .await;
    // The person sees the channels open, and writes.
    soon(async {
        let mut joined = 0;
        while joined < CHANNELS {
            if let Event::Joined { .. } = events.recv().await.unwrap() {
                joined += 1;
            }
        }
    })
    .await;
    let written = Instant::now();
    engine.send(
        id,
        Command::Say {
            target: "#c0".into(),
            text: "hello".into(),
            action: false,
        },
    );

    let mut ahead = 0;
    soon(async {
        loop {
            let l = lines.next_line().await.unwrap().expect("hung up");
            if l.starts_with("PRIVMSG") {
                assert_eq!(l, "PRIVMSG #c0 hello");
                break;
            }
            if l.starts_with("CHATHISTORY") {
                ahead += 1;
            }
        }
    })
    .await;
    // One request may have been on its way to the socket already.
    assert!(
        ahead <= 1,
        "the message waited {:.1} s behind {ahead} history requests for {CHANNELS} channels",
        written.elapsed().as_secs_f32()
    );
}
