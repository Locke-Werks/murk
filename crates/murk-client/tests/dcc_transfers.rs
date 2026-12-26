//! File transfers with a peer on 127.0.0.1, the offers travelling through the
//! scripted IRC server.

mod rig;

use murk_client::dcc::{State, Transfer, Unreachable};
use murk_core::NetworkId;
use murk_proto::dcc::DccOffer;
use rig::{Rig, Server, soon};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// 127.0.0.1 as offers carry it.
const HOME: &str = "2130706433";
const SHORT: Duration = Duration::from_millis(200);

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("murk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn data(len: u32) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn transfer(r: &Rig, id: u32) -> &Transfer {
    r.app.transfers.list.iter().find(|t| t.id == id).unwrap()
}

/// Apply updates until `done` holds for the transfer.
async fn until(r: &mut Rig, id: u32, done: impl Fn(&Transfer) -> bool) {
    soon(async {
        loop {
            r.app.transfers.poll();
            if done(transfer(r, id)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

/// What follows `DCC ` in the next one sent to bob.
async fn dcc(s: &mut Server) -> String {
    let l = s.until("PRIVMSG bob :\x01DCC ").await.unwrap();
    l["PRIVMSG bob :\x01DCC ".len()..]
        .trim_end_matches('\x01')
        .to_string()
}

async fn sent_offer(s: &mut Server) -> DccOffer {
    murk_proto::dcc::parse(&dcc(s).await).unwrap()
}

async fn says(r: &mut Rig, s: &mut Server, who: &str, dcc: &str) {
    s.say(&format!(":{who}!u@h PRIVMSG murk :\x01DCC {dcc}\x01"))
        .await;
    r.sync(s).await;
}

async fn listen() -> (TcpListener, u16) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// A port nobody listens on.
async fn closed_port() -> u16 {
    listen().await.1
}

/// Read until the other side closes, or `len` bytes.
async fn read(mut c: TcpStream, len: usize) -> Vec<u8> {
    let mut got = vec![0; len];
    soon(c.read_exact(&mut got)).await.unwrap();
    got
}

/// The other side has closed its end.
async fn closed(c: &mut TcpStream) {
    let mut rest = Vec::new();
    // A reset is as closed as an end.
    let _ = soon(c.read_to_end(&mut rest)).await;
}

async fn passive_offer(r: &mut Rig, s: &mut Server, id: NetworkId, path: PathBuf) -> (u32, String) {
    r.app.transfers.passive = true;
    let engine = r.app.engine.clone();
    let t = r.app.transfers.send(id, "bob", path, &engine).unwrap();
    let o = sent_offer(s).await;
    assert!(o.passive());
    (t, o.token.unwrap())
}

#[tokio::test]
async fn a_passive_send_goes_where_the_answer_says() {
    let dir = Dir::new("passive-send");
    let body = data(200_000);
    let path = dir.file("a b.bin", &body);
    let mut r = Rig::new();
    let (net, mut s) = r.in_channel().await;
    let (id, token) = passive_offer(&mut r, &mut s, net, path).await;
    assert_eq!(transfer(&r, id).state, State::Waiting);

    let (l, port) = listen().await;
    let answer = format!("SEND \"a b.bin\" {HOME} {port} {} {token}", body.len());
    // Someone else who knows the token makes an offer of their own, no more.
    says(&mut r, &mut s, "eve", &answer).await;
    assert_eq!(r.app.transfers.list.len(), 2);
    assert_eq!(r.app.transfers.list[1].state, State::Offered);
    assert!(tokio::time::timeout(SHORT, l.accept()).await.is_err());

    says(&mut r, &mut s, "bob", &answer).await;
    assert_eq!(r.app.transfers.list.len(), 2, "the answer is not an offer");
    let (c, _) = soon(l.accept()).await.unwrap();
    assert_eq!(read(c, body.len()).await, body);
    until(&mut r, id, |t| t.state == State::Done).await;
    assert_eq!(transfer(&r, id).done, body.len() as u64);

    // A second answer opens nothing.
    says(&mut r, &mut s, "bob", &answer).await;
    assert_eq!(r.app.transfers.list.len(), 2);
    assert!(tokio::time::timeout(SHORT, l.accept()).await.is_err());
}

#[tokio::test]
async fn a_passive_send_resumes() {
    let dir = Dir::new("passive-resume");
    let body = data(100_000);
    let path = dir.file("a.bin", &body);
    let mut r = Rig::new();
    let (net, mut s) = r.in_channel().await;
    let (id, token) = passive_offer(&mut r, &mut s, net, path).await;

    says(&mut r, &mut s, "eve", &format!("RESUME a.bin 0 5 {token}")).await;
    assert_eq!(transfer(&r, id).done, 0);
    s.say(&format!(
        ":bob!u@h PRIVMSG murk :\x01DCC RESUME file.ext 0 60000 {token}\x01"
    ))
    .await;
    r.pump(|a| a.transfers.list[0].done == 60_000).await;
    assert_eq!(
        dcc(&mut s).await,
        format!("ACCEPT file.ext 0 60000 {token}")
    );

    let (l, port) = listen().await;
    let answer = format!("SEND a.bin {HOME} {port} 100000 {token}");
    says(&mut r, &mut s, "bob", &answer).await;
    let (c, _) = soon(l.accept()).await.unwrap();
    assert_eq!(read(c, 40_000).await, body[60_000..]);
    until(&mut r, id, |t| t.state == State::Done).await;
    assert_eq!(transfer(&r, id).done, 100_000);
}

#[tokio::test]
async fn a_passive_offer_is_received_and_resumed() {
    let dir = Dir::new("passive-receive");
    let body = data(50_000);
    dir.file("a.bin.part", &body[..20_000]);
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let engine = r.app.engine.clone();
    for (name, from) in [("a.bin", 20_000), ("b.bin", 0)] {
        says(
            &mut r,
            &mut s,
            "bob",
            &format!("SEND {name} {HOME} 0 50000 77"),
        )
        .await;
        let id = r.app.transfers.list.last().unwrap().id;
        let to = r.app.transfers.accept(id, &dir.0, &engine).unwrap();
        if from > 0 {
            assert_eq!(dcc(&mut s).await, format!("RESUME {name} 0 {from} 77"));
            says(&mut r, &mut s, "bob", &format!("ACCEPT {name} 0 {from} 77")).await;
        }
        let answer = sent_offer(&mut s).await;
        assert_eq!(answer.token.as_deref(), Some("77"));
        assert_eq!(
            (answer.filename.as_str(), answer.size),
            (name, Some(50_000))
        );
        until(&mut r, id, |t| t.state == State::Active).await;
        assert!(!transfer(&r, id).connected);
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, answer.port))
            .await
            .unwrap();
        c.write_all(&body[from..]).await.unwrap();
        until(&mut r, id, |t| t.state == State::Done).await;
        assert_eq!(std::fs::read(to).unwrap(), body);
    }
}

#[tokio::test]
async fn cancelling_closes_the_connection_and_keeps_the_partial() {
    let dir = Dir::new("cancel");
    let mut r = Rig::new();
    let (net, mut s) = r.in_channel().await;
    let engine = r.app.engine.clone();
    let (l, port) = listen().await;

    // A download under way, first with nothing received, then with something.
    for (name, bytes) in [("empty.bin", 0u64), ("some.bin", 1000)] {
        let offer = format!("SEND {name} {HOME} {port} 5000");
        says(&mut r, &mut s, "bob", &offer).await;
        let id = r.app.transfers.list.last().unwrap().id;
        assert!(!r.app.transfers.cancel(id), "an offer is declined instead");
        r.app.transfers.accept(id, &dir.0, &engine).unwrap();
        let (mut c, _) = soon(l.accept()).await.unwrap();
        c.write_all(&data(bytes as u32)).await.unwrap();
        until(&mut r, id, |t| t.connected && t.done == bytes).await;
        let part = dir.0.join(format!("{name}.part"));
        soon(async {
            while !part.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(r.app.transfers.cancel(id));
        closed(&mut c).await;
        r.app.transfers.poll();
        let t = transfer(&r, id);
        assert!(t.cancelled && t.finished());
        assert_eq!(part.exists(), bytes > 0);
        assert_eq!(t.resumable(), bytes > 0);
        assert!(!r.app.transfers.cancel(id), "it has ended already");
    }

    // A send that waits: its listener goes away.
    let path = dir.file("big.bin", &data(8_000_000));
    let id = r.app.transfers.send(net, "bob", path, &engine).unwrap();
    let o = sent_offer(&mut s).await;
    assert!(r.app.transfers.cancel(id));
    tokio::task::yield_now().await;
    let there = TcpStream::connect((Ipv4Addr::LOCALHOST, o.port));
    assert!(!matches!(
        tokio::time::timeout(SHORT, there).await,
        Ok(Ok(_))
    ));

    // Offered again, and stopped while the peer reads nothing.
    let id = r.app.transfers.retry(id, &engine).unwrap();
    let o = sent_offer(&mut s).await;
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, o.port))
        .await
        .unwrap();
    until(&mut r, id, |t| t.state == State::Active).await;
    assert!(r.app.transfers.cancel(id));
    closed(&mut c).await;

    r.app.transfers.clear_finished();
    assert!(r.app.transfers.list.is_empty());
}

#[tokio::test]
async fn a_failure_says_which_side_was_out_of_reach() {
    let dir = Dir::new("unreachable");
    let path = dir.file("a.bin", &data(100));
    let mut r = Rig::new();
    let (net, mut s) = r.in_channel().await;
    let engine = r.app.engine.clone();
    r.app.transfers.timeouts.accept = SHORT;
    r.app.transfers.timeouts.connect = SHORT;
    let failed = |t: &Transfer| matches!(t.state, State::Failed(_));

    let ours = r.app.transfers.send(net, "bob", path.clone(), &engine);
    let ours = ours.unwrap();
    assert!(!sent_offer(&mut s).await.passive(), "active unless asked");
    until(&mut r, ours, failed).await;
    assert_eq!(transfer(&r, ours).unreachable, Some(Unreachable::Us));

    // The same file, offered again so that we connect.
    r.app.transfers.passive = true;
    let again = r.app.transfers.retry(ours, &engine).unwrap();
    assert_eq!(r.app.transfers.list.len(), 1);
    let token = sent_offer(&mut s).await.token.unwrap();
    let port = closed_port().await;
    let answer = format!("SEND a.bin {HOME} {port} 100 {token}");
    says(&mut r, &mut s, "bob", &answer).await;
    until(&mut r, again, failed).await;
    assert_eq!(transfer(&r, again).unreachable, Some(Unreachable::Them));

    // Nobody answered: that is nobody's connection failing.
    let (id, _) = passive_offer(&mut r, &mut s, net, path).await;
    until(&mut r, id, failed).await;
    assert_eq!(transfer(&r, id).unreachable, None);

    for (port, side) in [(port, Unreachable::Them), (0, Unreachable::Us)] {
        let offer = format!("SEND in.bin {HOME} {port} 100 9");
        says(&mut r, &mut s, "bob", &offer).await;
        let id = r.app.transfers.list.last().unwrap().id;
        r.app.transfers.accept(id, &dir.0, &engine).unwrap();
        until(&mut r, id, failed).await;
        assert_eq!(transfer(&r, id).unreachable, Some(side));
    }
}

#[tokio::test]
async fn speed_counts_this_connection_only() {
    let dir = Dir::new("speed");
    dir.file("a.bin.part", &data(1_000_000));
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let engine = r.app.engine.clone();
    let (l, port) = listen().await;
    let offer = format!("SEND a.bin {HOME} {port} 2000000");
    says(&mut r, &mut s, "bob", &offer).await;
    let id = r.app.transfers.list[0].id;
    r.app.transfers.accept(id, &dir.0, &engine).unwrap();
    says(
        &mut r,
        &mut s,
        "bob",
        &format!("ACCEPT a.bin {port} 1000000"),
    )
    .await;
    let (mut c, _) = soon(l.accept()).await.unwrap();
    c.write_all(&[1; 1000]).await.unwrap();
    until(&mut r, id, |t| t.done == 1_001_000).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let t = transfer(&r, id);
    let speed = t.speed().unwrap();
    assert!(speed > 0.0 && speed <= 5000.0, "{speed}");
    assert!(t.seconds_left().unwrap() >= 199);
    r.app.transfers.cancel(id);
    assert_eq!(transfer(&r, id).speed(), None);
}

#[tokio::test]
async fn two_downloads_of_one_name_get_a_file_each() {
    let dir = Dir::new("same-name");
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let engine = r.app.engine.clone();
    let mut to = Vec::new();
    for token in [1, 2] {
        says(
            &mut r,
            &mut s,
            "bob",
            &format!("SEND a.bin {HOME} 0 9 {token}"),
        )
        .await;
        let id = r.app.transfers.list.last().unwrap().id;
        to.push(r.app.transfers.accept(id, &dir.0, &engine).unwrap());
    }
    assert_ne!(to[0], to[1]);
}

/// Bob offers `name` passively, and we accept. Returns the transfer and where
/// it is to be saved.
async fn accept_passive(
    r: &mut Rig,
    s: &mut Server,
    dir: &Dir,
    name: &str,
    size: usize,
    token: u32,
) -> (u32, PathBuf) {
    let offer = format!("SEND {name} {HOME} 0 {size} {token}");
    says(r, s, "bob", &offer).await;
    let id = r.app.transfers.list.last().unwrap().id;
    let engine = r.app.engine.clone();
    let to = r.app.transfers.accept(id, &dir.0, &engine).unwrap();
    (id, to)
}

fn failed(t: &Transfer) -> bool {
    matches!(t.state, State::Failed(_))
}

/// Connect to `port` from 127.0.0.2. macOS has only 127.0.0.1 unless told.
#[cfg(not(target_os = "macos"))]
async fn stranger(port: u16) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(([127, 0, 0, 2], 0).into()).unwrap();
    socket.connect(([127, 0, 0, 1], port).into()).await.unwrap()
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_stranger_who_calls_first_is_not_the_sender() {
    let dir = Dir::new("stranger");
    let body = data(5000);
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let (id, to) = accept_passive(&mut r, &mut s, &dir, "a.bin", body.len(), 7).await;
    let port = sent_offer(&mut s).await.port;

    let mut c = stranger(port).await;
    let _ = c.write_all(&[0xee; 5000]).await;
    closed(&mut c).await;
    r.app.transfers.poll();
    let t = transfer(&r, id);
    assert!(!t.connected && t.state == State::Active, "{:?}", t.state);
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);

    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    c.write_all(&body).await.unwrap();
    until(&mut r, id, |t| t.state == State::Done).await;
    assert_eq!(std::fs::read(to).unwrap(), body);
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_wait_that_only_strangers_answered_says_so() {
    let dir = Dir::new("strangers");
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    r.app.transfers.timeouts.accept = Duration::from_millis(500);
    let (id, _) = accept_passive(&mut r, &mut s, &dir, "a.bin", 9, 7).await;
    let port = sent_offer(&mut s).await.port;
    let mut c = stranger(port).await;
    closed(&mut c).await;
    until(&mut r, id, |t| t.finished()).await;
    let State::Failed(why) = &transfer(&r, id).state else {
        panic!("not failed");
    };
    assert!(why.contains("another address"), "{why}");
    // Somebody got through, so being out of reach was not the trouble.
    assert_eq!(transfer(&r, id).unreachable, None);
}

#[tokio::test]
async fn a_restarted_download_does_not_write_through_a_link() {
    let dir = Dir::new("restart-link");
    let body = data(500);
    dir.file("a.bin.part", &body[..100]);
    let (gone, at) = (dir.0.join("gone"), dir.0.join("a (1).bin.part"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&gone, at);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&gone, at);
    if let Err(e) = made {
        return eprintln!("skipped, no link: {e}");
    }
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    r.app.transfers.timeouts.resume = SHORT;
    let (id, _) = accept_passive(&mut r, &mut s, &dir, "a.bin", 500, 7).await;
    assert!(dcc(&mut s).await.starts_with("RESUME"));
    let port = sent_offer(&mut s).await.port;
    until(&mut r, id, |t| {
        t.path.as_deref() != Some(&dir.0.join("a.bin"))
    })
    .await;
    assert_eq!(transfer(&r, id).path, Some(dir.0.join("a (2).bin")));
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    c.write_all(&body).await.unwrap();
    until(&mut r, id, |t| t.state == State::Done).await;
    assert!(!gone.exists());
    assert_eq!(std::fs::read(dir.0.join("a (2).bin")).unwrap(), body);
}

#[tokio::test]
async fn a_restarted_download_avoids_names_given_out_since() {
    let dir = Dir::new("restart-name");
    dir.file("a.bin.part", &data(100));
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    r.app.transfers.timeouts.resume = SHORT;
    let (first, whole) = accept_passive(&mut r, &mut s, &dir, "a.bin", 500, 1).await;
    let (_, second) = accept_passive(&mut r, &mut s, &dir, "a.bin", 500, 2).await;
    assert_eq!(second, dir.0.join("a (1).bin"));
    until(&mut r, first, |t| t.path.as_ref() != Some(&whole)).await;
    assert_ne!(transfer(&r, first).path, Some(second));
}

#[tokio::test]
async fn another_spelling_does_not_resume_into_a_running_download() {
    let dir = Dir::new("spelling");
    dir.file("a.bin.part", &data(100));
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let (first, _) = accept_passive(&mut r, &mut s, &dir, "a.bin", 500, 1).await;
    // Accepting it once more is refused, and must not give its path away.
    let engine = r.app.engine.clone();
    assert!(r.app.transfers.accept(first, &dir.0, &engine).is_err());
    let (_, to) = accept_passive(&mut r, &mut s, &dir, "A.BIN", 500, 2).await;
    assert_eq!(to, dir.0.join("A (1).BIN"));
}

#[tokio::test]
async fn a_download_is_never_saved_as_a_partial() {
    let dir = Dir::new("part-name");
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    for (token, name) in [(1, "a.bin.part"), (2, "b.PART")] {
        let (_, to) = accept_passive(&mut r, &mut s, &dir, name, 9, token).await;
        let to = to.to_string_lossy().to_lowercase();
        assert!(!to.ends_with(".part"), "{to}");
    }
}

#[tokio::test]
async fn a_sender_that_starts_over_does_not_cost_us_the_partial() {
    let dir = Dir::new("accept-zero");
    let body = data(500);
    let part = dir.file("a.bin.part", &body[..100]);
    let mut r = Rig::new();
    let (_, mut s) = r.in_channel().await;
    let (id, _) = accept_passive(&mut r, &mut s, &dir, "a.bin", 500, 7).await;
    assert_eq!(dcc(&mut s).await, "RESUME a.bin 0 100 7");
    says(&mut r, &mut s, "bob", "ACCEPT a.bin 0 0 7").await;
    let port = sent_offer(&mut s).await.port;
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    c.write_all(&[9; 10]).await.unwrap();
    drop(c);
    until(&mut r, id, failed).await;
    assert_eq!(std::fs::read(part).unwrap(), body[..100]);
}
