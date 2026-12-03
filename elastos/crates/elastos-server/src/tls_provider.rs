//! Process-wide rustls cryptography for the Runtime.
//!
//! [`install_process_provider`] installs the aws-lc-rs provider once.
//! `ELASTOS_TLS_PQ=off` selects classical key exchange only, in this order:
//! X25519, then SECP256R1. Any other value, and an unset variable, keeps the
//! aws-lc-rs default: X25519MLKEM768 first, then X25519. The variable is read
//! once, on the first provider selection or install.
//!
//! A second install call does nothing when the provider already in place is
//! that selection. A different provider, including ring, is an error, so the
//! process cannot keep using ring by ignoring a failed install.
//!
//! [`process_provider`] returns that same chosen provider as an `Arc` so iroh
//! endpoints receive it explicitly via `Endpoint::builder(...).crypto_provider`.
//! That keeps QUIC P2P, relay client, and DNS-over-TLS/HTTPS on the same
//! aws-lc-rs selection even when transitive crates enable iroh's `tls-ring`
//! feature.

use std::sync::{Arc, OnceLock};

use rustls::crypto::aws_lc_rs::kx_group;
use rustls::crypto::CryptoProvider;
use rustls::{CipherSuite, NamedGroup};

/// The process already has a rustls provider other than the ElastOS one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderInstallError;

impl std::fmt::Display for ProviderInstallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("installed rustls provider is not the ElastOS aws-lc-rs provider")
    }
}

impl std::error::Error for ProviderInstallError {}

/// `ELASTOS_TLS_PQ=off` is classical. Every other value, and unset, is hybrid.
fn hybrid_kx_enabled(value: Option<&str>) -> bool {
    value != Some("off")
}

/// aws-lc-rs provider for this selection.
///
/// Hybrid is [`rustls::crypto::aws_lc_rs::default_provider`], which puts
/// X25519MLKEM768 first when `prefer-post-quantum` is enabled. Classical
/// replaces the key-exchange groups and keeps the rest of that provider.
fn provider_for(hybrid: bool) -> CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if !hybrid {
        provider.kx_groups = vec![kx_group::X25519, kx_group::SECP256R1];
    }
    provider
}

fn selected_provider(value: Option<&str>) -> Arc<CryptoProvider> {
    Arc::new(provider_for(hybrid_kx_enabled(value)))
}

fn init_process_provider() -> Arc<CryptoProvider> {
    selected_provider(std::env::var("ELASTOS_TLS_PQ").ok().as_deref())
}

/// Returns the ElastOS aws-lc-rs provider chosen for this process.
///
/// `ELASTOS_TLS_PQ` is read once on the first call, so the process-wide
/// rustls default and every iroh endpoint share the same selection.
pub fn process_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(init_process_provider))
}

/// Installs the ElastOS aws-lc-rs provider once for this process.
pub fn install_process_provider() -> Result<(), ProviderInstallError> {
    static INSTALLED: OnceLock<Result<(), ProviderInstallError>> = OnceLock::new();
    *INSTALLED.get_or_init(install_once)
}

fn install_once() -> Result<(), ProviderInstallError> {
    let provider = process_provider();
    if let Some(existing) = CryptoProvider::get_default() {
        return accept_installed(existing, provider.as_ref());
    }
    match provider.as_ref().clone().install_default() {
        Ok(()) => Ok(()),
        Err(existing) => accept_installed(existing.as_ref(), provider.as_ref()),
    }
}

fn accept_installed(
    installed: &CryptoProvider,
    wanted: &CryptoProvider,
) -> Result<(), ProviderInstallError> {
    if same_provider(installed, wanted) {
        Ok(())
    } else {
        Err(ProviderInstallError)
    }
}

fn same_provider(installed: &CryptoProvider, wanted: &CryptoProvider) -> bool {
    kx_names(installed) == kx_names(wanted)
        && cipher_names(installed) == cipher_names(wanted)
        && std::ptr::eq(installed.secure_random, wanted.secure_random)
}

fn kx_names(provider: &CryptoProvider) -> Vec<NamedGroup> {
    provider
        .kx_groups
        .iter()
        .map(|group| group.name())
        .collect()
}

fn cipher_names(provider: &CryptoProvider) -> Vec<CipherSuite> {
    provider
        .cipher_suites
        .iter()
        .map(|suite| suite.suite())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::Arc;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
    use rustls::pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime,
    };
    use rustls::{
        ClientConfig, ClientConnection, DigitallySignedStruct, NamedGroup, ServerConfig,
        ServerConnection,
    };

    use super::{
        accept_installed, hybrid_kx_enabled, install_process_provider, kx_names, process_provider,
        provider_for, same_provider, selected_provider,
    };

    fn is_ml_kem(group: NamedGroup) -> bool {
        matches!(
            group,
            NamedGroup::MLKEM512
                | NamedGroup::MLKEM768
                | NamedGroup::MLKEM1024
                | NamedGroup::secp256r1MLKEM768
                | NamedGroup::X25519MLKEM768
        )
    }

    #[test]
    fn kill_switch_is_only_the_exact_string_off() {
        assert!(hybrid_kx_enabled(None));
        assert!(hybrid_kx_enabled(Some("")));
        assert!(hybrid_kx_enabled(Some("on")));
        assert!(hybrid_kx_enabled(Some("OFF")));
        assert!(hybrid_kx_enabled(Some("0")));
        assert!(!hybrid_kx_enabled(Some("off")));
    }

    #[test]
    fn hybrid_provider_leads_with_x25519mlkem768() {
        let names = kx_names(&provider_for(true));
        assert_eq!(names[0], NamedGroup::X25519MLKEM768);
        assert_eq!(names[1], NamedGroup::X25519);
    }

    #[test]
    fn classical_provider_has_no_ml_kem_group() {
        let provider = provider_for(false);
        let names = kx_names(&provider);
        assert_eq!(names, vec![NamedGroup::X25519, NamedGroup::secp256r1]);
        assert!(names.iter().all(|group| !is_ml_kem(*group)));
    }

    #[test]
    fn ring_provider_is_not_ours() {
        let ring = rustls::crypto::ring::default_provider();
        assert!(!same_provider(&ring, &provider_for(true)));
        assert!(!same_provider(&ring, &provider_for(false)));
        assert!(accept_installed(&ring, &provider_for(true)).is_err());
    }

    #[test]
    fn install_is_idempotent_and_leads_with_x25519mlkem768() {
        let first = std::thread::spawn(install_process_provider);
        let second = std::thread::spawn(install_process_provider);
        assert_eq!(first.join().expect("first install thread"), Ok(()));
        assert_eq!(second.join().expect("second install thread"), Ok(()));
        assert_eq!(install_process_provider(), Ok(()));
        let installed = CryptoProvider::get_default().expect("installed provider");
        assert_eq!(installed.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        assert!(same_provider(installed, &provider_for(true)));
    }

    #[test]
    fn iroh_provider_leads_with_x25519mlkem768_and_honors_kill_switch() {
        let ring = rustls::crypto::ring::default_provider();
        let iroh_provider = process_provider();
        let names = kx_names(&iroh_provider);
        assert_eq!(names[0], NamedGroup::X25519MLKEM768);
        assert_eq!(names[1], NamedGroup::X25519);
        assert!(same_provider(&iroh_provider, &provider_for(true)));
        assert!(!same_provider(&iroh_provider, &ring));

        let hybrid = selected_provider(None);
        assert_eq!(kx_names(&hybrid)[0], NamedGroup::X25519MLKEM768);
        let classical = selected_provider(Some("off"));
        let classical_names = kx_names(&classical);
        assert_eq!(
            classical_names,
            vec![NamedGroup::X25519, NamedGroup::secp256r1]
        );
        assert!(classical_names.iter().all(|group| !is_ml_kem(*group)));
        assert!(!same_provider(&classical, &ring));

        let _builder = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .crypto_provider(iroh_provider);
    }

    #[test]
    fn hybrid_handshake_negotiates_x25519mlkem768() {
        let group = handshake(provider_for(true), provider_for(true));
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    }

    #[test]
    fn x25519_client_falls_back_with_hybrid_server() {
        let mut client = provider_for(true);
        client.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        let group = handshake(client, provider_for(true));
        assert_eq!(group, NamedGroup::X25519);
    }

    #[derive(Debug)]
    struct AcceptServerSignature {
        algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
    }

    impl ServerCertVerifier for AcceptServerSignature {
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

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(message, cert, dss, &self.algorithms)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(message, cert, dss, &self.algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.algorithms.supported_schemes()
        }
    }

    fn handshake(client_provider: CryptoProvider, server_provider: CryptoProvider) -> NamedGroup {
        let (certificate, private) = localhost_identity();
        let server_algorithms = server_provider.signature_verification_algorithms;
        let server = ServerConfig::builder_with_provider(Arc::new(server_provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("tls 1.3 server")
            .with_no_client_auth()
            .with_single_cert(vec![certificate], private)
            .expect("server certificate");
        let client = ClientConfig::builder_with_provider(Arc::new(client_provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("tls 1.3 client")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptServerSignature {
                algorithms: server_algorithms,
            }))
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").expect("localhost");
        let mut client = ClientConnection::new(Arc::new(client), name).expect("client connection");
        let mut server = ServerConnection::new(Arc::new(server)).expect("server connection");
        complete_handshake(&mut client, &mut server);
        client
            .writer()
            .write_all(b"ping")
            .expect("queue application data");
        let bytes = drain_client(&mut client);
        push_server(&mut server, &bytes);
        let mut got = [0u8; 4];
        server
            .reader()
            .read_exact(&mut got)
            .expect("read application data");
        assert_eq!(&got, b"ping");
        let client_group = client
            .negotiated_key_exchange_group()
            .expect("client key exchange")
            .name();
        let server_group = server
            .negotiated_key_exchange_group()
            .expect("server key exchange")
            .name();
        assert_eq!(client_group, server_group);
        assert_eq!(
            client.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );
        client_group
    }

    fn localhost_identity() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
        let key = rcgen::KeyPair::generate().expect("localhost key");
        let params = rcgen::CertificateParams::new(vec!["localhost".to_string()])
            .expect("localhost certificate parameters");
        let cert = params.self_signed(&key).expect("localhost certificate");
        let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        (cert.der().clone(), private)
    }

    fn complete_handshake(client: &mut ClientConnection, server: &mut ServerConnection) {
        for _ in 0..8 {
            let from_client = drain_client(client);
            let from_server = drain_server(server);
            if from_client.is_empty() && from_server.is_empty() {
                assert!(!client.is_handshaking(), "client handshake stalled");
                assert!(!server.is_handshaking(), "server handshake stalled");
                return;
            }
            if !from_client.is_empty() {
                push_server(server, &from_client);
            }
            if !from_server.is_empty() {
                push_client(client, &from_server);
            }
        }
        panic!("tls handshake did not finish");
    }

    fn drain_client(conn: &mut ClientConnection) -> Vec<u8> {
        let mut bytes = Vec::new();
        while conn.wants_write() {
            let wrote = conn.write_tls(&mut bytes).expect("write client tls");
            assert!(wrote > 0, "client produced no tls bytes");
        }
        bytes
    }

    fn drain_server(conn: &mut ServerConnection) -> Vec<u8> {
        let mut bytes = Vec::new();
        while conn.wants_write() {
            let wrote = conn.write_tls(&mut bytes).expect("write server tls");
            assert!(wrote > 0, "server produced no tls bytes");
        }
        bytes
    }

    fn push_client(conn: &mut ClientConnection, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            let read = conn.read_tls(&mut rest).expect("read client tls");
            assert!(read > 0, "client read no tls bytes");
        }
        conn.process_new_packets().expect("client packets");
    }

    fn push_server(conn: &mut ServerConnection, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            let read = conn.read_tls(&mut rest).expect("read server tls");
            assert!(read > 0, "server read no tls bytes");
        }
        conn.process_new_packets().expect("server packets");
    }
}
