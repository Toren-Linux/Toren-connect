//! Encryption. Every device has a certificate it made itself, so there is no
//! authority to ask: a paired device must show exactly the certificate it was
//! paired with, and any other device is only allowed to ask to pair.

use crate::identity::Me;
use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

#[derive(Debug)]
struct Check {
    provider: Arc<CryptoProvider>,
    expected: Option<Vec<u8>>,
}

impl Check {
    fn cert(&self, cert: &CertificateDer<'_>) -> Result<(), Error> {
        match &self.expected {
            Some(e) if e != cert.as_ref() => Err(Error::General("the device's key is not the one it was paired with".into())),
            _ => Ok(()),
        }
    }
}

// The signature checks below are the proof that the other side owns the key in
// its certificate. Without them, showing a copied certificate would be enough.
impl ServerCertVerifier for Check {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        self.cert(cert).map(|()| ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for Check {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
        self.cert(cert).map(|()| ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        ServerCertVerifier::verify_tls12_signature(self, m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        ServerCertVerifier::verify_tls13_signature(self, m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ServerCertVerifier::supported_verify_schemes(self)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    Client,
    Server,
}

/// Encrypt a connection. `expected` is the certificate the device must show.
/// Returns the certificate it did show.
pub async fn secure<S: AsyncRead + AsyncWrite + Unpin>(me: &Me, tcp: S, role: Role, expected: Option<Vec<u8>>) -> Result<(TlsStream<S>, Vec<u8>)> {
    // Deprecated only for having no post-quantum keys. The phone app has none
    // either, and the other provider needs a C toolchain and much more space.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let check = Arc::new(Check { provider: provider.clone(), expected });
    let chain = vec![CertificateDer::from(me.cert.clone())];
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(me.key.clone()));
    // no resumption: each connection proves the key again
    let stream: TlsStream<S> = match role {
        Role::Client => {
            let mut c = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .dangerous()
                .with_custom_certificate_verifier(check)
                .with_client_auth_cert(chain, key)?;
            c.enable_sni = false;
            c.resumption = rustls::client::Resumption::disabled();
            TlsConnector::from(Arc::new(c)).connect(ServerName::try_from("device.invalid")?, tcp).await?.into()
        }
        Role::Server => {
            let mut c = rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .with_client_cert_verifier(check)
                .with_single_cert(chain, key)?;
            c.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
            c.send_tls13_tickets = 0;
            TlsAcceptor::from(Arc::new(c)).accept(tcp).await?.into()
        }
    };
    let cert = stream.get_ref().1.peer_certificates().and_then(|c| c.first()).context("the device showed no certificate")?.to_vec();
    Ok((stream, cert))
}
