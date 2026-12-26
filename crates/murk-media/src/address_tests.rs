//! A link posted by a stranger must not make this machine talk to its own network.

use super::*;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A web server giving every request the same answer, and the number of connections it got.
pub(super) async fn server(ip: &str, answer: String) -> (SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind((ip, 0)).await.unwrap();
    let addr = l.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    (addr, hits)
}

fn page() -> String {
    let body = "<title>Router setup</title>";
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

pub(super) fn cache(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("murk-media-{name}-{}", std::process::id()))
}

#[tokio::test]
async fn a_loopback_address_is_not_contacted() {
    let (addr, hits) = server("127.0.0.1", page()).await;
    let dir = cache("literal");
    let p = Previewer::new(&dir).unwrap();
    let port = addr.port();
    // The second and third are other spellings of 127.0.0.1.
    for host in ["127.0.0.1", "2130706433", "[::ffff:127.0.0.1]"] {
        let url = format!("http://{host}:{port}/");
        assert_eq!(p.preview(&url).await, None, "{url}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_name_for_a_loopback_address_is_not_contacted() {
    let (addr, hits) = server("127.0.0.1", page()).await;
    let dir = cache("name");
    let p = Previewer::new(&dir).unwrap();
    let url = format!("http://localhost:{}/", addr.port());
    assert_eq!(p.preview(&url).await, None);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_redirect_to_a_forbidden_address_is_not_followed() {
    let (inside, hits) = server("::1", page()).await;
    let (outside, reached) = server(
        "127.0.0.1",
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{inside}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    let dir = cache("redirect");
    // 127.0.0.1 stands in for a public host here.
    let p = Previewer::with_filter(&dir, |ip| ip == IpAddr::from([127, 0, 0, 1])).unwrap();
    assert_eq!(p.preview(&format!("http://{outside}/")).await, None);
    assert_eq!(reached.load(Ordering::SeqCst), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_allowed_address_still_gets_a_preview() {
    let (addr, _) = server("127.0.0.1", page()).await;
    let dir = cache("allowed");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    for host in ["127.0.0.1", "localhost"] {
        let url = format!("http://{host}:{}/", addr.port());
        assert_eq!(p.preview(&url).await.unwrap().title, "Router setup");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn public_and_private_addresses() {
    for ip in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.8.8.8",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:192.168.1.1",
        "::127.0.0.1",
        "64:ff9b::7f00:1",
        "2002:7f00:1::",
        "fc00::1",
        "fd12::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        // Benchmarking, protocol, documentation and reserved ranges.
        "198.18.0.1",
        "198.19.255.255",
        "192.0.0.1",
        "192.0.0.170",
        "192.0.2.1",
        "192.88.99.1",
        "198.51.100.1",
        "203.0.113.1",
        "168.63.129.16",
        "240.0.0.1",
        "254.1.1.1",
        "2001:db8::1",
        "3fff::1",
        "100::1",
        "4000::1",
        // Private IPv4 addresses inside IPv6 ones.
        "::ffff:0:10.0.0.1",
        "::ffff:198.18.0.1",
        "64:ff9b::192.168.1.1",
        "64:ff9b:1::1.1.1.1",
        "2002:c0a8:101::1",
        "2001:0:102:304::1",
        "2606:4700::5efe:192.168.1.1",
        "2606:4700::200:5efe:10.0.0.1",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "100.63.0.1",
        "100.128.0.1",
        "172.32.0.1",
        "192.169.0.1",
        "2606:4700::1111",
        "::ffff:1.1.1.1",
        "64:ff9b::101:101",
        "192.0.1.1",
        "198.17.0.1",
        "198.20.0.1",
        "223.255.255.1",
        "2002:101:101::1",
        "2001:4860:4860::8888",
        "2a00:1450:4001::1",
    ] {
        assert!(is_public(ip.parse().unwrap()), "{ip}");
    }
}
