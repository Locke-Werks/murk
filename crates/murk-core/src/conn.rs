//! Transport: TCP or TLS, line framing, and outgoing flood control.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::time::Instant;

#[cfg(feature = "sockets")]
pub use sockets::SocketTransport;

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
    /// SHA-256 of the server's certificate (DER), as 64 lowercase hex digits. When
    /// set, that certificate is accepted whoever signed it, and no other one is.
    pub pin: Option<String>,
    /// Name of the client certificate to present, as the caller knows it.
    pub client_cert: Option<String>,
}

/// Why a server's certificate was not accepted. A transport returns it inside the
/// `io::Error` (`io::Error::other`), so that a person can be asked about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.message())]
pub struct CertificateError {
    /// SHA-256 of the certificate the server showed, as in `Endpoint::pin`.
    pub fingerprint: Option<String>,
    /// The fingerprint that was expected.
    pub pinned: Option<String>,
    /// What is wrong with it.
    pub reason: String,
}

impl CertificateError {
    fn message(&self) -> String {
        match self.pinned {
            Some(_) => format!("The server's certificate has changed: {}", self.reason),
            None => format!("The server's certificate is not trusted: {}", self.reason),
        }
    }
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

#[cfg(feature = "sockets")]
mod sockets {
    use super::{CertificateError, Connecting, Endpoint, Transport};
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
    use std::io;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpStream;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::rustls::client::WebPkiServerVerifier;
    use tokio_rustls::rustls::client::danger::{
        HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
    };
    use tokio_rustls::rustls::crypto::{self, CryptoProvider, ring};
    use tokio_rustls::rustls::{
        self, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
        SupportedCipherSuite,
    };

    /// TCP sockets of our own and rustls, trusting the system's root certificates.
    /// `Endpoint::client_cert` is the path of a PEM file with a certificate and its
    /// key.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct SocketTransport;

    impl Transport for SocketTransport {
        fn connect(&self, to: Endpoint) -> Connecting {
            Box::pin(async move {
                let tcp = TcpStream::connect((to.host.as_str(), to.port)).await?;
                tcp.set_nodelay(true)?;
                if !to.tls {
                    return Ok(Box::new(tcp) as super::BoxStream);
                }
                let refused = Arc::default();
                let config = tls_config(&to, Arc::clone(&refused))?;
                let name = ServerName::try_from(to.host)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                match TlsConnector::from(Arc::new(config))
                    .connect(name, tcp)
                    .await
                {
                    Ok(stream) => Ok(Box::new(stream) as super::BoxStream),
                    Err(e) => Err(match refused.lock().unwrap().take() {
                        Some(problem) => io::Error::other(problem),
                        None => e,
                    }),
                }
            })
        }
    }

    /// Where the verifier leaves what it found, as rustls passes on only its own errors.
    type Refused = Arc<Mutex<Option<CertificateError>>>;

    fn tls_config(to: &Endpoint, refused: Refused) -> io::Result<ClientConfig> {
        let provider = Arc::new(ring::default_provider());
        let accept = if let Some(pin) = &to.pin {
            Accept::Pinned(normal_pin(pin))
        } else if to.tls_insecure {
            Accept::Any
        } else {
            let mut roots = RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
            // Fails only without any roots, and then nothing is trusted.
            let verifier =
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                    .build();
            Accept::Trusted(verifier.ok())
        };
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier {
                accept,
                provider,
                refused,
            }));
        let Some(path) = &to.client_cert else {
            return Ok(builder.with_no_client_auth());
        };
        let unusable = |kind, why: String| {
            io::Error::new(
                kind,
                format!("The client certificate {path} cannot be used: {why}"),
            )
        };
        let invalid = |why: String| unusable(io::ErrorKind::InvalidData, why);
        let pem = std::fs::read(path).map_err(|e| unusable(e.kind(), e.to_string()))?;
        let chain = CertificateDer::pem_slice_iter(&pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| invalid(e.to_string()))?;
        if chain.is_empty() {
            return Err(invalid("there is no certificate in the file".into()));
        }
        let key = PrivateKeyDer::from_pem_slice(&pem)
            .map_err(|e| invalid(format!("no private key could be read from the file: {e}")))?;
        builder
            .with_client_auth_cert(chain, key)
            .map_err(|e| invalid(e.to_string()))
    }

    /// Fingerprints are often written in capitals with colons between the bytes.
    fn normal_pin(pin: &str) -> String {
        pin.chars()
            .filter(|c| *c != ':' && !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    }

    fn fingerprint(cert: &CertificateDer<'_>) -> String {
        let SupportedCipherSuite::Tls13(suite) = ring::cipher_suite::TLS13_AES_128_GCM_SHA256
        else {
            unreachable!("a TLS 1.3 suite")
        };
        let hash = suite.common.hash_provider.hash(cert);
        hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    #[derive(Debug)]
    enum Accept {
        /// Only the certificate with this fingerprint, whatever else is wrong with it.
        Pinned(String),
        Any,
        /// What the system trusts, which is nothing if it has no roots.
        Trusted(Option<Arc<WebPkiServerVerifier>>),
    }

    #[derive(Debug)]
    struct Verifier {
        accept: Accept,
        provider: Arc<CryptoProvider>,
        refused: Refused,
    }

    impl Verifier {
        fn refuse(&self, cert: &CertificateDer<'_>, pinned: Option<String>, reason: String) {
            *self.refused.lock().unwrap() = Some(CertificateError {
                fingerprint: Some(fingerprint(cert)),
                pinned,
                reason,
            });
        }
    }

    impl ServerCertVerifier for Verifier {
        fn verify_server_cert(
            &self,
            cert: &CertificateDer<'_>,
            intermediates: &[CertificateDer<'_>],
            name: &ServerName<'_>,
            ocsp: &[u8],
            now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            let unknown = rustls::Error::from(rustls::CertificateError::UnknownIssuer);
            match &self.accept {
                Accept::Any => Ok(ServerCertVerified::assertion()),
                Accept::Pinned(pin) if fingerprint(cert) == *pin => {
                    Ok(ServerCertVerified::assertion())
                }
                Accept::Pinned(pin) => {
                    let reason = "it is not the one that was accepted before".into();
                    self.refuse(cert, Some(pin.clone()), reason);
                    Err(rustls::CertificateError::ApplicationVerificationFailure.into())
                }
                Accept::Trusted(system) => {
                    let verdict = match system {
                        Some(v) => v.verify_server_cert(cert, intermediates, name, ocsp, now),
                        None => Err(unknown.clone()),
                    };
                    verdict.inspect_err(|e| {
                        let reason = if *e == unknown {
                            "it is not signed by anyone this system trusts".into()
                        } else if let rustls::Error::InvalidCertificate(why) = e {
                            why.to_string()
                        } else {
                            e.to_string()
                        };
                        self.refuse(cert, None, reason);
                    })
                }
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            let algorithms = &self.provider.signature_verification_algorithms;
            crypto::verify_tls12_signature(message, cert, dss, algorithms)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            let algorithms = &self.provider.signature_verification_algorithms;
            crypto::verify_tls13_signature(message, cert, dss, algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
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
    Urgent,
    /// What the person wants sent.
    Normal,
    /// What the session sends by itself, in its place among the normal lines.
    /// Dropped when the connection is closed on purpose.
    Own,
    /// Dropped when anything else is waiting: typing notifications.
    Low,
    /// What Murk asks or answers on its own, such as history. It waits for what the
    /// person sends, and is dropped when the connection is closed on purpose.
    Background,
    /// The QUIT. The lines of the person still go out before it, at their pace, but
    /// only until this time.
    Last(Instant),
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
            _ if to.command == "001" => Priority::own(m),
            "CHATHISTORY" | "NOTICE" => Priority::Background,
            _ => Priority::own(m),
        }
    }

    pub fn own(m: &murk_proto::Message) -> Priority {
        match Priority::of(m) {
            Priority::Normal => Priority::Own,
            other => other,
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

pub struct Item {
    pub prio: Priority,
    pub line: String,
    /// To be told in `Wrote` what became of it.
    pub key: Option<u64>,
}

/// What became of a line with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrote {
    /// From here on, part of it may have reached the server.
    Begun(u64),
    Done(u64),
}

pub type WriteQueue = tokio::sync::mpsc::UnboundedSender<Item>;

/// Lines waiting to be written, each kind in the order it came.
#[derive(Default)]
struct Waiting {
    urgent: VecDeque<Item>,
    /// Normal, own and low ones.
    typed: VecDeque<Item>,
    background: VecDeque<Item>,
    last: Option<(Item, Instant)>,
    /// Lines sent while background waited for its turn.
    passed: u32,
}

impl Waiting {
    fn add(&mut self, item: Item) {
        match item.prio {
            Priority::Urgent => self.urgent.push_back(item),
            Priority::Normal | Priority::Own | Priority::Low => self.typed.push_back(item),
            Priority::Background => self.background.push_back(item),
            Priority::Last(by) => {
                // We are leaving; nobody will read the answers.
                self.background.clear();
                self.typed.retain(|i| i.prio == Priority::Normal);
                self.last = Some((item, by));
            }
        }
    }

    /// The last line, if it is time for it.
    fn take_last(&mut self) -> Option<Item> {
        let (_, by) = self.last.as_ref()?;
        let nothing_else = self.typed.is_empty() && self.urgent.is_empty();
        if nothing_else || Instant::now() >= *by {
            return self.last.take().map(|(item, _)| item);
        }
        None
    }

    /// What goes next, if anything waits.
    fn next(&mut self) -> Option<Priority> {
        while self.typed.front().is_some_and(|i| i.prio == Priority::Low)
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

    fn take(&mut self, prio: Priority) -> Option<Item> {
        match prio {
            Priority::Urgent => self.urgent.pop_front(),
            Priority::Background => {
                self.passed = 0;
                self.background.pop_front()
            }
            Priority::Last(_) => None,
            Priority::Normal | Priority::Own | Priority::Low => {
                self.passed = if self.background.is_empty() {
                    0
                } else {
                    self.passed + 1
                };
                self.typed.pop_front()
            }
        }
    }
}

/// Run the writer on its own task so reading never waits on the throttle.
/// The task ends with the last line, when every sender is dropped, or with the first
/// write error.
pub fn spawn_writer(
    mut w: LineWriter,
) -> (
    WriteQueue,
    UnboundedReceiver<Wrote>,
    tokio::task::JoinHandle<io::Result<()>>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Item>();
    let (told, wrote) = tokio::sync::mpsc::unbounded_channel();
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
            if let Some(item) = waiting.take_last() {
                return w.write_line(&item.line).await;
            }
            if !open {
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
            let mut wait = (clock - now).saturating_sub(waiting.burst());
            if prio != Priority::Urgent && !wait.is_zero() {
                if let Some((_, by)) = &waiting.last {
                    wait = wait.min(by.saturating_duration_since(now));
                }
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
            if let Some(item) = waiting.take(prio) {
                clock += PENALTY;
                if let Some(key) = item.key {
                    let _ = told.send(Wrote::Begun(key));
                }
                w.write_line(&item.line).await?;
                if let Some(key) = item.key {
                    let _ = told.send(Wrote::Done(key));
                }
            }
        }
    });
    (tx, wrote, task)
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
