//! What goes first when the cache is cut down, and what stays.

use super::address_tests::{cache, server};
use super::*;
use std::time::{Duration, SystemTime};

/// A file of `size` bytes, last used `age` seconds ago.
fn put(dir: &Path, name: &str, size: usize, age: u64) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, vec![0; size]).unwrap();
    let f = std::fs::File::options().write(true).open(&path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(age))
        .unwrap();
    path
}

fn name(n: u8, ext: &str) -> String {
    format!("{n:016x}.{ext}")
}

#[test]
fn the_least_recently_used_go_first() {
    let dir = cache("trim");
    let p = Previewer::new(&dir).unwrap();
    // Names in another order than ages.
    let old = put(&dir, &name(3, "img"), 100, 300);
    let middle = put(&dir, &name(1, "img"), 100, 200);
    let new = put(&dir, &name(2, "img"), 100, 100);
    let loading = put(&dir, &name(4, "part"), 50, 5);
    let foreign = put(&dir, "notes.img", 1000, 9000);
    assert_eq!(p.cache_size(), 350);

    assert_eq!(p.trim_cache(350).unwrap(), 0);
    assert_eq!(p.trim_cache(349).unwrap(), 100);
    assert_eq!(
        [&old, &middle, &new].map(|f| f.exists()),
        [false, true, true]
    );

    crate::cache::touch(&middle);
    assert_eq!(p.trim_cache(150).unwrap(), 100);
    assert!(middle.exists() && !new.exists());

    let abandoned = put(&dir, &name(5, "part"), 10, 7200);
    let empty = put(&dir, &name(6, "img"), 0, 1);
    assert_eq!(p.clear_cache().unwrap(), 110);
    assert!(!middle.exists() && !abandoned.exists() && !empty.exists());
    assert!(loading.exists() && foreign.exists());

    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((p.cache_size(), p.trim_cache(0).unwrap()), (0, 0));
}

fn image() -> String {
    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789"
        .into()
}

#[tokio::test]
async fn showing_a_picture_again_counts_as_use_and_a_deleted_one_is_fetched_again() {
    let (addr, hits) = server("127.0.0.1", image()).await;
    let dir = cache("again");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let (a, b) = (format!("http://{addr}/a"), format!("http://{addr}/b"));
    let file = p.preview(&a).await.unwrap().image.unwrap();
    let other = p.preview(&b).await.unwrap().image.unwrap();
    for (f, age) in [(&file, 200), (&other, 100)] {
        put(&dir, f.file_name().unwrap().to_str().unwrap(), 10, age);
    }
    p.preview(&a).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(p.trim_cache(10).unwrap(), 10);
    assert!(file.exists() && !other.exists());

    p.preview(&a).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert!(p.preview(&b).await.unwrap().image.unwrap().exists());
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let _ = std::fs::remove_dir_all(dir);
}

/// Wait for the thread that trims.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what}");
}

#[tokio::test]
async fn a_limit_is_kept_at_the_start_and_while_pictures_come_in() {
    let (addr, _) = server("127.0.0.1", image()).await;
    let dir = cache("upkeep");
    let made = || Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let old: Vec<_> = (0..5)
        .map(|n| put(&dir_made(&dir), &name(n, "img"), 10, 500 - u64::from(n)))
        .collect();

    // Without a limit nothing is ever deleted.
    let free = made();
    free.preview(&format!("http://{addr}/free")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(free.cache_size(), 60);

    let p = made().with_upkeep(30, 20);
    until("not trimmed at the start", || p.cache_size() <= 30).await;
    assert!(!old[0].exists() && old[4].exists());

    let show = async |n: usize| {
        let shown = p.preview(&format!("http://{addr}/{n}")).await;
        shown.unwrap().image.unwrap()
    };
    let first = show(0).await;
    // Below the amount that is worth the work.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(p.cache_size(), 40);
    let second = show(1).await;
    until("not trimmed later", || p.cache_size() <= 30).await;
    // What was just handed out is the last to go.
    assert!(first.exists() && second.exists() && !old[4].exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn dir_made(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    dir.to_path_buf()
}

#[tokio::test]
async fn a_picture_another_murk_deleted_is_fetched_again() {
    let (addr, hits) = server("127.0.0.1", image()).await;
    let dir = cache("other");
    let p = Previewer::with_filter(&dir, |ip| ip.is_loopback()).unwrap();
    let url = format!("http://{addr}/a");
    let file = p.preview(&url).await.unwrap().image.unwrap();
    // The window and the terminal client share the folder.
    std::fs::remove_file(&file).unwrap();
    assert!(p.preview(&url).await.unwrap().image.unwrap().exists());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn limits_are_the_callers() {
    let (addr, _) = server("127.0.0.1", image()).await;
    let dir = cache("limits");
    let url = format!("http://{addr}/a");
    for (max, shown) in [(9, false), (10, true)] {
        let limits = Limits {
            image: max,
            // The same as for images: a page is cut short where an image is refused.
            html: max,
            ..Default::default()
        };
        let p = Previewer::build(&dir, |ip| ip.is_loopback(), limits).unwrap();
        assert_eq!(p.preview(&url).await.is_some(), shown);
    }
    let _ = std::fs::remove_dir_all(dir);
}
