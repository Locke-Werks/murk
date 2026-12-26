//! Which pictures are requested for a page, and which one is shown.

use super::address_tests::cache;
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A web server with these paths, each a content type and a body or, for "to", the
/// address of a redirect. Returns its address and the paths asked for, in order.
async fn site(
    paths: &'static [(&'static str, &'static str, &'static str)],
) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", l.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default().to_string();
            let answer = match paths.iter().find(|(p, ..)| *p == path) {
                Some((_, "to", there)) => {
                    format!("302 Found\r\nLocation: {there}\r\nContent-Length: 0\r\n\r\n")
                }
                Some((_, kind, body)) => format!(
                    "200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
                None => "404 Not Found\r\nContent-Length: 0\r\n\r\n".into(),
            };
            log.lock().unwrap().push(path);
            let _ = s
                .write_all(
                    format!("HTTP/1.1 {answer}")
                        .replacen("\r\n", "\r\nConnection: close\r\n", 1)
                        .as_bytes(),
                )
                .await;
        }
    });
    (address, asked)
}

const WATCH: (&str, &str, &str) = (
    "/watch",
    "text/html",
    "<title>A song</title><meta property=og:image content='/page.jpg'>",
);

#[tokio::test]
async fn a_video_with_its_own_picture_does_not_load_the_one_of_its_page() {
    let (at, asked) = site(&[
        WATCH,
        ("/video.jpg", "image/jpeg", "video"),
        ("/page.jpg", "image/jpeg", "page"),
    ])
    .await;
    let dir = cache("video");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let v = p
        .video(&format!("{at}/watch"), &format!("{at}/video.jpg"))
        .await;
    assert_eq!([&v.kind, &v.title], ["video", "A song"]);
    assert_eq!(std::fs::read(v.image.unwrap()).unwrap(), b"video");
    assert_eq!(*asked.lock().unwrap(), ["/video.jpg", "/watch"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_video_without_a_picture_of_its_own_shows_the_one_of_its_page() {
    let (at, _) = site(&[WATCH, ("/page.jpg", "image/jpeg", "page")]).await;
    let dir = cache("video-page");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let v = p
        .video(&format!("{at}/watch"), &format!("{at}/video.jpg"))
        .await;
    assert_eq!([&v.kind, &v.title], ["video", "A song"]);
    assert_eq!(std::fs::read(v.image.unwrap()).unwrap(), b"page");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_picture_is_looked_for_beside_the_page_a_link_led_to() {
    let (at, asked) = site(&[
        ("/short", "to", "/blog/post/?id=1"),
        (
            "/blog/post/?id=1",
            "text/html",
            "<title>Post</title><meta property=og:image content='card.png'>",
        ),
        ("/blog/post/card.png", "image/png", "card"),
    ])
    .await;
    let dir = cache("beside");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let url = format!("{at}/short");
    let card = p.preview(&url).await.unwrap();
    assert_eq!([&card.url, &card.title], [&url, "Post"]);
    assert_eq!(
        *asked.lock().unwrap(),
        ["/short", "/blog/post/?id=1", "/blog/post/card.png"]
    );
    assert_eq!(std::fs::read(card.image.unwrap()).unwrap(), b"card");
    let _ = std::fs::remove_dir_all(dir);
}
