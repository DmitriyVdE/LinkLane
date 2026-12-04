//! What linked devices send each other, and the TLS around it.
//!
//! Both sides present their self-signed certificate (mutual TLS 1.3). The TLS
//! layer only checks that each side owns the key of the certificate it shows;
//! which certificates are trusted is decided after the handshake, by device
//! id: linked devices for links, any device while linking (the code check in
//! `pairing` protects that).

use std::io;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::identity::{device_id, Identity};

/// Protocol version, sent in `hello`. 2: both sides say hello.
pub const VERSION: u32 = 2;

/// Largest message sent or accepted, so a bad peer can't make us allocate
/// much.
pub const MAX_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Msg {
    /// First message from each side.
    Hello { v: u32, name: String },
    /// Open this link in your picker.
    OpenLink { url: String },
    /// The sender no longer links with you.
    Unlink,
    /// Answer to `open_link` from a device this one isn't linked with (any
    /// more). Sent over the pinned connection, so the sender can drop it.
    NotLinked,
    Ok,
    Error { message: String },
    /// Linking, see `pairing`.
    PairStart,
    PairCodeShown,
    PairSpake { msg: String },
    PairConfirm { mac: String },
}

/// An error message the other device sent, passed on to the user as is.
#[derive(Debug)]
pub struct PeerSaid(pub String);

impl std::fmt::Display for PeerSaid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PeerSaid {}

pub async fn send<S: AsyncWrite + Unpin>(stream: &mut S, msg: &Msg) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    if body.len() > MAX_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too large"));
    }
    stream.write_all(&(body.len() as u32).to_be_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

pub async fn recv<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Msg> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// `ring` rather than rustls' default aws-lc-rs: that one needs CMake and NASM
// to build on Windows. Post-quantum key exchange (aws-lc-rs only) isn't needed
// between two devices on the same network.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn server_config(me: &Identity) -> Result<Arc<rustls::ServerConfig>, rustls::Error> {
    let provider = provider();
    let config = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyDevice(provider)))
        .with_single_cert(vec![me.cert.clone()], me.key.clone_key())?;
    Ok(Arc::new(config))
}

pub fn client_config(me: &Identity) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let provider = provider();
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyDevice(provider)))
        .with_client_auth_cert(vec![me.cert.clone()], me.key.clone_key())?;
    Ok(Arc::new(config))
}

/// The name the client asks for. Certificates are checked by id, not name.
pub fn server_name() -> ServerName<'static> {
    ServerName::try_from("linklane").expect("valid name")
}

/// The device id of the other side of a finished handshake.
pub fn peer_id(certs: Option<&[CertificateDer<'_>]>) -> Option<String> {
    certs.and_then(|c| c.first()).map(|c| device_id(c))
}

/// Accepts any certificate whose key signed the handshake. Trust is decided
/// by device id afterwards.
#[derive(Debug)]
struct AnyDevice(Arc<CryptoProvider>);

impl AnyDevice {
    fn tls12(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn tls13(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

impl ServerCertVerifier for AnyDevice {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for AnyDevice {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trips_messages() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let msg = Msg::OpenLink { url: "https://example.com/?a=1".into() };
        send(&mut a, &msg).await.unwrap();
        assert_eq!(recv(&mut b).await.unwrap(), msg);
    }

    #[tokio::test]
    async fn refuses_a_huge_message() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&(10_000_000u32).to_be_bytes()).await.unwrap();
        // `a` stays open: without the limit, `recv` would wait for the body
        // instead of failing, and the timeout catches that.
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), recv(&mut b)).await;
        let err = result.expect("refused at once").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        drop(a);
    }

    #[tokio::test]
    async fn doesnt_send_a_huge_message() {
        let (mut a, _b) = tokio::io::duplex(1024);
        let msg = Msg::OpenLink { url: format!("https://example.com/{}", "a".repeat(MAX_LEN)) };
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), send(&mut a, &msg)).await;
        let err = result.expect("refused at once").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
