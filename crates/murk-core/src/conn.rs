//! Transport: TCP or TLS, line framing, and outgoing flood control.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf,
};
use tokio::net::TcpStream;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::time::Instant;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub type BoxStream = Box<dyn Stream>;

/// Where one connection goes, as configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The network's name, for a transport that keeps settings per network.
    pub network: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    /// Accept invalid certificates. Only for self-signed test servers.
    pub tls_insecure: bool,
}

pub type Connecting = Pin<Box<dyn Future<Output = io::Result<BoxStream>> + Send>>;

/// Opens the byte stream a session runs over, so a frontend can bring its own
/// TCP and TLS. The stream carries plain IRC: when `tls` is set, the transport
/// has done the handshake and checked the certificate before it returns.
///
/// Dropping the future gives up the attempt, and dropping the stream closes the
/// connection. A read of zero bytes means the other side closed it. The text of
/// an error is shown to the user.
pub trait Transport: Send + Sync {
    fn connect(&self, to: Endpoint) -> Connecting;
}

/// TCP sockets of our own and rustls, trusting the system's root certificates.
#[derive(Debug, Default, Clone, Copy)]
pub struct SocketTransport;

impl Transport for SocketTransport {
    fn connect(&self, to: Endpoint) -> Connecting {
        Box::pin(async move { connect(&to.host, to.port, to.tls, to.tls_insecure).await })
    }
}

async fn connect(host: &str, port: u16, tls: bool, insecure: bool) -> io::Result<BoxStream> {
    let tcp = TcpStream::connect((host, port)).await?;
    tcp.set_nodelay(true)?;
    if !tls {
        return Ok(Box::new(tcp));
    }
    let config = tls_config(insecure);
    let name = rustls_pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await?;
    Ok(Box::new(stream))
}

fn tls_config(insecure: bool) -> ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default protocol versions");
    if insecure {
        return builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
            .with_no_client_auth();
    }
    let mut roots = RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    builder.with_root_certificates(roots).with_no_client_auth()
}

#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &rustls_pki_types::CertificateDer<'_>,
        _: &[rustls_pki_types::CertificateDer<'_>],
        _: &rustls_pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub struct LineReader {
    inner: BufReader<ReadHalf<BoxStream>>,
    buf: Vec<u8>,
}

impl LineReader {
    /// Next line, decoded as UTF-8 with a Latin-1 fallback for legacy networks.
    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        loop {
            // The caller may drop this future halfway through a line, so what has
            // been read stays in the buffer for the next call.
            let n = self.inner.read_until(b'\n', &mut self.buf).await?;
            if n == 0 && self.buf.is_empty() {
                return Ok(None);
            }
            while matches!(self.buf.last(), Some(b'\n' | b'\r')) {
                self.buf.pop();
            }
            if self.buf.is_empty() {
                continue;
            }
            let line = match std::str::from_utf8(&self.buf) {
                Ok(s) => s.to_string(),
                Err(_) => self.buf.iter().map(|&b| b as char).collect(),
            };
            self.buf.clear();
            return Ok(Some(line));
        }
    }
}

/// Raw writer; throttling lives in the writer task.
pub struct LineWriter {
    inner: WriteHalf<BoxStream>,
}

impl LineWriter {
    async fn write_line(&mut self, line: &str) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(line.len() + 2);
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        self.inner.write_all(&bytes).await?;
        self.inner.flush().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// Sent immediately, ahead of the queue and outside the throttle: PONG.
    /// QUIT is deliberately not urgent, so lines typed before it still go out.
    Urgent,
    Normal,
    /// Dropped when anything else is waiting: typing notifications.
    Low,
    /// What Murk asks or answers on its own, such as history. It waits for what the
    /// person sends, and is dropped when the connection is closed on purpose.
    Background,
}

impl Priority {
    pub fn of(m: &murk_proto::Message) -> Priority {
        match m.command.as_str() {
            "PONG" => Priority::Urgent,
            "TAGMSG" if m.has_tag("+typing") => Priority::Low,
            _ => Priority::Normal,
        }
    }

    /// The same for a line the session sends in answer to `to`, which nobody typed.
    pub fn of_answer(m: &murk_proto::Message, to: &murk_proto::Message) -> Priority {
        match m.command.as_str() {
            // The configured commands go out after registration, in their order.
            _ if to.command == "001" => Priority::of(m),
            "CHATHISTORY" | "NOTICE" => Priority::Background,
            _ => Priority::of(m),
        }
    }
}

/// Each throttled line costs `PENALTY`; the send clock may run at most `BURST` ahead of real time.
const PENALTY: Duration = Duration::from_millis(2000);
const BURST: Duration = Duration::from_secs(10);
/// The part of the burst that background lines leave alone, so that what somebody
/// writes meanwhile can go out at once. One line's worth: more would keep channels
/// empty for longer after joining.
const RESERVE: Duration = PENALTY;
/// While somebody sends a lot, every this many lines one background line gets a turn.
const TURN: u32 = 5;

pub type WriteQueue = tokio::sync::mpsc::UnboundedSender<(Priority, String)>;

/// Lines waiting to be written, each kind in the order it came.
#[derive(Default)]
struct Waiting {
    urgent: VecDeque<String>,
    /// Normal and low ones.
    typed: VecDeque<(Priority, String)>,
    background: VecDeque<String>,
    /// Lines sent while background waited for its turn.
    passed: u32,
}

impl Waiting {
    fn add(&mut self, (prio, line): (Priority, String)) {
        match prio {
            Priority::Urgent => self.urgent.push_back(line),
            Priority::Normal | Priority::Low => self.typed.push_back((prio, line)),
            Priority::Background => self.background.push_back(line),
        }
    }

    /// What goes next, if anything waits.
    fn next(&mut self) -> Option<Priority> {
        while matches!(self.typed.front(), Some((Priority::Low, _)))
            && self.urgent.len() + self.typed.len() + self.background.len() > 1
        {
            self.typed.pop_front();
        }
        let turn = self.passed >= TURN && !self.background.is_empty();
        if !self.urgent.is_empty() {
            Some(Priority::Urgent)
        } else if !self.typed.is_empty() && !turn {
            Some(Priority::Normal)
        } else if !self.background.is_empty() {
            Some(Priority::Background)
        } else {
            None
        }
    }

    /// How far ahead the send clock may run for the line that goes next.
    fn burst(&self) -> Duration {
        if self.typed.is_empty() {
            BURST - RESERVE
        } else {
            BURST
        }
    }

    fn take(&mut self, prio: Priority) -> Option<String> {
        match prio {
            Priority::Urgent => self.urgent.pop_front(),
            Priority::Background => {
                self.passed = 0;
                self.background.pop_front()
            }
            Priority::Normal | Priority::Low => {
                self.passed = if self.background.is_empty() {
                    0
                } else {
                    self.passed + 1
                };
                self.typed.pop_front().map(|(_, line)| line)
            }
        }
    }
}

/// Run the writer on its own task so reading never waits on the throttle.
/// The task ends when every sender is dropped, or with the first write error.
pub fn spawn_writer(mut w: LineWriter) -> (WriteQueue, tokio::task::JoinHandle<io::Result<()>>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(Priority, String)>();
    let task = tokio::spawn(async move {
        let mut waiting = Waiting::default();
        let mut clock = Instant::now();
        let mut open = true;
        loop {
            while open {
                match rx.try_recv() {
                    Ok(item) => waiting.add(item),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => open = false,
                }
            }
            if !open {
                // We are leaving; nobody will read the answers.
                waiting.background.clear();
            }
            let Some(prio) = waiting.next() else {
                match rx.recv().await {
                    Some(item) => waiting.add(item),
                    None => return Ok(()),
                }
                continue;
            };
            let now = Instant::now();
            clock = clock.max(now);
            let wait = (clock - now).saturating_sub(waiting.burst());
            if prio != Priority::Urgent && !wait.is_zero() {
                // Then choose again: something more important may have come.
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    item = rx.recv(), if open => match item {
                        Some(item) => waiting.add(item),
                        None => open = false,
                    },
                }
                continue;
            }
            if let Some(line) = waiting.take(prio) {
                clock += PENALTY;
                w.write_line(&line).await?;
            }
        }
    });
    (tx, task)
}

pub fn split(stream: BoxStream) -> (LineReader, LineWriter) {
    let (r, w) = tokio::io::split(stream);
    (
        LineReader {
            inner: BufReader::new(r),
            buf: Vec::with_capacity(1024),
        },
        LineWriter { inner: w },
    )
}
