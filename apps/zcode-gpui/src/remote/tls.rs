//! TLS for the phone link (REMOTE_CONTROL.md, Transport and pairing): both
//! ends have a self-signed certificate created once and kept in their data
//! dir. The phone accepts only the desktop certificate whose SHA-256 came
//! from the pairing link; the desktop requires a client certificate and pins
//! its SHA-256 at pairing (checked by the listener after the handshake).

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

/// Name in the certificate and the SNI the phone sends. Only the pinned
/// fingerprint is checked, so it never has to match an address.
pub(crate) const SERVER_NAME: &str = "zcode-gpui.local";
/// Name in the phone's client certificate; never checked, only pinned.
const CLIENT_NAME: &str = "zcode-gpui-phone.local";

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub(crate) fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A self-signed certificate and its PKCS#8 key.
pub(crate) struct TlsIdentity {
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
    pub fingerprint: String,
}

impl TlsIdentity {
    /// The desktop's server identity in `dir`, created on first use.
    pub(crate) fn desktop(dir: &Path) -> Result<Self, String> {
        Self::load_or_create(
            dir,
            "phone-remote-cert.der",
            "phone-remote-key.der",
            SERVER_NAME,
        )
    }

    /// The phone's client identity in `dir`, created on first use.
    pub(crate) fn phone(dir: &Path) -> Result<Self, String> {
        Self::load_or_create(
            dir,
            "phone-client-cert.der",
            "phone-client-key.der",
            CLIENT_NAME,
        )
    }

    /// A pair that is missing, unreadable or mismatched (e.g. a crash
    /// between the two writes) is replaced as a whole.
    fn load_or_create(dir: &Path, cert: &str, key: &str, name: &str) -> Result<Self, String> {
        let cert_path = dir.join(cert);
        let key_path = dir.join(key);
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            let identity = Self::from_der(cert, key);
            if identity.keys_match() {
                return Ok(identity);
            }
        }
        let generated = rcgen::generate_simple_self_signed(vec![name.to_string()])
            .map_err(|e| format!("certificate generation failed: {e}"))?;
        let cert = generated.cert.der().to_vec();
        let key = generated.signing_key.serialize_der();
        crate::remote::write_file_atomic(&key_path, &key, true)?;
        crate::remote::write_file_atomic(&cert_path, &cert, false)?;
        Ok(Self::from_der(cert, key))
    }

    /// The key parses and its public key is the certificate's.
    fn keys_match(&self) -> bool {
        rustls::sign::CertifiedKey::from_der(
            vec![self.cert.clone()],
            self.private_key(),
            &provider(),
        )
        .and_then(|certified| certified.keys_match())
        .is_ok()
    }

    fn from_der(cert: Vec<u8>, key: Vec<u8>) -> Self {
        let fingerprint = fingerprint(&cert);
        Self {
            cert: CertificateDer::from(cert),
            key,
            fingerprint,
        }
    }

    fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }

    /// Server config that requires a client certificate on every socket.
    /// No session resumption: every socket runs a full handshake, so every
    /// socket proves possession of the pinned client key afresh.
    pub(crate) fn server_config(&self) -> Result<Arc<rustls::ServerConfig>, String> {
        let provider = provider();
        let verifier = Arc::new(AnyClientCert {
            provider: provider.clone(),
        });
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| e.to_string())?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![self.cert.clone()], self.private_key())
            .map_err(|e| e.to_string())?;
        config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        Ok(Arc::new(config))
    }
}

/// Requires a client certificate and accepts any end-entity one. rustls
/// still checks the TLS 1.3 CertificateVerify signature, which proves the
/// phone holds the key; whether the certificate is the paired one is the
/// listener's pin check on `peer_certificates()` after the handshake.
#[derive(Debug)]
struct AnyClientCert {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyClientCert {
    fn client_auth_mandatory(&self) -> bool {
        true
    }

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

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // The server config offers TLS 1.3 only.
        Err(rustls::Error::General("TLS 1.2 is not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedFingerprint {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedFingerprint {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = fingerprint(end_entity);
        if crate::remote::pairing::constant_time_eq(actual.as_bytes(), self.fingerprint.as_bytes())
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "desktop certificate does not match the paired fingerprint".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // The client config offers TLS 1.3 only.
        Err(rustls::Error::General("TLS 1.2 is not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The phone's config: pins the desktop by `fingerprint` and presents the
/// phone's client certificate (`None` only in tests of an old phone).
pub(crate) fn client_config(
    fingerprint: &str,
    identity: Option<&TlsIdentity>,
) -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = provider();
    let verifier = Arc::new(PinnedFingerprint {
        fingerprint: fingerprint.to_ascii_lowercase(),
        provider: provider.clone(),
    });
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let config = match identity {
        Some(identity) => builder
            .with_client_auth_cert(vec![identity.cert.clone()], identity.private_key())
            .map_err(|e| e.to_string())?,
        None => builder.with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

pub(crate) fn server_name() -> ServerName<'static> {
    ServerName::try_from(SERVER_NAME).expect("static server name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatched_certificate_and_key_are_replaced_together() {
        let dir = std::env::temp_dir().join(format!("zcode-tls-{}", uuid::Uuid::now_v7()));
        let desktop = TlsIdentity::desktop(&dir).unwrap();
        let phone = TlsIdentity::phone(&dir).unwrap();
        assert!(desktop.keys_match() && phone.keys_match());
        assert_eq!(
            TlsIdentity::phone(&dir).unwrap().fingerprint,
            phone.fingerprint
        );
        // The desktop's certificate next to the phone's key.
        std::fs::write(dir.join("phone-client-cert.der"), desktop.cert.as_ref()).unwrap();
        let replaced = TlsIdentity::phone(&dir).unwrap();
        assert!(replaced.keys_match());
        assert_ne!(replaced.fingerprint, desktop.fingerprint);
        assert_ne!(replaced.fingerprint, phone.fingerprint);
        let _ = std::fs::remove_dir_all(dir);
    }
}
