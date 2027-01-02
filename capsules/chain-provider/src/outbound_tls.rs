//! Outbound HTTPS for this provider.
//!
//! [`outbound_https_config`] is the rustls config every reqwest client passes
//! to `use_preconfigured_tls`. The crypto provider is aws-lc-rs with
//! `prefer-post-quantum`, so the first key-exchange group is X25519MLKEM768
//! and X25519 stays available. `ELASTOS_TLS_PQ=off` selects X25519, secp256r1,
//! and secp384r1. The trust anchors are `webpki_roots::TLS_SERVER_ROOTS`, the
//! same store reqwest loads for the `rustls-tls` feature.

use std::sync::{Arc, OnceLock};

use rustls::crypto::aws_lc_rs::kx_group;
use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, RootCertStore};

/// `ELASTOS_TLS_PQ=off` is classical. Every other value, and an unset variable, is hybrid.
pub(crate) fn hybrid_kx_enabled(value: Option<&str>) -> bool {
    value != Some("off")
}

fn crypto_provider(hybrid: bool) -> CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if !hybrid {
        provider.kx_groups = vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];
    }
    provider
}

pub(crate) fn root_store() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// The rustls config handed to reqwest for one selection.
pub(crate) fn client_config(hybrid: bool) -> ClientConfig {
    let provider = Arc::new(crypto_provider(hybrid));
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs supports the default TLS versions")
        .with_root_certificates(root_store())
        .with_no_client_auth();
    // reqwest sets this ALPN list when its http2 feature is off.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

fn process_outbound_https() -> &'static (bool, ClientConfig) {
    static CONFIG: OnceLock<(bool, ClientConfig)> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let value = std::env::var("ELASTOS_TLS_PQ").ok();
        let hybrid = hybrid_kx_enabled(value.as_deref());
        (hybrid, client_config(hybrid))
    })
}

/// Process-wide outbound HTTPS config. Reads `ELASTOS_TLS_PQ` once.
pub(crate) fn outbound_https_config() -> ClientConfig {
    process_outbound_https().1.clone()
}

/// Whether [`outbound_https_config`] selected hybrid key exchange.
pub(crate) fn outbound_https_hybrid_enabled() -> bool {
    process_outbound_https().0
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
    use rustls::{
        ClientConfig, ClientConnection, DigitallySignedStruct, NamedGroup, ServerConfig,
        ServerConnection,
    };

    use super::{
        client_config, hybrid_kx_enabled, outbound_https_config, outbound_https_hybrid_enabled,
        root_store,
    };

    const LOCALHOST_CERT_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBNjCB3aADAgECAgkAnA+Q6x7Mm8owCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJ
bG9jYWxob3N0MB4XDTI2MTIwMzE1NTM0N1oXDTM2MTEzMDE1NTM0N1owFDESMBAG
A1UEAwwJbG9jYWxob3N0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEuemVRnqw
hAAXhUKZLS/+heHtbnITPbXjhHfVBsyCedbSx1KrkJbctF8FrqWCDvFwjqLCz4cL
vy6ZoAoh8yNIVKMYMBYwFAYDVR0RBA0wC4IJbG9jYWxob3N0MAoGCCqGSM49BAMC
A0gAMEUCIG/4p3HyenpsbMJ0uR1G+gwwE4c4x9IXN6EHqj8TPUnqAiEAxc8RY58a
qaoTPELg2sRzpsxxi1o79PfmGSXeSqpg8yg=
-----END CERTIFICATE-----
";

    // Made for this test. It signs only for localhost and is used nowhere else.
    const LOCALHOST_KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgORTR84Ly3b3df6dD
ZC8a+15gg0n8DCOlpqcVI1PLnMahRANCAAS56ZVGerCEABeFQpktL/6F4e1uchM9
teOEd9UGzIJ51tLHUquQlty0XwWupYIO8XCOosLPhwu/LpmgCiHzI0hU
-----END PRIVATE KEY-----
";

    fn accept(config: ClientConfig) {
        reqwest::blocking::Client::builder()
            .use_preconfigured_tls(config)
            .build()
            .expect("reqwest accepts the outbound tls config");
    }

    fn kx_names(config: &ClientConfig) -> Vec<NamedGroup> {
        config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect()
    }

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
    fn root_store_matches_the_webpki_roots_reqwest_uses() {
        assert_eq!(
            root_store().roots.len(),
            webpki_roots::TLS_SERVER_ROOTS.len()
        );
    }

    #[test]
    fn hybrid_config_hands_x25519mlkem768_to_reqwest() {
        let config = client_config(true);
        assert_eq!(
            kx_names(&config).as_slice(),
            [
                NamedGroup::X25519MLKEM768,
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1,
            ]
        );
        accept(config);
    }

    #[test]
    fn classical_config_hands_no_ml_kem_group_to_reqwest() {
        let config = client_config(false);
        let names = kx_names(&config);
        assert_eq!(
            names.as_slice(),
            [
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1,
            ]
        );
        assert!(names.iter().all(|group| !is_ml_kem(*group)));
        accept(config);
    }

    #[test]
    fn outbound_https_config_reads_kill_switch_once_per_process() {
        const PROBE_VAR: &str = "ELASTOS_OUTBOUND_TLS_PROBE_MODE";
        if let Ok(mode) = std::env::var(PROBE_VAR) {
            let first = outbound_https_config();
            let expect_hybrid = mode != "off";
            assert_eq!(outbound_https_hybrid_enabled(), expect_hybrid);
            let flipped = if mode == "off" { "on" } else { "off" };
            std::env::set_var("ELASTOS_TLS_PQ", flipped);
            let second = outbound_https_config();
            assert_eq!(outbound_https_hybrid_enabled(), expect_hybrid);
            let first_provider = first.crypto_provider();
            let second_provider = second.crypto_provider();
            assert!(Arc::ptr_eq(first_provider, second_provider));
            let names = kx_names(&first);
            if mode == "off" {
                assert_eq!(
                    names.as_slice(),
                    [
                        NamedGroup::X25519,
                        NamedGroup::secp256r1,
                        NamedGroup::secp384r1,
                    ]
                );
                assert!(names.iter().all(|group| !is_ml_kem(*group)));
            } else {
                assert_eq!(
                    names.as_slice(),
                    [
                        NamedGroup::X25519MLKEM768,
                        NamedGroup::X25519,
                        NamedGroup::secp256r1,
                        NamedGroup::secp384r1,
                    ]
                );
            }
            assert_eq!(kx_names(&second), names);
            accept(second);
            return;
        }

        let exe = std::env::current_exe().expect("current test binary");
        let test_name =
            "outbound_tls::tests::outbound_https_config_reads_kill_switch_once_per_process";
        for (mode, env_value) in [("default", None), ("off", Some("off"))] {
            let mut command = std::process::Command::new(&exe);
            command
                .arg("--exact")
                .arg(test_name)
                .arg("--test-threads=1")
                .env(PROBE_VAR, mode);
            match env_value {
                Some(value) => {
                    command.env("ELASTOS_TLS_PQ", value);
                }
                None => {
                    command.env_remove("ELASTOS_TLS_PQ");
                }
            }
            let output = command.output().expect("spawn outbound_tls probe");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "probe mode={mode} failed: stdout={stdout} stderr={stderr}"
            );
            assert!(
                stdout.contains("1 passed"),
                "probe mode={mode} did not run the test: stdout={stdout} stderr={stderr}"
            );
        }
    }

    #[test]
    fn hybrid_handshake_negotiates_x25519mlkem768() {
        let mut handed = client_config(true);
        let provider = Arc::clone(handed.crypto_provider());
        let algorithms = provider.signature_verification_algorithms;
        handed
            .dangerous()
            .set_certificate_verifier(Arc::new(AcceptServerSignature { algorithms }));
        let group = handshake(handed, provider);
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    }

    #[derive(Clone, Copy)]
    struct AcceptServerSignature {
        algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
    }

    impl std::fmt::Debug for AcceptServerSignature {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("AcceptServerSignature")
        }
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

    fn handshake(
        client_config: ClientConfig,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> NamedGroup {
        let (certificate, private) = localhost_identity();
        let server = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("tls 1.3 server")
            .with_no_client_auth()
            .with_single_cert(vec![certificate], private)
            .expect("server certificate");
        let name = ServerName::try_from("localhost").expect("localhost");
        let mut client =
            ClientConnection::new(Arc::new(client_config), name).expect("client connection");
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
        let certificate = CertificateDer::from_pem_slice(LOCALHOST_CERT_PEM.as_bytes())
            .expect("localhost certificate");
        let private =
            PrivateKeyDer::from_pem_slice(LOCALHOST_KEY_PEM.as_bytes()).expect("localhost key");
        (certificate, private)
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
