//! DCC SEND transfers over plain TCP, with the classic 32-bit acknowledgements.
//!
//! The receiver acknowledges each chunk with the total received so far as a
//! big-endian u32 (wrapping past 4 GiB); the sender may read or ignore them.
//! A resumed transfer keeps counting from the resume offset, so acks always
//! describe the whole file, not just this connection.

use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
pub use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const CHUNK: usize = 64 * 1024;
/// How long a listening sender waits for the peer to connect.
pub const ACCEPT_TIMEOUT: Duration = Duration::from_secs(180);
/// How long we try to reach a peer that listens.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Progress callback: bytes transferred so far.
pub type Progress = Box<dyn Fn(u64) + Send + Sync>;

/// The address peers on the local network can reach us at. Behind NAT this is
/// a private address; users on the open internet need port forwarding.
pub fn local_ip() -> IpAddr {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]))
}

/// The acknowledgement for `total` bytes received: the low 32 bits, big-endian.
pub fn ack_bytes(total: u64) -> [u8; 4] {
    (total as u32).to_be_bytes()
}

/// Where a download collects until it is complete. Kept after a failure so a
/// later offer of the same file can resume into it.
pub fn part_path(dest: &Path) -> PathBuf {
    dest.with_extension(match dest.extension() {
        Some(e) => format!("{}.part", e.to_string_lossy()),
        None => "part".into(),
    })
}

/// A path in `dir` for `name` where neither it nor its `.part` exists yet:
/// `file.txt`, `file (1).txt`, ... Skipping partials keeps a fresh download
/// from clobbering one that could still be resumed.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    unique_path_except(dir, name, &[])
}

/// Like [`unique_path`], also avoiding `taken`: paths promised to transfers
/// that have not created their file yet.
pub fn unique_path_except(dir: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let free = |p: &Path| !taken.iter().any(|t| t == p) && !p.exists() && !part_path(p).exists();
    let p = dir.join(name);
    if free(&p) {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| free(p))
        .unwrap()
}

/// Connect to a peer that listens. Apart from the transfer itself, so that a
/// caller can tell a peer out of reach from a transfer that broke.
pub async fn connect(addr: SocketAddr, within: Duration) -> io::Result<TcpStream> {
    tokio::time::timeout(within, TcpStream::connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?
}

/// Connect to a sender and save the file at `dest`. Stops at `size` when known,
/// otherwise when the sender closes. With `offset` above zero, appends to the
/// existing `.part` of `dest` from that byte on (the sender must have agreed
/// via RESUME/ACCEPT). Returns the file's total size.
pub async fn receive(
    addr: SocketAddr,
    size: Option<u64>,
    dest: &Path,
    offset: u64,
    progress: Progress,
) -> io::Result<u64> {
    let stream = connect(addr, CONNECT_TIMEOUT).await?;
    receive_on(stream, size, dest, offset, progress).await
}

/// The `.part` of a running download. One with data in it is worth keeping for
/// a resume; an empty one is clutter, also when the download is dropped midway.
struct Partial {
    path: PathBuf,
    total: u64,
}

impl Drop for Partial {
    fn drop(&mut self) {
        if self.total == 0 {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Receive over an already connected stream (used for passive offers, where we
/// listened). Never keeps more than `size` bytes, whatever the sender sends.
pub async fn receive_on(
    mut stream: TcpStream,
    size: Option<u64>,
    dest: &Path,
    offset: u64,
    progress: Progress,
) -> io::Result<u64> {
    stream.set_nodelay(true)?;
    let part = part_path(dest);
    // Declared before the file, so that the file is closed by the time this drops.
    let mut partial = Partial {
        path: part.clone(),
        total: offset,
    };
    let mut file = if offset > 0 {
        let mut f = OpenOptions::new().write(true).open(&part).await?;
        let have = f.metadata().await?.len();
        if have < offset {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("partial file has {have} bytes, cannot resume at {offset}"),
            ));
        }
        // Bytes past the agreed offset are the sender's to resend, not ours to keep.
        f.set_len(offset).await?;
        f.seek(io::SeekFrom::Start(offset)).await?;
        f
    } else {
        File::create(&part).await?
    };
    let mut buf = vec![0u8; CHUNK];
    let total = &mut partial.total;
    let result: io::Result<()> = async {
        loop {
            let room = match size {
                Some(s) if *total >= s => break,
                Some(s) => (s - *total).min(CHUNK as u64) as usize,
                None => CHUNK,
            };
            let n = tokio::time::timeout(IDLE_TIMEOUT, stream.read(&mut buf[..room]))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "transfer stalled"))??;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).await?;
            *total += n as u64;
            stream.write_all(&ack_bytes(*total)).await?;
            progress(*total);
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    result?;
    let total = partial.total;
    if size.is_some_and(|s| total < s) {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!(
                "sender stopped after {total} of {} bytes",
                size.unwrap_or(0)
            ),
        ));
    }
    tokio::fs::rename(&part, dest).await?;
    Ok(total)
}

/// Listen on an ephemeral port on every interface.
pub async fn listen() -> io::Result<(TcpListener, u16)> {
    let l = TcpListener::bind(("0.0.0.0", 0)).await?;
    let port = l.local_addr()?.port();
    Ok((l, port))
}

/// Wait for the peer on `listener`.
pub async fn accept_peer(listener: TcpListener) -> io::Result<TcpStream> {
    accept_within(listener, ACCEPT_TIMEOUT).await
}

/// Wait for the peer on `listener`, giving up after `within`. The error kind is
/// `TimedOut` when nobody came.
pub async fn accept_within(listener: TcpListener, within: Duration) -> io::Result<TcpStream> {
    let (stream, _) = tokio::time::timeout(within, listener.accept())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "nobody connected"))??;
    Ok(stream)
}

/// Wait for the peer on `listener`, then stream `path` to it from the start.
pub async fn send_on(listener: TcpListener, path: &Path, progress: Progress) -> io::Result<u64> {
    let stream = accept_peer(listener).await?;
    send_stream(stream, path, 0, progress).await
}

/// Connect to a peer that listened for our passive offer, then send from `offset`.
pub async fn send_to(
    addr: SocketAddr,
    path: &Path,
    offset: u64,
    progress: Progress,
) -> io::Result<u64> {
    let stream = connect(addr, CONNECT_TIMEOUT).await?;
    send_stream(stream, path, offset, progress).await
}

/// Ends the task reading acknowledgements when a send is dropped or fails: it
/// holds half of the socket, which would otherwise stay open.
struct Acks(Option<JoinHandle<()>>);

impl Drop for Acks {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// Stream `path` from byte `offset` (zero unless a RESUME was accepted).
/// Progress and the return value count the whole file, offset included.
pub async fn send_stream(
    stream: TcpStream,
    path: &Path,
    offset: u64,
    progress: Progress,
) -> io::Result<u64> {
    stream.set_nodelay(true)?;
    let size = tokio::fs::metadata(path).await?.len();
    if offset > size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("resume offset {offset} is past the end ({size} bytes)"),
        ));
    }
    let mut file = File::open(path).await?;
    file.seek(io::SeekFrom::Start(offset)).await?;
    let (mut rd, mut wr) = stream.into_split();
    // Drain acknowledgements so the peer never blocks on a full socket buffer.
    let mut acks = Acks(Some(tokio::spawn(async move {
        let mut a = [0u8; 4];
        while rd.read_exact(&mut a).await.is_ok() {}
    })));
    let mut buf = vec![0u8; CHUNK];
    let mut sent: u64 = offset;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        tokio::time::timeout(IDLE_TIMEOUT, wr.write_all(&buf[..n]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "transfer stalled"))??;
        sent += n as u64;
        progress(sent);
    }
    wr.flush().await?;
    // Give the receiver a moment to read the tail before we close.
    if let Some(task) = &mut acks.0 {
        let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    }
    // A slow receiver may still be reading; closing with its acknowledgements
    // unread would reset the connection and cost it the tail.
    acks.0 = None;
    if sent != size {
        return Err(io::Error::other("file changed while sending"));
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[tokio::test(flavor = "multi_thread")]
    async fn loopback_transfer() {
        let dir = std::env::temp_dir().join(format!("murk-dcc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();

        let (listener, port) = listen().await.unwrap();
        let src2 = src.clone();
        let sender = tokio::spawn(async move { send_on(listener, &src2, Box::new(|_| {})).await });

        let seen = Arc::new(AtomicU64::new(0));
        let s2 = seen.clone();
        let dest = unique_path(&dir, "out.bin");
        let got = receive(
            SocketAddr::from(([127, 0, 0, 1], port)),
            Some(data.len() as u64),
            &dest,
            0,
            Box::new(move |n| s2.store(n, Ordering::Relaxed)),
        )
        .await
        .unwrap();
        assert_eq!(got, data.len() as u64);
        assert_eq!(sender.await.unwrap().unwrap(), data.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert_eq!(seen.load(Ordering::Relaxed), data.len() as u64);
        // A second download of the same name does not overwrite the first.
        assert_ne!(unique_path(&dir, "out.bin"), dest);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn never_keeps_more_than_announced() {
        let dir = std::env::temp_dir().join(format!("murk-dcc-over-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (listener, port) = listen().await.unwrap();
        let sender = tokio::spawn(async move {
            let mut s = accept_peer(listener).await.unwrap();
            let _ = s.write_all(&[7; 5000]).await;
        });
        let dest = dir.join("out.bin");
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let got = receive(addr, Some(1234), &dest, 0, Box::new(|_| {})).await;
        assert_eq!(got.unwrap(), 1234);
        assert_eq!(std::fs::read(&dest).unwrap(), [7; 1234]);
        sender.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn acks_wrap_past_four_gib() {
        assert_eq!(ack_bytes(0), [0, 0, 0, 0]);
        assert_eq!(ack_bytes(0x0102_0304), [1, 2, 3, 4]);
        // A resume at 4 GiB + 10 continues the count rather than restarting it.
        let offset = (1u64 << 32) + 10;
        assert_eq!(ack_bytes(offset + 5), 15u32.to_be_bytes());
        assert_eq!(ack_bytes(u32::MAX as u64 + 1), [0, 0, 0, 0]);
    }

    #[test]
    fn part_paths_and_unique_names() {
        let dir = std::env::temp_dir().join(format!("murk-dcc-part-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(part_path(&dir.join("a.zip")), dir.join("a.zip.part"));
        assert_eq!(part_path(&dir.join("noext")), dir.join("noext.part"));
        std::fs::write(dir.join("a.zip.part"), b"x").unwrap();
        // A lingering partial reserves its name, so a fresh download goes elsewhere.
        assert_eq!(unique_path(&dir, "a.zip"), dir.join("a (1).zip"));
        // So does a transfer that has not created its file yet.
        assert_eq!(
            unique_path_except(&dir, "a.zip", &[dir.join("a (1).zip")]),
            dir.join("a (2).zip")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resumed_transfer() {
        let dir = std::env::temp_dir().join(format!("murk-dcc-resume-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 249) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let dest = dir.join("out.bin");
        let offset = 70_001u64;
        // Stray bytes past the offset must be dropped, not kept.
        let mut partial = data[..offset as usize].to_vec();
        partial.extend_from_slice(b"garbage");
        std::fs::write(part_path(&dest), &partial).unwrap();

        let (listener, port) = listen().await.unwrap();
        let src2 = src.clone();
        let sender = tokio::spawn(async move {
            let s = accept_peer(listener).await?;
            send_stream(s, &src2, offset, Box::new(|_| {})).await
        });
        let seen = Arc::new(AtomicU64::new(0));
        let s2 = seen.clone();
        let got = receive(
            SocketAddr::from(([127, 0, 0, 1], port)),
            Some(data.len() as u64),
            &dest,
            offset,
            Box::new(move |n| s2.store(n, Ordering::Relaxed)),
        )
        .await
        .unwrap();
        assert_eq!(got, data.len() as u64);
        assert_eq!(sender.await.unwrap().unwrap(), data.len() as u64);
        assert_eq!(seen.load(Ordering::Relaxed), data.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!part_path(&dest).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
