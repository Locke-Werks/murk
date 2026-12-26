//! Uploading a file to an HTTP file host and getting its public URL back.
//!
//! What is sent and what the answer means is in `murk_proto::filehost`; this sends
//! it. murk-files speaks it, and so do IRC servers that advertise FILEHOST.

use futures_util::stream;
use murk_proto::filehost;
use reqwest::header::{AUTHORIZATION, HeaderValue, LOCATION};
use std::path::Path;
use std::time::Duration;

pub use murk_proto::filehost::{Auth, MAX_BYTES};

const CHUNK: usize = 256 * 1024;

/// A best guess at the type, from the extension. The host decides for itself
/// from the bytes; this only has to be close enough to send.
pub fn mime_for(path: &Path) -> &'static str {
    filehost::mime_for(&file_name(path))
}

/// Upload `path` to `endpoint`, calling `progress(sent, total)` as bytes go out.
/// Returns the file's public URL.
pub async fn upload(
    endpoint: &str,
    auth: Auth,
    path: &Path,
    progress: impl Fn(u64, u64) + Send + Sync + 'static,
) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let cannot = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let file = tokio::fs::File::open(path).await.map_err(cannot)?;
    let total = file.metadata().await.map_err(cannot)?.len();
    let request = filehost::prepare(
        endpoint,
        &auth,
        &file_name(path),
        mime_for(path),
        total,
        MAX_BYTES,
    )?;
    // Read from disk as the request goes out, so a large file is never all in memory.
    let body = stream::unfold((file, 0u64, progress), move |(mut f, sent, p)| async move {
        let mut buf = vec![0u8; CHUNK];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                let sent = sent + n as u64;
                p(sent, total);
                Some((Ok::<_, std::io::Error>(buf), (f, sent, p)))
            }
            Err(e) => Some((Err(e), (f, sent, p))),
        }
    });
    send(request, reqwest::Body::wrap_stream(body)).await
}

/// Upload bytes already in memory, such as an image pasted from the clipboard.
pub async fn upload_bytes(
    endpoint: &str,
    auth: Auth,
    data: Vec<u8>,
    name: String,
    mime: &str,
    progress: impl Fn(u64, u64) + Send + Sync + 'static,
) -> Result<String, String> {
    let total = data.len() as u64;
    let request = filehost::prepare(endpoint, &auth, &name, mime, total, MAX_BYTES)?;
    // Hand the body over in chunks so progress tracks what has actually been taken.
    let chunks: Vec<Vec<u8>> = data.chunks(CHUNK).map(<[u8]>::to_vec).collect();
    let mut sent = 0u64;
    let body_stream = stream::iter(chunks.into_iter().map(move |c| {
        sent += c.len() as u64;
        progress(sent, total);
        Ok::<_, std::io::Error>(c)
    }));
    send(request, reqwest::Body::wrap_stream(body_stream)).await
}

async fn send(request: filehost::Request, body: reqwest::Body) -> Result<String, String> {
    crate::net::install_crypto();
    // No overall timeout: 500 MB on a slow uplink can take a long time. A
    // connection that stops moving still fails on the read timeout.
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.post(&request.url).body(body);
    for (name, value) in &request.headers {
        let mut value =
            HeaderValue::from_str(value).map_err(|e| format!("upload failed: {name}: {e}"))?;
        value.set_sensitive(name.eq_ignore_ascii_case(AUTHORIZATION.as_str()));
        req = req.header(name, value);
    }

    let resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "the upload timed out".to_string()
        } else if e.is_connect() {
            "could not reach the file host".to_string()
        } else {
            format!("upload failed: {e}")
        }
    })?;
    let status = resp.status().as_u16();
    let location = resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let text = resp.text().await.unwrap_or_default();
    filehost::finish(&request.url, status, location.as_deref(), &text)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn mime_guesses() {
        assert_eq!(mime_for(Path::new("a/B.JPG")), "image/jpeg");
        assert_eq!(mime_for(Path::new("clip.webm")), "video/webm");
        assert_eq!(mime_for(Path::new("noext")), "application/octet-stream");
    }

    /// A file host for one request. Gives its endpoint, and what it was sent.
    async fn host(answer: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/api/upload", l.local_addr().unwrap());
        let got = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut got = Vec::new();
            while !got.ends_with(b"<end>") {
                assert_ne!(s.read_buf(&mut got).await.unwrap(), 0);
            }
            s.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8(got).unwrap()
        });
        (endpoint, got)
    }

    #[tokio::test]
    async fn bytes_go_out_with_their_name_and_login() {
        let (endpoint, got) = host(
            "HTTP/1.1 201 Created\r\nLocation: ../f/1.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let auth = Auth::Basic {
            user: "me".into(),
            pass: "pw".into(),
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let progress = {
            let seen = seen.clone();
            move |sent, total| seen.lock().unwrap().push((sent, total))
        };
        let data = b"data<end>".to_vec();
        let url = upload_bytes(
            &endpoint,
            auth,
            data,
            "\u{e9}\".png".into(),
            "image/png",
            progress,
        )
        .await;
        assert_eq!(url, Ok(endpoint.replace("api/upload", "f/1.png")));
        assert_eq!(*seen.lock().unwrap(), [(9, 9)]);
        let got = got.await.unwrap();
        assert!(got.starts_with("POST /api/upload HTTP/1.1\r\n"), "{got}");
        assert!(got.ends_with("\r\n\r\ndata<end>"), "{got}");
        let mut lines: Vec<&str> = got.lines().collect();
        lines.retain(|l| {
            let l = l.to_ascii_lowercase();
            l.starts_with("content-") || l.starts_with("authorization")
        });
        lines.sort();
        assert_eq!(
            lines,
            [
                "authorization: Basic bWU6cHc=",
                "content-disposition: attachment; filename=\"\u{e9}_.png\"",
                "content-length: 9",
                "content-type: image/png",
            ]
        );
    }

    #[tokio::test]
    async fn a_file_goes_out_and_a_refusal_comes_back() {
        let (endpoint, got) =
            host("HTTP/1.1 507 Full\r\nContent-Length: 9\r\nConnection: close\r\n\r\ndisk full")
                .await;
        let file = std::env::temp_dir().join(format!("murk-upload-{}.txt", std::process::id()));
        std::fs::write(&file, "text<end>").unwrap();
        let answer = upload(&endpoint, Auth::Bearer("tok".into()), &file, |_, _| {}).await;
        let _ = std::fs::remove_file(&file);
        assert_eq!(answer, Err("upload failed: disk full".into()));
        let got = got.await.unwrap();
        assert!(got.contains("authorization: Bearer tok\r\n"), "{got}");
    }
}
