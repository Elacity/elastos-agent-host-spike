//! Process-wide rustls cryptography for the Runtime.
//!
//! [`install_process_provider`] installs the aws-lc-rs provider once and checks
//! [`CryptoProvider::get_default`] after the attempt. `ELASTOS_TLS_PQ=off`
//! selects classical key exchange only, in this order: X25519, SECP256R1,
//! SECP384R1. Any other value, and an unset variable, keeps the aws-lc-rs
//! default: X25519MLKEM768 first, then X25519. The variable is read once, on
//! the first provider selection or install.
//!
//! A second install call succeeds only when the provider actually installed in
//! `CryptoProvider::get_default()` matches our selection. A missing or foreign
//! provider, including ring, logs an error naming the mismatch and returns an
//! error.
//!
//! Every TLS, QUIC, and reqwest builder in product code also receives
//! [`process_provider`] explicitly (`Endpoint::builder(...).crypto_provider`,
//! `ServerConfig::builder_with_provider`, and `use_preconfigured_tls` on async
//! and blocking `reqwest` client builders), so product code never relies on the
//! global default.

use std::sync::{Arc, OnceLock};

use rustls::crypto::aws_lc_rs::kx_group;
use rustls::crypto::CryptoProvider;
use rustls::{CipherSuite, ClientConfig, NamedGroup, RootCertStore, SignatureScheme};

/// `ELASTOS_TLS_PQ=off` is classical. Every other value, and unset, is hybrid.
pub fn hybrid_kx_enabled(value: Option<&str>) -> bool {
    value != Some("off")
}

/// aws-lc-rs provider for this selection.
///
/// Hybrid is [`rustls::crypto::aws_lc_rs::default_provider`], which puts
/// X25519MLKEM768 first when `prefer-post-quantum` is enabled. Classical
/// replaces the key-exchange groups with X25519, SECP256R1, and SECP384R1 and
/// keeps the rest of that provider.
pub fn provider_for(hybrid: bool) -> CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if !hybrid {
        provider.kx_groups = vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];
    }
    provider
}

/// Returns the aws-lc-rs provider for the given `ELASTOS_TLS_PQ` value.
pub fn selected_provider(value: Option<&str>) -> Arc<CryptoProvider> {
    Arc::new(provider_for(hybrid_kx_enabled(value)))
}

fn init_process_provider() -> Arc<CryptoProvider> {
    selected_provider(std::env::var("ELASTOS_TLS_PQ").ok().as_deref())
}

/// Returns the ElastOS aws-lc-rs provider chosen for this process.
///
/// `ELASTOS_TLS_PQ` is read once on the first call, so the process-wide
/// rustls default, every iroh endpoint, every server TLS config, and every
/// reqwest client share the same selection.
pub fn process_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(init_process_provider))
}

/// The webpki root store used by reqwest's `rustls-tls` backend.
pub fn webpki_root_store() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// Build a `rustls::ClientConfig` for reqwest using an explicit provider and
/// root store, never relying on the process-wide global default.
pub fn reqwest_client_config_for(
    provider: Arc<CryptoProvider>,
    roots: RootCertStore,
) -> ClientConfig {
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    // Workspace reqwest uses HTTP/1.1 (`http2` feature is not enabled).
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

/// Build the process `rustls::ClientConfig` for reqwest with webpki roots.
pub fn reqwest_client_config() -> ClientConfig {
    reqwest_client_config_for(process_provider(), webpki_root_store())
}

/// Returns a `reqwest::ClientBuilder` preconfigured with the ElastOS aws-lc-rs
/// provider and webpki root store.
pub fn reqwest_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().use_preconfigured_tls(reqwest_client_config())
}

/// Returns a `reqwest::Client` preconfigured with the ElastOS aws-lc-rs
/// provider and webpki root store.
pub fn reqwest_client() -> reqwest::Client {
    reqwest_client_builder()
        .build()
        .expect("preconfigured aws-lc-rs reqwest client")
}

/// Returns a `reqwest::blocking::ClientBuilder` preconfigured with the ElastOS
/// aws-lc-rs provider and webpki root store.
pub fn reqwest_blocking_client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder().use_preconfigured_tls(reqwest_client_config())
}

/// The process has no default rustls provider or has one other than the
/// ElastOS aws-lc-rs selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInstallError {
    detail: String,
}

impl std::fmt::Display for ProviderInstallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ProviderInstallError {}

/// Returns a `reqwest::ClientBuilder` preconfigured with the ElastOS aws-lc-rs
/// provider and only the root CA certificates from `ca_pem`.
pub fn reqwest_client_builder_with_ca_pem(ca_pem: &str) -> anyhow::Result<reqwest::ClientBuilder> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};

    let mut roots = rustls::RootCertStore::empty();
    let mut added = 0usize;
    for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        let cert = cert.map_err(|err| anyhow::anyhow!("invalid CA certificate PEM: {err}"))?;
        roots
            .add(cert)
            .map_err(|err| anyhow::anyhow!("invalid CA certificate: {err}"))?;
        added += 1;
    }
    if added == 0 {
        anyhow::bail!("CA certificate PEM contains no certificates");
    }
    let config = reqwest_client_config_for(process_provider(), roots);
    Ok(reqwest::Client::builder().use_preconfigured_tls(config))
}

/// Installs the ElastOS aws-lc-rs provider once for this process.
pub fn install_process_provider() -> Result<(), ProviderInstallError> {
    static INSTALLED: OnceLock<Result<(), ProviderInstallError>> = OnceLock::new();
    INSTALLED.get_or_init(install_once).clone()
}

fn install_once() -> Result<(), ProviderInstallError> {
    let wanted = process_provider();
    if wanted.as_ref().clone().install_default().is_ok() {
        return Ok(());
    }
    // `CryptoProvider::install_default` returns `Err(Arc<Self>)` with our own
    // rejected candidate, not the active default. Read `get_default()` when a
    // provider was already installed.
    let installed = CryptoProvider::get_default().map(Arc::as_ref);
    let result = verify_installed_default(installed, wanted.as_ref());
    if let Err(ref err) = result {
        tracing::error!(error = %err, "rustls default crypto provider mismatch");
    }
    result
}

fn verify_installed_default(
    installed: Option<&CryptoProvider>,
    wanted: &CryptoProvider,
) -> Result<(), ProviderInstallError> {
    let Some(installed) = installed else {
        return Err(ProviderInstallError {
            detail: format!(
                "no default rustls crypto provider is installed (expected aws-lc-rs kx_groups {:?})",
                kx_names(wanted)
            ),
        });
    };
    if same_provider(installed, wanted) {
        Ok(())
    } else {
        Err(ProviderInstallError {
            detail: format!(
                "installed rustls provider does not match ElastOS aws-lc-rs selection (installed kx_groups {:?}, expected {:?})",
                kx_names(installed),
                kx_names(wanted)
            ),
        })
    }
}

// Classical aws-lc-rs and ring share kx_groups and cipher_suites; supported
// signature schemes (P-521 in aws-lc-rs) distinguish them without comparing
// trait-object pointers.
fn same_provider(installed: &CryptoProvider, wanted: &CryptoProvider) -> bool {
    kx_names(installed) == kx_names(wanted)
        && cipher_names(installed) == cipher_names(wanted)
        && signature_schemes(installed) == signature_schemes(wanted)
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

fn signature_schemes(provider: &CryptoProvider) -> Vec<SignatureScheme> {
    let algorithms = &provider.signature_verification_algorithms;
    algorithms.supported_schemes()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{
        verify_tls12_signature, verify_tls13_signature, ActiveKeyExchange, CompletedKeyExchange,
        CryptoProvider, SupportedKxGroup,
    };
    use rustls::ffdhe_groups::FfdheGroup;
    use rustls::pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime,
    };
    use rustls::{
        ClientConfig, ClientConnection, DigitallySignedStruct, NamedGroup, ProtocolVersion,
        ServerConfig, ServerConnection,
    };

    use super::{
        hybrid_kx_enabled, install_process_provider, kx_names, process_provider, provider_for,
        reqwest_client_builder_with_ca_pem, reqwest_client_config_for, same_provider,
        selected_provider, verify_installed_default, webpki_root_store,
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

    fn expected_env_provider() -> Arc<CryptoProvider> {
        selected_provider(std::env::var("ELASTOS_TLS_PQ").ok().as_deref())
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
        assert_eq!(
            names,
            vec![
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1,
            ]
        );
        assert!(names.iter().all(|group| !is_ml_kem(*group)));
    }

    #[test]
    fn verify_installed_default_fails_closed_on_missing_or_mismatched_provider() {
        let hybrid = provider_for(true);
        let classical = provider_for(false);
        let ring = rustls::crypto::ring::default_provider();

        assert_eq!(verify_installed_default(Some(&hybrid), &hybrid), Ok(()));
        assert_eq!(
            verify_installed_default(Some(&classical), &classical),
            Ok(())
        );

        let missing = verify_installed_default(None, &hybrid)
            .expect_err("missing default provider must fail closed");
        assert!(
            missing.to_string().contains("no default rustls"),
            "{missing}"
        );

        assert!(!same_provider(&ring, &hybrid));
        assert!(!same_provider(&ring, &classical));
        let ring_mismatch = verify_installed_default(Some(&ring), &hybrid)
            .expect_err("ring default provider must be rejected");
        assert!(
            ring_mismatch.to_string().contains("X25519MLKEM768"),
            "{ring_mismatch}"
        );

        let ring_classical = verify_installed_default(Some(&ring), &classical)
            .expect_err("ring default provider must be rejected when classical is selected");
        assert!(
            ring_classical.to_string().contains("does not match"),
            "{ring_classical}"
        );

        let classical_mismatch = verify_installed_default(Some(&classical), &hybrid)
            .expect_err("classical default must fail when hybrid is selected");
        assert!(
            classical_mismatch.to_string().contains("does not match"),
            "{classical_mismatch}"
        );

        let hybrid_mismatch = verify_installed_default(Some(&hybrid), &classical)
            .expect_err("hybrid default must fail when classical is selected");
        assert!(
            hybrid_mismatch.to_string().contains("does not match"),
            "{hybrid_mismatch}"
        );
    }

    #[test]
    fn install_is_idempotent_and_matches_env_selection() {
        let expected = expected_env_provider();
        let first = std::thread::spawn(install_process_provider);
        let second = std::thread::spawn(install_process_provider);
        assert_eq!(first.join().expect("first install thread"), Ok(()));
        assert_eq!(second.join().expect("second install thread"), Ok(()));
        assert_eq!(install_process_provider(), Ok(()));
        let installed = CryptoProvider::get_default().expect("installed provider");
        assert!(same_provider(installed, expected.as_ref()));
        assert_eq!(kx_names(installed), kx_names(expected.as_ref()));
    }

    #[test]
    fn iroh_provider_matches_env_selection_and_honors_kill_switch() {
        let ring = rustls::crypto::ring::default_provider();
        let expected = expected_env_provider();
        let iroh_provider = process_provider();
        assert!(same_provider(&iroh_provider, expected.as_ref()));
        assert!(!same_provider(&iroh_provider, &ring));

        let hybrid = selected_provider(None);
        assert_eq!(kx_names(&hybrid)[0], NamedGroup::X25519MLKEM768);
        assert_eq!(kx_names(&hybrid)[1], NamedGroup::X25519);
        assert!(!same_provider(&hybrid, &ring));

        let classical = selected_provider(Some("off"));
        let classical_names = kx_names(&classical);
        assert_eq!(
            classical_names,
            vec![
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1,
            ]
        );
        assert!(classical_names.iter().all(|group| !is_ml_kem(*group)));
        assert!(!same_provider(&classical, &ring));

        let _builder = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .crypto_provider(iroh_provider);
    }

    #[test]
    fn reqwest_tls_config_leads_with_x25519mlkem768_and_builds_client() {
        let roots = webpki_root_store();
        assert!(!roots.is_empty(), "webpki root store must not be empty");
        let hybrid_config = reqwest_client_config_for(selected_provider(None), roots);
        assert_eq!(
            hybrid_config.crypto_provider().kx_groups[0].name(),
            NamedGroup::X25519MLKEM768
        );
        assert_eq!(
            hybrid_config.crypto_provider().kx_groups[1].name(),
            NamedGroup::X25519
        );
        let _hybrid_client = reqwest::Client::builder()
            .use_preconfigured_tls(hybrid_config)
            .build()
            .expect("reqwest accepts preconfigured hybrid aws-lc-rs ClientConfig");

        let classical_config =
            reqwest_client_config_for(selected_provider(Some("off")), webpki_root_store());
        assert_eq!(
            kx_names(classical_config.crypto_provider()),
            vec![
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1,
            ]
        );
        let _classical_client = reqwest::Client::builder()
            .use_preconfigured_tls(classical_config)
            .build()
            .expect("reqwest accepts preconfigured classical aws-lc-rs ClientConfig");

        let key = rcgen::KeyPair::generate().expect("fixture CA key");
        let params =
            rcgen::CertificateParams::new(vec!["localhost".to_string()]).expect("fixture CA");
        let ca_pem = params
            .self_signed(&key)
            .expect("self-signed fixture CA")
            .pem();
        let _pinned_client = reqwest_client_builder_with_ca_pem(&ca_pem)
            .expect("valid CA PEM")
            .build()
            .expect("build pinned CA reqwest client");
        assert!(reqwest_client_builder_with_ca_pem("").is_err());

        let _streaming = elastos_storage::providers::IpfsStreamingProvider::new(
            "http://127.0.0.1:5001",
            super::reqwest_client_builder(),
        );
        let _blocking = super::reqwest_blocking_client_builder()
            .build()
            .expect("reqwest blocking client accepts preconfigured aws-lc-rs ClientConfig");
    }

    #[derive(Clone)]
    struct TestLogWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for TestLogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log lock").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn spawn_isolated_tls_child(test_name: &str, mode: &str, tls_pq: Option<&str>) {
        let exe = std::env::current_exe().expect("test binary");
        let mut command = std::process::Command::new(exe);
        command
            .arg("--exact")
            .arg(test_name)
            .env("ELASTOS_TEST_TLS_PQ_MODE", mode);
        if let Some(value) = tls_pq {
            command.env("ELASTOS_TLS_PQ", value);
        } else {
            command.env_remove("ELASTOS_TLS_PQ");
        }
        let output = command.output().expect("isolated tls_provider test");
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && text.contains("1 passed"),
            "isolated {test_name} ({mode}) failed: {:?}\n{text}",
            output.status
        );
    }

    #[test]
    fn process_provider_reads_elastos_tls_pq_env_once() {
        const TEST_NAME: &str =
            "tls_provider::tests::process_provider_reads_elastos_tls_pq_env_once";
        let mode = std::env::var("ELASTOS_TEST_TLS_PQ_MODE").ok();
        match mode.as_deref() {
            Some("off") => {
                assert_eq!(std::env::var("ELASTOS_TLS_PQ").as_deref(), Ok("off"));
                assert!(CryptoProvider::get_default().is_none());
                install_process_provider().expect("install classical provider");

                let expected = vec![
                    NamedGroup::X25519,
                    NamedGroup::secp256r1,
                    NamedGroup::secp384r1,
                ];
                let installed = CryptoProvider::get_default().expect("installed default");
                assert_eq!(kx_names(installed), expected);
                assert!(!kx_names(installed).contains(&NamedGroup::X25519MLKEM768));
                assert!(kx_names(installed).iter().all(|group| !is_ml_kem(*group)));
                assert_eq!(kx_names(&process_provider()), expected);

                std::env::set_var("ELASTOS_TLS_PQ", "on");
                assert_eq!(install_process_provider(), Ok(()));
                assert_eq!(kx_names(&process_provider()), expected);
                let after_set = CryptoProvider::get_default().expect("installed default");
                assert_eq!(kx_names(after_set), expected);

                std::env::remove_var("ELASTOS_TLS_PQ");
                assert_eq!(install_process_provider(), Ok(()));
                assert_eq!(kx_names(&process_provider()), expected);
                assert!(!kx_names(&process_provider()).contains(&NamedGroup::X25519MLKEM768));
            }
            Some("unset") => {
                assert!(std::env::var_os("ELASTOS_TLS_PQ").is_none());
                assert!(CryptoProvider::get_default().is_none());
                install_process_provider().expect("install hybrid provider");

                let installed = CryptoProvider::get_default().expect("installed default");
                assert_eq!(kx_names(installed)[0], NamedGroup::X25519MLKEM768);
                assert_eq!(kx_names(installed)[1], NamedGroup::X25519);
                assert_eq!(kx_names(&process_provider())[0], NamedGroup::X25519MLKEM768);

                std::env::set_var("ELASTOS_TLS_PQ", "off");
                assert_eq!(install_process_provider(), Ok(()));
                assert_eq!(kx_names(&process_provider())[0], NamedGroup::X25519MLKEM768);
                let after_set = CryptoProvider::get_default().expect("installed default");
                assert_eq!(kx_names(after_set)[0], NamedGroup::X25519MLKEM768);
            }
            Some("foreign_ring") => {
                let logs = Arc::new(Mutex::new(Vec::new()));
                let writer = TestLogWriter(Arc::clone(&logs));
                let subscriber = tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::ERROR)
                    .with_ansi(false)
                    .without_time()
                    .with_writer(move || writer.clone())
                    .finish();
                let _guard = tracing::subscriber::set_default(subscriber);

                rustls::crypto::ring::default_provider()
                    .install_default()
                    .expect("preinstall foreign ring provider");
                let err = install_process_provider().expect_err("foreign ring must fail");
                assert!(err.to_string().contains("does not match"), "{err}");
                let raw_logs = logs.lock().expect("log lock").clone();
                let captured = String::from_utf8(raw_logs).expect("utf8 error log");
                assert!(
                    captured.contains("rustls default crypto provider mismatch"),
                    "expected error log, got: {captured}"
                );
            }
            Some(other) => panic!("unexpected isolated mode {other}"),
            None => {
                spawn_isolated_tls_child(TEST_NAME, "off", Some("off"));
                spawn_isolated_tls_child(TEST_NAME, "unset", None);
                spawn_isolated_tls_child(TEST_NAME, "foreign_ring", Some("off"));
            }
        }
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
    struct RecordingKxGroup {
        inner: &'static dyn SupportedKxGroup,
        completed: Arc<Mutex<Vec<NamedGroup>>>,
    }

    impl SupportedKxGroup for RecordingKxGroup {
        fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
            self.inner.start()
        }

        fn start_and_complete(
            &self,
            client_share: &[u8],
        ) -> Result<CompletedKeyExchange, rustls::Error> {
            let completed = self.inner.start_and_complete(client_share)?;
            self.completed
                .lock()
                .expect("recording kx lock")
                .push(completed.group);
            Ok(completed)
        }

        fn name(&self) -> NamedGroup {
            self.inner.name()
        }

        fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
            self.inner.ffdhe_group()
        }

        fn fips(&self) -> bool {
            self.inner.fips()
        }

        fn usable_for_version(&self, version: ProtocolVersion) -> bool {
            self.inner.usable_for_version(version)
        }
    }

    fn recording_provider(hybrid: bool) -> (Arc<CryptoProvider>, Arc<Mutex<Vec<NamedGroup>>>) {
        let completed = Arc::new(Mutex::new(Vec::new()));
        let mut provider = provider_for(hybrid);
        provider.kx_groups = provider
            .kx_groups
            .into_iter()
            .map(|inner| {
                let wrapped: &'static dyn SupportedKxGroup =
                    Box::leak(Box::new(RecordingKxGroup {
                        inner,
                        completed: Arc::clone(&completed),
                    }));
                wrapped
            })
            .collect();
        (Arc::new(provider), completed)
    }

    async fn bind_loopback_endpoint(
        provider: Arc<CryptoProvider>,
        alpns: Vec<Vec<u8>>,
    ) -> iroh::Endpoint {
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .bind_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .expect("loopback bind address")
            .alpns(alpns)
            .crypto_provider(provider)
            .bind()
            .await
            .expect("bind loopback iroh endpoint")
    }

    async fn quic_loopback_negotiated_group(
        client_hybrid: bool,
        server_hybrid: bool,
    ) -> NamedGroup {
        const ALPN: &[u8] = b"elastos/pqc-tls-test/1";
        tokio::time::timeout(Duration::from_secs(10), async move {
            let (server_provider, recorded) = recording_provider(server_hybrid);
            let client_provider = Arc::new(provider_for(client_hybrid));

            let server = bind_loopback_endpoint(server_provider, vec![ALPN.to_vec()]).await;
            let client = bind_loopback_endpoint(client_provider, vec![]).await;

            let port = server
                .bound_sockets()
                .into_iter()
                .find(|address| address.is_ipv4())
                .expect("server loopback ipv4 socket")
                .port();
            let server_addr = iroh::EndpointAddr::from(server.id())
                .with_addrs([iroh::TransportAddr::Ip(([127, 0, 0, 1], port).into())]);

            let server_endpoint = server.clone();
            let server_task = tokio::spawn(async move {
                let incoming = server_endpoint
                    .accept()
                    .await
                    .expect("incoming quic connection");
                let conn = incoming.await.expect("accept quic connection");
                let (mut send, mut recv) = conn.accept_bi().await.expect("accept bi stream");
                let mut buf = [0u8; 4];
                recv.read_exact(&mut buf).await.expect("read ping");
                assert_eq!(&buf, b"ping");
                send.write_all(b"pong").await.expect("write pong");
                send.finish().expect("finish pong");
                let _ = send.stopped().await;
            });

            let conn = client
                .connect(server_addr, ALPN)
                .await
                .expect("connect loopback quic");
            let (mut send, mut recv) = conn.open_bi().await.expect("open bi stream");
            send.write_all(b"ping").await.expect("write ping");
            send.finish().expect("finish ping");
            let mut reply = [0u8; 4];
            recv.read_exact(&mut reply).await.expect("read pong");
            assert_eq!(&reply, b"pong");

            conn.close(0u32.into(), b"done");
            server_task.await.expect("server task completed");
            client.close().await;
            server.close().await;

            let groups = recorded.lock().expect("recording kx lock").clone();
            assert_eq!(
                groups.len(),
                1,
                "expected exactly one server key exchange completion, got {groups:?}"
            );
            groups[0]
        })
        .await
        .expect("loopback iroh QUIC handshake timed out")
    }

    #[tokio::test]
    async fn quic_handshake_negotiates_x25519mlkem768() {
        let group = quic_loopback_negotiated_group(true, true).await;
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    }

    #[tokio::test]
    async fn quic_handshake_falls_back_when_peer_uses_classical_kill_switch() {
        // Hybrid client to classical server exercises HelloRetryRequest fallback.
        let hrr_group = quic_loopback_negotiated_group(true, false).await;
        assert_eq!(hrr_group, NamedGroup::X25519);

        // Classical client to hybrid server negotiates classical directly.
        let direct_group = quic_loopback_negotiated_group(false, true).await;
        assert_eq!(direct_group, NamedGroup::X25519);
    }

    #[tokio::test]
    async fn loopback_https_with_elastos_tls_negotiates_x25519mlkem768() {
        const TEST_NAME: &str =
            "tls_provider::tests::loopback_https_with_elastos_tls_negotiates_x25519mlkem768";
        if std::env::var("ELASTOS_TEST_TLS_PQ_MODE").ok().as_deref() != Some("https") {
            spawn_isolated_tls_child(TEST_NAME, "https", None);
            return;
        }

        assert!(CryptoProvider::get_default().is_none());

        tokio::time::timeout(Duration::from_secs(10), async {
            let temp = tempfile::tempdir().expect("tls temp dir");
            let paths = elastos_tls::TlsPaths::new(temp.path());
            let (first_provider, _) = recording_provider(true);
            let _created = elastos_tls::load_or_create_tls_config(temp.path(), first_provider)
                .await
                .expect("create initial elastos_tls config");
            let ca_pem = std::fs::read_to_string(&paths.ca_cert).expect("read ca.pem");
            let leaf_pem = std::fs::read_to_string(&paths.leaf_cert).expect("read tls.pem");

            let (server_provider, recorded) = recording_provider(true);
            let tls_config = elastos_tls::load_or_create_tls_config(temp.path(), server_provider)
                .await
                .expect("reload existing elastos_tls config");
            assert_eq!(
                std::fs::read_to_string(&paths.ca_cert).expect("re-read ca.pem"),
                ca_pem
            );
            assert_eq!(
                std::fs::read_to_string(&paths.leaf_cert).expect("re-read tls.pem"),
                leaf_pem
            );

            async fn ping() -> &'static str {
                "pong"
            }
            let app = axum::Router::new().route("/ping", axum::routing::get(ping));
            let handle = axum_server::Handle::new();
            let server_handle = handle.clone();
            let bind_addr = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
            let server_task = tokio::spawn(async move {
                axum_server::bind_rustls(bind_addr, tls_config)
                    .handle(server_handle)
                    .serve(app.into_make_service())
                    .await
                    .expect("serve loopback https");
            });

            let bound_addr = handle
                .listening()
                .await
                .expect("loopback https server listening address");
            let client = reqwest_client_builder_with_ca_pem(&ca_pem)
                .expect("reqwest builder trusting ElastOS CA")
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("build loopback https reqwest client");
            let url = format!("https://127.0.0.1:{}/ping", bound_addr.port());
            let response = client
                .get(url)
                .send()
                .await
                .expect("perform loopback https request");
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.expect("https response body");
            assert_eq!(body, "pong");

            handle.shutdown();
            server_task.await.expect("https server task completed");

            assert!(CryptoProvider::get_default().is_none());
            let groups = recorded.lock().expect("recording kx lock").clone();
            assert_eq!(
                groups,
                vec![NamedGroup::X25519MLKEM768],
                "expected loopback HTTPS to negotiate X25519MLKEM768, got {groups:?}"
            );
        })
        .await
        .expect("loopback HTTPS handshake timed out");
    }

    /// Find every `Endpoint::builder(` call in `code` (already stripped of
    /// comments, string literals, and `#[cfg(test)]` items) whose builder chain
    /// does not set `.crypto_provider(`.
    fn missing_crypto_provider_sites(file: &str, code: &str) -> (usize, Vec<String>) {
        let builder_needle = ["Endpoint::", "builder"].concat();
        let provider_needle = [".crypto_", "provider("].concat();
        let bytes = code.as_bytes();
        let mut total = 0usize;
        let mut missing = Vec::new();
        for (at, _) in code.match_indices(&builder_needle) {
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
                continue;
            }
            let after = at + builder_needle.len();
            let rest = &code[after..];
            if !rest.trim_start().starts_with('(') {
                continue;
            }
            total += 1;
            let end = builder_chain_end(bytes, after);
            let chain = &code[at..end];
            if !chain.contains(&provider_needle) {
                let func = crate::start_census_tests::enclosing_fn(code, at);
                missing.push(format!("{file}:{func}"));
            }
        }
        (total, missing)
    }

    fn builder_chain_end(bytes: &[u8], from: usize) -> usize {
        let mut parens = 0i32;
        let mut braces = 0i32;
        let mut i = from;
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' => parens += 1,
                b')' | b']' => {
                    parens -= 1;
                    if parens < 0 {
                        return i;
                    }
                }
                b'{' => braces += 1,
                b'}' => {
                    braces -= 1;
                    if braces < 0 {
                        return i;
                    }
                }
                b';' | b',' if parens == 0 && braces == 0 => return i,
                _ => {}
            }
            i += 1;
        }
        bytes.len()
    }

    #[test]
    fn every_product_iroh_endpoint_builder_sets_crypto_provider() {
        let sources = crate::start_census_tests::production_sources();
        let mut total_builders = 0usize;
        let mut missing = Vec::new();
        for (file, text) in &sources {
            if !file.starts_with("elastos-server/src/") {
                continue;
            }
            let code = crate::start_census_tests::code_only(text);
            let (count, file_missing) = missing_crypto_provider_sites(file, &code);
            total_builders += count;
            missing.extend(file_missing);
        }
        assert!(
            total_builders >= 2,
            "expected at least 2 production iroh Endpoint::builder sites, found {total_builders}"
        );
        assert!(
            missing.is_empty(),
            "production iroh Endpoint::builder sites missing .crypto_provider(...): {missing:#?}"
        );
    }

    #[test]
    fn endpoint_builder_census_catches_missing_provider() {
        let sample = r#"
fn ok_builder(key: SecretKey) {
    let _b = wrap(
        Endpoint::builder(presets::Minimal)
            .crypto_provider(crate::tls_provider::process_provider())
            .secret_key(key),
    );
}

fn bad_direct() {
    let _ep = iroh::Endpoint::builder(presets::Minimal).bind();
}

fn bad_wrapped_with_later_provider() {
    let _b = wrap(Endpoint::builder(presets::N0).secret_key(key));
    let _other = other.crypto_provider(p);
}
"#;
        let code = crate::start_census_tests::code_only(sample);
        let (total, missing) = missing_crypto_provider_sites("sample.rs", &code);
        assert_eq!(total, 3);
        assert_eq!(
            missing,
            vec![
                "sample.rs:bad_direct".to_string(),
                "sample.rs:bad_wrapped_with_later_provider".to_string(),
            ]
        );
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn raw_tls_or_reqwest_sites(file: &str, code: &str) -> Vec<String> {
        let forbidden = [
            ["reqwest::", "Client::new"].concat(),
            ["reqwest::", "Client::builder"].concat(),
            ["reqwest::", "get"].concat(),
            ["reqwest::blocking::", "Client::new"].concat(),
            ["reqwest::blocking::", "Client::builder"].concat(),
            ["reqwest::blocking::", "get"].concat(),
            ["ServerConfig::", "builder()"].concat(),
            ["ClientConfig::", "builder()"].concat(),
            ["RustlsConfig::", "from_pem"].concat(),
        ];
        let mut hits = Vec::new();
        for needle in &forbidden {
            for (at, _) in code.match_indices(needle) {
                let func = crate::start_census_tests::enclosing_fn(code, at);
                hits.push(format!("{file}:{func} ({needle})"));
            }
        }
        hits
    }

    #[test]
    fn every_product_reqwest_and_tls_builder_uses_elastos_provider() {
        let mut hits = Vec::new();
        for (file, text) in &crate::start_census_tests::production_sources() {
            if !file.starts_with("elastos-server/src/")
                || file == "elastos-server/src/tls_provider.rs"
            {
                continue;
            }
            let code = crate::start_census_tests::code_only(text);
            hits.extend(raw_tls_or_reqwest_sites(file, &code));
        }

        let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates directory");
        for crate_name in ["elastos-storage", "elastos-tls"] {
            let mut files = Vec::new();
            collect_rs_files(&crates_dir.join(crate_name).join("src"), &mut files);
            files.sort();
            for path in files {
                let rel = path
                    .strip_prefix(crates_dir)
                    .expect("under crates dir")
                    .to_string_lossy()
                    .replace('\\', "/");
                let raw = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
                    .replace("\r\n", "\n");
                let prod = crate::start_census_tests::without_test_items(&raw);
                let code = crate::start_census_tests::code_only(&prod);
                hits.extend(raw_tls_or_reqwest_sites(&rel, &code));
            }
        }

        assert!(
            hits.is_empty(),
            "production code builds reqwest/rustls without explicit ElastOS provider: {hits:#?}"
        );
    }

    #[test]
    fn reqwest_and_tls_census_catches_raw_builders() {
        let sample = [
            "fn a() { let _ = reqwest::",
            "Client::new(); }\n",
            "fn b() { let _ = reqwest::",
            "Client::builder().build(); }\n",
            "fn c() { let _ = reqwest::",
            "get(url); }\n",
            "fn d() { let _ = reqwest::blocking::",
            "Client::new(); }\n",
            "fn e() { let _ = reqwest::blocking::",
            "Client::builder().build(); }\n",
            "fn f() { let _ = reqwest::blocking::",
            "get(url); }\n",
            "fn g() { let _ = ServerConfig::",
            "builder(); }\n",
            "fn h() { let _ = ClientConfig::",
            "builder(); }\n",
            "fn i() { let _ = RustlsConfig::",
            "from_pem_file(a, b); }\n",
        ]
        .concat();
        let code = crate::start_census_tests::code_only(&sample);
        let hits = raw_tls_or_reqwest_sites("sample.rs", &code);
        assert_eq!(hits.len(), 9, "{hits:#?}");
    }

    #[test]
    fn main_initializes_tracing_before_installing_process_provider() {
        use crate::start_census_tests::enclosing_fn;

        let sources = crate::start_census_tests::production_sources();
        let main_src = sources
            .get("elastos-server/src/main.rs")
            .expect("main.rs in production sources");
        let main_code = crate::start_census_tests::code_only(main_src);

        let fmt_sites: Vec<usize> = main_code
            .match_indices("tracing_subscriber::fmt()")
            .map(|(at, _)| at)
            .filter(|&at| enclosing_fn(&main_code, at) == "run")
            .collect();
        assert_eq!(fmt_sites.len(), 1);
        let init_offset = main_code[fmt_sites[0]..]
            .find(".init();")
            .expect("tracing_subscriber::fmt() chain ends with .init();");
        let tracing_init_end = fmt_sites[0] + init_offset + ".init();".len();

        let install_sites: Vec<usize> = main_code
            .match_indices("install_process_provider()?")
            .map(|(at, _)| at)
            .filter(|&at| enclosing_fn(&main_code, at) == "run")
            .collect();
        assert_eq!(install_sites.len(), 1);
        assert!(
            tracing_init_end < install_sites[0],
            "tracing subscriber .init() must run before install_process_provider()?"
        );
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
