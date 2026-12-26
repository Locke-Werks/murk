//! The whole way with a real Ergo: sign in, turn always-on on, register, leave, and
//! have a message arrive at Apple that only the app can read.
//!
//! It runs when MURK_PUSH_ERGO names a folder with
//!   ergo or ergo.exe  Ergo, built with `ergo/localclient.go` put into irc/webpush,
//!                     because a released Ergo will not push to this machine
//!   ircd.yaml         its default.yaml with the one listener "127.0.0.1:16667",
//!                     webpush enabled and an absolute languages path
//! and says that it was skipped otherwise.

mod rig;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{aead, agreement, hkdf, rand::SystemRandom};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

struct Ergo(Child);

impl Drop for Ergo {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Irc {
    lines: Lines<BufReader<OwnedReadHalf>>,
    out: OwnedWriteHalf,
}

impl Irc {
    async fn connect(port: u16, hello: &str) -> Self {
        for _ in 0..100 {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
                let (read, out) = stream.into_split();
                let lines = BufReader::new(read).lines();
                let mut irc = Self { lines, out };
                irc.say(hello).await;
                return irc;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("Ergo does not listen");
    }

    async fn say(&mut self, lines: &str) {
        for line in lines.lines() {
            let line = format!("{}\r\n", line.trim());
            self.out.write_all(line.as_bytes()).await.unwrap();
        }
    }

    /// Read on until a line has this in it.
    async fn until(&mut self, wanted: &str) -> String {
        let read = async {
            loop {
                let line = self.lines.next_line().await.unwrap().expect("hung up");
                if let Some(token) = line.strip_prefix("PING ") {
                    self.say(&format!("PONG {token}")).await;
                }
                assert!(!line.contains("FAIL "), "{line}");
                if line.contains(wanted) {
                    return line;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(15), read)
            .await
            .unwrap_or_else(|_| panic!("no {wanted:?}"))
    }
}

struct Size(usize);

impl hkdf::KeyType for Size {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive(salt: &[u8], secret: &[u8], info: &[&[u8]], size: usize) -> Vec<u8> {
    let mut out = vec![0; size];
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Size(size))
        .unwrap()
        .fill(&mut out)
        .unwrap();
    out
}

/// What the app's notification extension does (RFC 8291 and 8188).
fn open(
    body: &[u8],
    own: agreement::EphemeralPrivateKey,
    own_public: &[u8],
    auth: &[u8],
) -> String {
    let (salt, rest) = body.split_at(16);
    let (theirs, sealed) = (&rest[5..70], &rest[70..]);
    assert_eq!(rest[4], 65);
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, theirs);
    let key = agreement::agree_ephemeral(own, &peer, |shared| {
        derive(auth, shared, &[b"WebPush: info\0", own_public, theirs], 32)
    })
    .unwrap();
    let secret = derive(salt, &key, &[b"Content-Encoding: aes128gcm\0"], 16);
    let nonce = derive(salt, &key, &[b"Content-Encoding: nonce\0"], 12);
    let secret = aead::UnboundKey::new(&aead::AES_128_GCM, &secret).unwrap();
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce).unwrap();
    let mut sealed = sealed.to_vec();
    let plain = aead::LessSafeKey::new(secret)
        .open_in_place(nonce, aead::Aad::empty(), &mut sealed)
        .unwrap();
    // A 2 marks the end of the text, zeros fill the rest.
    let end = plain.iter().rposition(|b| *b != 0).unwrap();
    assert_eq!(plain[end], 2);
    String::from_utf8(plain[..end].to_vec()).unwrap()
}

fn start(folder: &Path, dir: &Path, port: u16) -> Ergo {
    let config = std::fs::read_to_string(folder.join("ircd.yaml")).unwrap();
    let config = config
        .replace("127.0.0.1:16667", &format!("127.0.0.1:{port}"))
        // As it is by default: everybody decides for themselves.
        .replace("always-on: \"opt-out\"", "always-on: \"opt-in\"");
    std::fs::write(dir.join("ircd.yaml"), config).unwrap();
    let ergo = |action: &str| {
        let mut command = Command::new(folder.join("ergo"));
        command
            .args([action, "--conf", "ircd.yaml"])
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    assert!(ergo("initdb").status().unwrap().success());
    Ergo(ergo("run").spawn().unwrap())
}

#[tokio::test]
async fn a_message_reaches_a_phone_whose_app_is_closed() {
    let Some(folder) = std::env::var_os("MURK_PUSH_ERGO") else {
        eprintln!("skipped: MURK_PUSH_ERGO is not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let _ergo = start(folder.as_ref(), dir.path(), port);

    let (apple, apple_url) = rig::apple().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut settings = rig::settings();
    settings.public_url = format!("https://{at}");
    let relay = rig::relay(dir.path(), settings, &rig::key().1, &apple_url, None);
    let router = relay.router();
    tokio::spawn(async move { axum::serve(listener, router).await });

    let hello = "CAP REQ :draft/account-registration draft/webpush
        NICK alice
        USER alice 0 * :alice
        CAP END";
    let mut alice = Irc::connect(port, hello).await;
    let line = alice.until("VAPID=").await;
    let vapid = line.split("VAPID=").nth(1).unwrap();
    let vapid = vapid.split(' ').next().unwrap();
    alice.until(" 422 ").await;
    alice.say("REGISTER * * correct-horse").await;
    alice.until("REGISTER SUCCESS").await;
    alice.say("PRIVMSG NickServ :SET always-on true").await;
    alice.until("always-on").await;
    alice.say("JOIN #harbor").await;
    alice.until(" 366 ").await;

    let new = json!({ "token": rig::token(1), "environment": "production", "sender": vapid });
    let answer = reqwest::Client::new()
        .post(format!("http://{at}/v1/registrations"))
        .body(new.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 201);
    let said: Value = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
    let endpoint = said["endpoint"].as_str().unwrap();

    let random = SystemRandom::new();
    let own = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &random).unwrap();
    let public = own.compute_public_key().unwrap();
    let auth = [7u8; 16];
    let keys = format!("p256dh={};auth={}", B64.encode(&public), B64.encode(auth));
    alice
        .say(&format!("WEBPUSH REGISTER {endpoint} {keys}"))
        .await;
    alice.until("WEBPUSH REGISTER").await;
    apple.reaches(1).await;
    assert_eq!(apple.last().header("apns-push-type"), "background");

    // The app is closed.
    alice.say("QUIT").await;
    drop(alice);

    let mut bob = Irc::connect(port, "NICK bob\nUSER bob 0 * :bob").await;
    bob.until(" 422 ").await;
    bob.say("JOIN #harbor").await;
    let names = bob.until(" 353 ").await;
    assert!(names.contains("alice"), "{names}");
    bob.say("PRIVMSG alice :the boat is in").await;
    apple.reaches(2).await;
    let got = apple.last();
    assert_eq!(got.header("apns-push-type"), "alert");
    let line = open(&got.message(), own, public.as_ref(), &auth);
    assert!(line.contains(" PRIVMSG alice :the boat is in"), "{line}");
    assert!(line.contains("msgid="), "{line}");
    // Nothing of it is legible in what the relay sent on.
    assert!(!got.payload.to_string().contains("boat"));

    // A line in a channel counts when it names her.
    bob.say("PRIVMSG #harbor :nobody in particular").await;
    bob.say("PRIVMSG #harbor :alice: are you there?").await;
    apple.reaches(3).await;

    // The app is deleted. Ergo learns it from the relay and stops.
    let gone = json!({ "reason": "Unregistered", "timestamp": (rig::now() + 60) * 1000 });
    apple.next(410, gone);
    for text in ["one", "two", "three"] {
        bob.say(&format!("PRIVMSG alice :{text}")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    apple.reaches(4).await;

    // Back again, she finds herself where she was, and what was said.
    let hello = "CAP REQ :draft/chathistory batch server-time message-tags
        PASS alice:correct-horse
        NICK alice
        USER alice 0 * :alice
        CAP END";
    let mut alice = Irc::connect(port, hello).await;
    alice.until("JOIN #harbor").await;
    alice.say("CHATHISTORY LATEST bob * 10").await;
    alice.until("the boat is in").await;
}
