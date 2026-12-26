//! Which certificates our own transport accepts, against a TLS server on this
//! machine whose certificate nobody signed and which names another host.

use murk_core::{CertificateError, Endpoint, SocketTransport, Transport};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::client::danger::HandshakeSignatureValid;
use tokio_rustls::rustls::crypto::{self, CryptoProvider, ring};
use tokio_rustls::rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use tokio_rustls::rustls::sign::{CertifiedKey, SingleCertAndKey};
use tokio_rustls::rustls::{
    self, DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme,
};

const SERVER: &[u8] = include_bytes!("data/server.pem");
const CLIENT: &[u8] = include_bytes!("data/client.pem");
const CLIENT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/client.pem");
/// As `openssl x509 -fingerprint -sha256` gives it for server.pem.
const PIN: &str = "EF:C6:D5:16:A8:8B:0B:61:AA:84:CF:35:FC:BE:6C:FD:CC:08:98:D3:A6:DD:60:17:70:27:D9:07:0B:13:5D:55";

fn plain(pin: &str) -> String {
    pin.replace(':', "").to_lowercase()
}

/// Asks for a client certificate and takes any, or none.
#[derive(Debug)]
struct AnyClient(CryptoProvider);

impl ClientCertVerifier for AnyClient {
    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        crypto::verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

struct Server {
    port: u16,
    /// The certificate each client showed.
    clients: mpsc::UnboundedReceiver<Option<CertificateDer<'static>>>,
}

/// Shows the certificate of server.pem, and signs with the key found in `key`.
async fn serve(key: &[u8]) -> Server {
    let provider = ring::default_provider();
    let cert = CertificateDer::from_pem_slice(SERVER).unwrap();
    let key = PrivateKeyDer::from_pem_slice(key).unwrap();
    let key = ring::sign::any_supported_type(&key).unwrap();
    let shown = SingleCertAndKey::from(CertifiedKey::new(vec![cert], key));
    let config = ServerConfig::builder_with_provider(Arc::new(provider.clone()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(Arc::new(AnyClient(provider)))
        .with_cert_resolver(Arc::new(shown));
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, clients) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let Ok(mut tls) = acceptor.accept(tcp).await else {
                continue;
            };
            let certs = tls.get_ref().1.peer_certificates();
            let _ = tell.send(certs.map(|c| c[0].clone().into_owned()));
            let _ = tls.write_all(b"hello").await;
            let _ = tls.shutdown().await;
        }
    });
    Server { port, clients }
}

fn endpoint(port: u16, pin: Option<&str>) -> Endpoint {
    Endpoint {
        network: "Test".into(),
        host: "127.0.0.1".into(),
        port,
        tls: true,
        tls_insecure: false,
        pin: pin.map(str::to_string),
        client_cert: None,
    }
}

/// What the server says over a connection to this endpoint.
async fn hear(to: Endpoint) -> io::Result<String> {
    let mut stream = SocketTransport.connect(to).await?;
    let mut buf = [0; 5];
    stream.read_exact(&mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn problem(e: &io::Error) -> Option<&CertificateError> {
    e.get_ref()?.downcast_ref()
}

#[tokio::test]
async fn an_untrusted_certificate_is_reported_with_its_fingerprint() {
    let s = serve(SERVER).await;
    let e = hear(endpoint(s.port, None)).await.unwrap_err();
    let p = problem(&e).expect("a certificate error");
    assert_eq!(p.fingerprint, Some(plain(PIN)));
    assert_eq!(p.pinned, None);
    // The fingerprint reported is one that can be pinned.
    let pin = p.fingerprint.clone();
    assert_eq!(
        hear(endpoint(s.port, pin.as_deref())).await.unwrap(),
        "hello"
    );
}

#[tokio::test]
async fn a_pin_may_be_written_with_colons_and_capitals() {
    let s = serve(SERVER).await;
    assert_eq!(hear(endpoint(s.port, Some(PIN))).await.unwrap(), "hello");
}

#[tokio::test]
async fn a_pin_refuses_other_certificates_even_when_any_would_do() {
    let s = serve(SERVER).await;
    let mut to = endpoint(s.port, None);
    to.tls_insecure = true;
    assert_eq!(hear(to.clone()).await.unwrap(), "hello");
    to.pin = Some("AB".repeat(32));
    let e = hear(to).await.unwrap_err();
    let p = problem(&e).expect("a certificate error");
    assert_eq!(p.fingerprint, Some(plain(PIN)));
    assert_eq!(p.pinned, Some("ab".repeat(32)));
}

#[tokio::test]
async fn the_pinned_certificate_is_no_use_without_its_key() {
    let s = serve(CLIENT).await;
    let e = hear(endpoint(s.port, Some(PIN))).await.unwrap_err();
    assert_eq!(problem(&e), None, "the certificate itself is the right one");
    assert!(e.to_string().contains("BadSignature"), "{e}");
}

#[tokio::test]
async fn the_client_certificate_is_presented() {
    let mut s = serve(SERVER).await;
    let mut to = endpoint(s.port, Some(PIN));
    hear(to.clone()).await.unwrap();
    assert_eq!(s.clients.recv().await.unwrap(), None);
    to.client_cert = Some(CLIENT_PATH.into());
    hear(to).await.unwrap();
    let want = CertificateDer::from_pem_slice(CLIENT).unwrap();
    assert_eq!(s.clients.recv().await.unwrap(), Some(want));
}

#[tokio::test]
async fn an_unusable_client_certificate_says_so() {
    let s = serve(SERVER).await;
    let dir = std::env::temp_dir().join(format!("murk-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
    let (client, server) = (text(CLIENT), text(SERVER));
    let key_at = |s: &str| {
        let key = s
            .lines()
            .find(|l| l.starts_with("-----BEGIN") && l.contains("KEY"));
        s.find(key.unwrap()).unwrap()
    };
    let cert_at = |s: &str| s.find("-----BEGIN CERTIFICATE").unwrap();
    let part = |s: &str, from: usize| {
        let len = s[from..].find("-----END").unwrap();
        let end = from
            + len
            + s[from + len..]
                .find('\n')
                .map_or(s.len() - from - len, |n| n + 1);
        s[from..end].to_string()
    };
    let cert = part(&client, cert_at(&client));
    let locked =
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMAA=\n-----END ENCRYPTED PRIVATE KEY-----\n";
    for (name, content, why) in [
        ("missing", None, "no such file"),
        (
            "text",
            Some("hello".to_string()),
            "no certificate in the file",
        ),
        ("bare", Some(cert.clone()), "no private key"),
        (
            "locked",
            Some(format!("{cert}{locked}")),
            "locked with a password",
        ),
        (
            "mixed",
            Some(cert + &part(&server, key_at(&server))),
            "another certificate",
        ),
        ("mine.p12", Some("0\u{1}".into()), "openssl pkcs12"),
    ] {
        let path = dir.join(name);
        if let Some(c) = content {
            std::fs::write(&path, c).unwrap();
        }
        let path = path.to_str().unwrap();
        let mut to = endpoint(s.port, Some(PIN));
        to.client_cert = Some(path.into());
        let text = hear(to).await.unwrap_err().to_string();
        let want = format!("The client certificate {path} cannot be used: ");
        assert!(text.starts_with(&want) && text.contains(why), "{text}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
