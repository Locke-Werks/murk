//! The certificate we show a server, read from a PEM file that also has its key.

use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::io;
use tokio_rustls::rustls::client::WantsClientCert;
use tokio_rustls::rustls::{self, ClientConfig, ConfigBuilder};

/// Finish `builder` with the certificate in the file at `path`.
pub(crate) fn with_file(
    builder: ConfigBuilder<ClientConfig, WantsClientCert>,
    path: &str,
) -> io::Result<ClientConfig> {
    let unusable = |kind, why: &str| {
        let text = format!("The client certificate {path} cannot be used: {why}");
        io::Error::new(kind, text)
    };
    let invalid = |why: &str| unusable(io::ErrorKind::InvalidData, why);
    let file = std::fs::read(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => unusable(e.kind(), "there is no such file"),
        io::ErrorKind::PermissionDenied => unusable(e.kind(), "Murk is not allowed to read it"),
        _ => unusable(e.kind(), &e.to_string()),
    })?;
    // A PKCS#12 file starts as every DER sequence does.
    if file.first() == Some(&0x30) {
        return Err(invalid(
            "it is not a PEM file. If it ends in .p12 or .pfx, convert it with: \
             openssl pkcs12 -in FILE -out murk.pem -nodes",
        ));
    }
    let chain = CertificateDer::pem_slice_iter(&file)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| invalid(&format!("the file is damaged ({e})")))?;
    if chain.is_empty() {
        return Err(invalid("there is no certificate in the file"));
    }
    let locked = file.windows(9).any(|w| w == b"ENCRYPTED");
    let key = PrivateKeyDer::from_pem_slice(&file).map_err(|_| {
        invalid(if locked {
            "its key is locked with a password. Unlock it with: \
             openssl pkey -in FILE -out key.pem, and put that key into the file"
        } else {
            "there is no private key in the file. Put the key behind the certificate"
        })
    })?;
    builder
        .with_client_auth_cert(chain, key)
        .map_err(|e| match e {
            rustls::Error::InconsistentKeys(_) => {
                invalid("the key in the file belongs to another certificate")
            }
            e => invalid(&e.to_string()),
        })
}
