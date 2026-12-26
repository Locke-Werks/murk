//! A link posted by a stranger must not make this machine talk to its own network.

use super::*;
use crate::net::literal_ip;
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
    // The third is 127.0.0.1 too, which the URL parser works out before the check.
    for host in ["127.0.0.1", "localhost", "2130706433"] {
        let url = format!("http://{host}:{}/", addr.port());
        assert_eq!(p.preview(&url).await.unwrap().title, "Router setup");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The check of the text must not change what the desktop fetches: on a parsed URL it
/// says the same as looking at the parsed host.
#[test]
fn a_parsed_url_is_judged_by_its_host() {
    let odd = [
        "http://134744072/",
        "http://010.8.8.8/",
        "http://8.8.8.8./",
        "http://\u{ff18}.8.8.8/",
        "https://me%40x:p%5cw@b\u{fc}cher.example:8443\\x@y?\\",
        "https://a@b@example.com/a b\tc",
        "https:\\\\example.com/",
        "https://EXAMPLE.com./%0a",
        "https://ex_am-ple.com/",
        "http://[2606:4700:0:0::1111]/",
        "http://xn--tda.example/",
    ];
    let mut parsed = 0;
    for text in crate::net::tests::REFUSED.iter().chain(&odd) {
        let Ok(url) = reqwest::Url::parse(text) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        parsed += 1;
        let by_host = literal_ip(&url).is_none_or(is_public);
        assert_eq!(may_fetch(url.as_str(), is_public), by_host, "{text}: {url}");
        // What passes as text is never an address the parser finds and refuses.
        assert!(!may_fetch(text, is_public) || by_host, "{text}: {url}");
        assert_eq!(
            crate::net::host_name(url.as_str()).as_deref(),
            url.host_str()
        );
    }
    assert!(parsed > 30, "{parsed}");
}
