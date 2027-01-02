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
//!
//! Residual `ring` path: `iroh-mdns-address-lookup` (via `iroh` default
//! features) and `iroh-relay`'s server feature still enable `iroh/tls-ring` in
//! the resolved feature graph, so the DNS-over-HTTPS resolver path
//! (`n0-dns-resolver` via `iroh-dns/tls-ring`) still uses `ring` without ML-KEM, while [`process_provider`] on `Endpoint::builder`
//! overrides QUIC and `iroh-relay` TLS. Follow-up: switch when `iroh` exposes a
//! `ring`-free DNS feature. Until then, `elastos/Cargo.lock` is checked by test
//! so only the allowlisted packages may depend on `ring`.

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
/// provider and webpki root store. It follows the proxy settings of this
/// computer and redirects, so it is for the addresses of other computers only.
pub fn reqwest_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().use_preconfigured_tls(reqwest_client_config())
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_LOOKUP: std::cell::Cell<crate::named_addresses::Lookup> =
        const { std::cell::Cell::new(crate::named_addresses::system_lookup) };
}

/// Looks a name up and admits its public addresses only.
pub(crate) fn listed_names() -> crate::named_addresses::CheckedNames {
    crate::named_addresses::CheckedNames {
        is_public: elastos_common::public_ip::is_public_ip,
        #[cfg(not(test))]
        lookup: crate::named_addresses::system_lookup,
        #[cfg(test)]
        lookup: TEST_LOOKUP.get(),
    }
}

/// For a request to an address on the owner's web access list: no proxy, no
/// other address than the one asked for, and a name only where it is public.
pub(crate) fn listed_address_client_builder() -> reqwest::ClientBuilder {
    reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(listed_names()))
}

/// For a request of Home to a program of its own on this computer, which often
/// carries one of Home's tokens. It goes there directly: through no proxy of
/// this computer's settings, and to no address that an answer names.
pub fn reqwest_loopback_client_builder() -> reqwest::ClientBuilder {
    #[cfg(test)]
    LOOPBACK_CLIENTS.set(LOOPBACK_CLIENTS.get() + 1);
    reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
}

/// One client of [`reqwest_loopback_client_builder`] for the short looks that
/// Home repeats while it is open. Each look has two seconds and a connection of
/// its own, as with a client made for that look alone.
pub(crate) fn short_loopback_client() -> reqwest::Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(2))
        .pool_max_idle_per_host(0)
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

#[cfg(test)]
thread_local! {
    /// How many loopback clients this thread began to make.
    pub(crate) static LOOPBACK_CLIENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Returns a `reqwest::blocking::ClientBuilder` preconfigured with the ElastOS
/// aws-lc-rs provider and webpki root store.
pub fn reqwest_blocking_client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder().use_preconfigured_tls(reqwest_client_config())
}

/// `reqwest_loopback_client_builder` for a thread that may wait.
pub fn reqwest_blocking_loopback_client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest_blocking_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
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
    use sha2::Digest;

    use super::{
        hybrid_kx_enabled, install_process_provider, kx_names, process_provider, provider_for,
        reqwest_blocking_loopback_client_builder, reqwest_client_builder,
        reqwest_client_builder_with_ca_pem, reqwest_client_config_for,
        reqwest_loopback_client_builder, same_provider, selected_provider,
        verify_installed_default, webpki_root_store,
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
        use elastos_common::test_process::TestCommand as _;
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
        let output = command
            .test_output()
            .unwrap_or_else(|error| panic!("isolated tls_provider test: {error}"));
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
                let _guard =
                    crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);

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
        let outcome = handshake_with_details(provider_for(true), provider_for(true));
        let expected = vec![NamedGroup::X25519MLKEM768];
        assert_eq!(outcome.negotiated_group, NamedGroup::X25519MLKEM768);
        assert_eq!(outcome.client_started, expected);
        assert_eq!(outcome.server_completed, expected);
        assert_eq!(outcome.client_hello_count, 1);
        assert!(!outcome.saw_hello_retry_request);
        assert!(outcome.initial_client_flight_bytes > 1200);
    }

    #[test]
    fn x25519_client_falls_back_with_hybrid_server() {
        let mut client = provider_for(true);
        client.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        let outcome = handshake_with_details(client, provider_for(true));
        assert_eq!(outcome.negotiated_group, NamedGroup::X25519);
        assert_eq!(outcome.client_hello_count, 1);
        assert!(!outcome.saw_hello_retry_request);
    }

    #[test]
    fn tls13_hello_retry_request_completes_when_server_requires_secp256r1() {
        // Hybrid client sends X25519MLKEM768 and X25519 shares in ClientHello1,
        // so a classical server offering X25519 completes without a retry.
        let direct = handshake_with_details(provider_for(true), provider_for(false));
        let hybrid_only = vec![NamedGroup::X25519MLKEM768];
        assert_eq!(direct.negotiated_group, NamedGroup::X25519);
        assert_eq!(direct.client_started, hybrid_only);
        assert_eq!(direct.server_completed, vec![NamedGroup::X25519]);
        assert_eq!(direct.client_hello_count, 1);
        assert!(!direct.saw_hello_retry_request);

        // Restricting the server to SECP256R1 rejects both initial shares and
        // forces a real HelloRetryRequest before completing on SECP256R1.
        let mut server = provider_for(false);
        server.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::SECP256R1];
        let retried = handshake_with_details(provider_for(true), server);
        let expected_started = vec![NamedGroup::X25519MLKEM768, NamedGroup::secp256r1];
        let p256_only = vec![NamedGroup::secp256r1];
        assert_eq!(retried.negotiated_group, NamedGroup::secp256r1);
        assert_eq!(retried.client_started, expected_started);
        assert_eq!(retried.server_completed, p256_only);
        assert_eq!(retried.client_hello_count, 2);
        assert!(retried.saw_hello_retry_request);
    }

    #[derive(Clone, Default)]
    struct KxLog {
        started: Arc<Mutex<Vec<NamedGroup>>>,
        completed: Arc<Mutex<Vec<NamedGroup>>>,
    }

    impl KxLog {
        fn started_groups(&self) -> Vec<NamedGroup> {
            self.started.lock().expect("kx lock").clone()
        }

        fn completed_groups(&self) -> Vec<NamedGroup> {
            self.completed.lock().expect("kx lock").clone()
        }
    }

    #[derive(Debug)]
    struct RecordingKxGroup {
        inner: &'static dyn SupportedKxGroup,
        started: Arc<Mutex<Vec<NamedGroup>>>,
        completed: Arc<Mutex<Vec<NamedGroup>>>,
    }

    impl SupportedKxGroup for RecordingKxGroup {
        fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
            let active = self.inner.start()?;
            self.started
                .lock()
                .expect("recording kx lock")
                .push(self.inner.name());
            Ok(active)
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

    fn wrap_recording_provider(mut provider: CryptoProvider) -> (CryptoProvider, KxLog) {
        let log = KxLog::default();
        provider.kx_groups = provider
            .kx_groups
            .into_iter()
            .map(|inner| {
                let wrapped: &'static dyn SupportedKxGroup =
                    Box::leak(Box::new(RecordingKxGroup {
                        inner,
                        started: Arc::clone(&log.started),
                        completed: Arc::clone(&log.completed),
                    }));
                wrapped
            })
            .collect();
        (provider, log)
    }

    fn recording_provider(hybrid: bool) -> (Arc<CryptoProvider>, Arc<Mutex<Vec<NamedGroup>>>) {
        let (provider, log) = wrap_recording_provider(provider_for(hybrid));
        (Arc::new(provider), log.completed)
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

    struct QuicHandshakeOutcome {
        client_started: Vec<NamedGroup>,
        server_group: NamedGroup,
    }

    async fn quic_loopback_handshake(
        client_provider: CryptoProvider,
        server_provider: CryptoProvider,
    ) -> QuicHandshakeOutcome {
        const ALPN: &[u8] = b"elastos/pqc-tls-test/1";
        tokio::time::timeout(Duration::from_secs(10), async move {
            let (client_provider, client_kx) = wrap_recording_provider(client_provider);
            let (server_provider, server_kx) = wrap_recording_provider(server_provider);
            let server_provider = Arc::new(server_provider);
            let client_provider = Arc::new(client_provider);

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

            let groups = server_kx.completed_groups();
            assert_eq!(
                groups.len(),
                1,
                "expected exactly one server key exchange completion, got {groups:?}"
            );
            let client_started = client_kx.started_groups();
            assert!(
                !client_started.is_empty(),
                "expected client key exchange to record at least one started group"
            );
            QuicHandshakeOutcome {
                client_started,
                server_group: groups[0],
            }
        })
        .await
        .expect("loopback iroh QUIC handshake timed out")
    }

    #[tokio::test]
    async fn quic_handshake_negotiates_x25519mlkem768() {
        let hybrid_group = provider_for(true).kx_groups[0];
        let hybrid_kx = hybrid_group.start().expect("start hybrid kx");
        assert_eq!(hybrid_kx.group(), NamedGroup::X25519MLKEM768);
        let share_bytes = hybrid_kx.pub_key().len();
        assert!(
            share_bytes > 1200,
            "X25519MLKEM768 key share ({share_bytes} B) must exceed the 1200 B QUIC Initial MTU"
        );

        let client = provider_for(true);
        let server = provider_for(true);
        let outcome = quic_loopback_handshake(client, server).await;
        let group = outcome.server_group;
        println!("iroh_quic hybrid group={group:?}");
        let expected = vec![NamedGroup::X25519MLKEM768];
        assert_eq!(outcome.client_started, expected);
        assert_eq!(group, NamedGroup::X25519MLKEM768);
    }

    #[tokio::test]
    async fn quic_handshake_falls_back_when_peer_uses_classical_kill_switch() {
        // Hybrid client sends both X25519MLKEM768 and X25519 key shares in its
        // initial ClientHello, so a classical server selects X25519 directly.
        let h2c = quic_loopback_handshake(provider_for(true), provider_for(false)).await;
        let h2c_group = h2c.server_group;
        println!("iroh_quic hybrid_to_classical group={h2c_group:?}");
        assert_eq!(h2c.client_started, vec![NamedGroup::X25519MLKEM768]);
        assert_eq!(h2c_group, NamedGroup::X25519);

        // Classical client to hybrid server also negotiates X25519 directly.
        let c2h = quic_loopback_handshake(provider_for(false), provider_for(true)).await;
        let c2h_group = c2h.server_group;
        println!("iroh_quic classical_to_hybrid group={c2h_group:?}");
        assert_eq!(c2h.client_started, vec![NamedGroup::X25519]);
        assert_eq!(c2h_group, NamedGroup::X25519);
    }

    #[tokio::test]
    async fn quic_handshake_completes_hello_retry_request_when_server_requires_secp256r1() {
        let mut server = provider_for(false);
        server.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::SECP256R1];
        let hrr = quic_loopback_handshake(provider_for(true), server).await;
        let hrr_group = hrr.server_group;
        println!("iroh_quic hello_retry_request group={hrr_group:?}");
        let expected_started = vec![NamedGroup::X25519MLKEM768, NamedGroup::secp256r1];
        assert_eq!(hrr.client_started, expected_started);
        assert_eq!(hrr_group, NamedGroup::secp256r1);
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

    fn whole_words<'a>(code: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
        let part = |c: char| c.is_alphanumeric() || c == '_';
        code.match_indices(word)
            .map(|(at, _)| at)
            .filter(move |at| {
                !code[..*at].ends_with(part) && !code[at + word.len()..].starts_with(part)
            })
    }

    /// The places where code makes a reqwest client of its own: by the full
    /// path, or by a shorter name that `use` or `type` gives it.
    fn own_reqwest_clients(code: &str) -> Vec<usize> {
        let name_end = |c: char| !(c.is_alphanumeric() || c == '_');
        let own = |at: &usize| {
            let start = code[..*at].rfind([';', '}']).map_or(0, |end| end + 1);
            let statement = &code[start..*at];
            let renames = ["use", "type", "extern"].iter().any(|word| {
                whole_words(statement, word).any(|named| !statement[named..].contains('('))
            });
            let mut path = Vec::new();
            let mut rest = code[at + "reqwest".len()..].trim_start();
            while let Some(next) = rest.strip_prefix("::") {
                let next = next.trim_start();
                let end = next.find(name_end).unwrap_or(next.len());
                path.push(&next[..end]);
                rest = next[end..].trim_start();
            }
            // `<reqwest::Client as Default>::default()`.
            let as_type = statement
                .trim_end()
                .strip_suffix('<')
                .is_some_and(|before| {
                    !before
                        .trim_end()
                        .ends_with(|c: char| !name_end(c) || c == ':')
                });
            if path.first() == Some(&"blocking") {
                path.remove(0);
            }
            match path[..] {
                [] | [""] => renames,
                ["get", ..] => true,
                ["Client" | "ClientBuilder"] => renames || as_type,
                ["Client" | "ClientBuilder", ..] => true,
                _ => false,
            }
        };
        whole_words(code, "reqwest").filter(own).collect()
    }

    fn raw_tls_or_reqwest_sites(file: &str, code: &str) -> Vec<String> {
        let forbidden = [
            ["ServerConfig::", "builder()"].concat(),
            ["ClientConfig::", "builder()"].concat(),
            ["RustlsConfig::", "from_pem"].concat(),
        ];
        let mut hits = Vec::new();
        for at in own_reqwest_clients(code) {
            let func = crate::start_census_tests::enclosing_fn(code, at);
            hits.push(format!("{file}:{func} (reqwest)"));
        }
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

    /// The builders that follow the proxy settings of this computer and the
    /// address that an answer names serve the addresses of other computers. A
    /// client for Home itself comes from one of the loopback builders, and every
    /// other client is counted here, whatever is called on it.
    #[test]
    fn only_requests_to_other_computers_follow_the_proxy_settings() {
        const SELF: &str = "elastos-server/src/tls_provider.rs";
        let mut for_others = std::collections::BTreeMap::new();
        let mut through_a_proxy = std::collections::BTreeMap::new();
        let mut made_here = 0;
        let sources = crate::start_census_tests::production_sources();
        for (file, text) in &sources {
            if !file.starts_with("elastos-server/src/") {
                continue;
            }
            let code = crate::start_census_tests::code_only(text);
            if file == SELF {
                made_here = own_reqwest_clients(&code).len();
            }
            for name in [
                "reqwest_client_builder",
                "reqwest_blocking_client_builder",
                "reqwest_client_builder_with_ca_pem",
            ] {
                for at in whole_words(&code, name) {
                    if code[..at].ends_with("fn ") {
                        continue;
                    }
                    *for_others.entry(file.as_str()).or_insert(0) += 1;
                    let direct = code[at..]
                        .split_once(".build()")
                        .is_some_and(|(settings, _)| settings.contains(".no_proxy()"));
                    if file != SELF && !direct {
                        *through_a_proxy.entry(file.as_str()).or_insert(0) += 1;
                    }
                }
            }
        }
        // The peer attestation service, and the six services that the operator
        // of a storage node names by their address.
        let named_by_an_operator = [
            ("elastos-server/src/carrier.rs", 1),
            ("elastos-server/src/content.rs", 6),
        ];
        assert_eq!(through_a_proxy, named_by_an_operator.into());
        // AI services and web gateways: checked addresses, without a proxy. The
        // two loopback builders and the one for the owner's web access list
        // stand on the general ones.
        let mut expected = std::collections::BTreeMap::from([
            ("elastos-server/src/api/model_provider_egress.rs", 2),
            ("elastos-server/src/carrier_web_gateway_policy.rs", 2),
            (SELF, 3),
        ]);
        expected.extend(named_by_an_operator);
        assert_eq!(for_others, expected);
        assert_eq!(made_here, 3, "the three general builders of {SELF}");
    }

    /// Both loopback clients, in a process whose settings name a proxy.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_to_home_itself_passes_no_proxy_and_follows_no_answer() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const HOME: &str = "ELASTOS_TEST_LOOPBACK_HOME";
        if let Ok(home) = std::env::var(HOME) {
            let direct = reqwest_loopback_client_builder().build().unwrap();
            for (path, status) in [("token", 200), ("moved", 307)] {
                let answer = direct.get(format!("{home}/{path}")).send().await.unwrap();
                assert_eq!(answer.status(), status);
                let url = format!("{home}/{path}");
                let waited = tokio::task::spawn_blocking(move || {
                    let client = reqwest_blocking_loopback_client_builder().build().unwrap();
                    client.get(url).send().unwrap().status()
                });
                assert_eq!(waited.await.unwrap(), status);
            }
            // The settings of this process do reach a client that follows them.
            let through = reqwest_client_builder().build().unwrap();
            let answer = through.get(format!("{home}/token")).send().await.unwrap();
            assert_eq!(answer.status(), 502);
            return;
        }
        async fn serve(app: axum::Router) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            url
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        let proxy = serve(axum::Router::new().fallback(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async { axum::http::StatusCode::BAD_GATEWAY }
        }))
        .await;
        let elsewhere = axum::response::Redirect::temporary(&proxy);
        let home = serve(
            axum::Router::new()
                .route("/token", axum::routing::get(|| async { "" }))
                .route("/moved", axum::routing::get(|| async { elsewhere })),
        )
        .await;
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "tls_provider::tests::a_request_to_home_itself_passes_no_proxy_and_follows_no_answer",
        ]);
        for name in ["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"] {
            child.env(name, &proxy);
        }
        for name in ["no_proxy", "NO_PROXY", "REQUEST_METHOD"] {
            child.env_remove(name);
        }
        let output = tokio::time::timeout(
            elastos_common::test_process::LIMIT,
            child.env(HOME, home).kill_on_drop(true).output(),
        )
        .await
        .unwrap_or_else(|_| panic!("loopback client test timed out"))
        .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "only the client that asks for it"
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

        // Each other way to a client of its own is one place.
        for own in [
            "fn a() { reqwest::Client::default(); }",
            "fn a() { reqwest::ClientBuilder::new(); }",
            "fn a() { reqwest::blocking::ClientBuilder::default(); }",
            "fn a() { list.map(reqwest::Client::new); }",
            "fn a() { reqwest\n    ::Client\n    ::new(); }",
            "fn a() { <reqwest::Client as Default>::default(); }",
            "use reqwest::Client;",
            "pub(crate) use reqwest::Client as Web;",
            "fn a() { use reqwest::blocking::Client; }",
            "use reqwest::blocking;",
            "use reqwest::{Client, Url};",
            "use reqwest::*;",
            "use reqwest as web;",
            "use {reqwest::Client, url::Url};",
            "extern crate reqwest as web;",
            "type Web = reqwest::Client;",
        ] {
            assert_eq!(own_reqwest_clients(own).len(), 1, "{own}");
        }
        for other in [
            "use reqwest::dns::{Addrs, Name};",
            "struct A { client: reqwest::Client }",
            "fn a(b: &reqwest::blocking::Client) -> Option<reqwest::Client> { c }",
            "fn a() { b.redirect(reqwest::redirect::Policy::none()); }",
            "fn a() { crate::tls_provider::reqwest_client_builder(); }",
        ] {
            assert!(own_reqwest_clients(other).is_empty(), "{other}");
        }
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

    #[derive(serde::Deserialize)]
    struct CargoLock {
        package: Vec<CargoLockPackage>,
    }

    #[derive(serde::Deserialize)]
    struct CargoLockPackage {
        name: String,
        version: String,
        #[serde(default)]
        dependencies: Vec<String>,
    }

    fn ring_dependents_in_lockfile(lock_toml: &str) -> (Vec<String>, Vec<String>) {
        let lock: CargoLock = toml::from_str(lock_toml).expect("parse Cargo.lock");
        let mut ring_versions = Vec::new();
        let mut dependents = Vec::new();
        for pkg in lock.package {
            if pkg.name == "ring" {
                ring_versions.push(pkg.version);
                continue;
            }
            let uses_ring = pkg
                .dependencies
                .iter()
                .any(|dep| dep.split_whitespace().next() == Some("ring"));
            if uses_ring {
                dependents.push(pkg.name);
            }
        }
        ring_versions.sort();
        dependents.sort();
        (ring_versions, dependents)
    }

    #[test]
    fn workspace_cargo_lock_limits_ring_to_documented_allowlist() {
        // Explicit allowlist of packages in elastos/Cargo.lock that still depend
        // on ring today. Any new crate (or duplicate crate version) pulling in
        // ring fails this test until reviewed or switched to aws-lc-rs.
        const ALLOWED_RING_DEPENDENTS: &[&str] = &[
            // The envelope and the sign-in of WalletConnect: ChaCha20-Poly1305,
            // HKDF and Ed25519, and no TLS. Its line to the relay is opened by
            // elastos-server with process_provider().
            "elastos-phone-wallet",
            // QUIC protocol crate under iroh; iroh/tls-ring enables rustls-ring
            // alongside rustls-aws-lc-rs while product Endpoint::builder calls
            // pass process_provider() explicitly.
            "noq-proto",
            // Transitive dependency of reqwest 0.12 -> quinn; HTTP/3 is off and
            // product reqwest clients pass reqwest_client_config() explicitly.
            "quinn-proto",
            // Local X.509 CA and leaf certificate generation in elastos-tls and
            // test fixtures (certificate signing, not a TLS handshake provider).
            // rcgen 0.13.
            "rcgen",
            // rcgen 0.14 under the v2.0.2 Carrier relay server (iroh-relay's
            // server feature and tokio-rustls-acme): certificate generation,
            // not a TLS handshake provider. The relay's own ServerConfig takes
            // process_provider() explicitly.
            "rcgen",
            // Workspace TLS crate; ring feature is unified by reqwest 0.12, ureq
            // (shell), and iroh/tls-ring while elastos-server installs and
            // passes the aws-lc-rs provider explicitly.
            "rustls",
            // Certificate verification under rustls; ring feature is unified by
            // the same crates alongside aws-lc-rs.
            "rustls-webpki",
            // ACME certificate support compiled in by iroh-relay's server
            // feature (v2.0.2 Carrier relay). The relay terminates TLS with a
            // configured certificate and process_provider(), not ACME.
            "tokio-rustls-acme",
            // Transitive dependency of iroh-relay; iroh/tls-ring enables ring
            // alongside aws-lc-rs while relay client TLS uses the endpoint's
            // explicit CryptoProvider.
            "tokio-websockets",
            // X.509 certificate parser pulled in by rcgen 0.13 in elastos-tls
            // (x509-parser 0.16).
            "x509-parser",
            // x509-parser 0.18, used directly by elastos-server (v2.0.2) and by
            // rcgen 0.14 / tokio-rustls-acme under the relay server.
            "x509-parser",
        ];

        let lock_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates directory")
            .parent()
            .expect("elastos workspace directory")
            .join("Cargo.lock");
        let lock_toml = std::fs::read_to_string(&lock_path)
            .unwrap_or_else(|err| panic!("read {}: {err}", lock_path.display()));
        let (ring_versions, dependents) = ring_dependents_in_lockfile(&lock_toml);
        let lock_display = lock_path.display();
        assert_eq!(
            ring_versions.len(),
            1,
            "expected a single ring package in {lock_display}, got {ring_versions:?}"
        );
        let expected: Vec<String> = ALLOWED_RING_DEPENDENTS
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        assert_eq!(
            dependents, expected,
            "unexpected ring dependents in {lock_display}"
        );
    }

    #[test]
    fn cargo_lock_ring_allowlist_catches_new_dependents_and_versioned_edges() {
        let sample = r#"
version = 4

[[package]]
name = "ring"
version = "0.17.14"

[[package]]
name = "ring"
version = "0.16.20"

[[package]]
name = "allowed-one"
version = "1.0.0"
dependencies = [
 "ring 0.17.14",
]

[[package]]
name = "allowed-two"
version = "1.0.0"
dependencies = [
 "ring 0.16.20 (registry+https://github.com/rust-lang/crates.io-index)",
]

[[package]]
name = "not-ring"
version = "1.0.0"
dependencies = [
 "keyring",
 "ring-like 0.1.0",
]

[[package]]
name = "rogue-user"
version = "0.1.0"
dependencies = [
 "ring",
]
"#;
        let (versions, dependents) = ring_dependents_in_lockfile(sample);
        let expected = vec!["allowed-one", "allowed-two", "rogue-user"];
        assert_eq!(versions, vec!["0.16.20", "0.17.14"]);
        assert_eq!(dependents, expected);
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

    struct TlsHandshakeOutcome {
        negotiated_group: NamedGroup,
        client_started: Vec<NamedGroup>,
        server_completed: Vec<NamedGroup>,
        client_hello_count: usize,
        initial_client_flight_bytes: usize,
        saw_hello_retry_request: bool,
    }

    struct WireHandshakeStats {
        client_hello_count: usize,
        initial_client_flight_bytes: usize,
        saw_hello_retry_request: bool,
    }

    fn handshake_with_details(
        client_provider: CryptoProvider,
        server_provider: CryptoProvider,
    ) -> TlsHandshakeOutcome {
        let (client_provider, client_kx) = wrap_recording_provider(client_provider);
        let (server_provider, server_kx) = wrap_recording_provider(server_provider);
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
        let wire = complete_handshake(&mut client, &mut server);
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
        TlsHandshakeOutcome {
            negotiated_group: client_group,
            client_started: client_kx.started_groups(),
            server_completed: server_kx.completed_groups(),
            client_hello_count: wire.client_hello_count,
            initial_client_flight_bytes: wire.initial_client_flight_bytes,
            saw_hello_retry_request: wire.saw_hello_retry_request,
        }
    }

    fn localhost_identity() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
        let key = rcgen::KeyPair::generate().expect("localhost key");
        let params = rcgen::CertificateParams::new(vec!["localhost".to_string()])
            .expect("localhost certificate parameters");
        let cert = params.self_signed(&key).expect("localhost certificate");
        let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        (cert.der().clone(), private)
    }

    fn complete_handshake(
        client: &mut ClientConnection,
        server: &mut ServerConnection,
    ) -> WireHandshakeStats {
        let hrr_random = sha2::Sha256::digest(b"HelloRetryRequest");
        assert_eq!(&hrr_random[..4], &[0xcf, 0x21, 0xad, 0x74]);
        let mut client_hello_count = 0usize;
        let mut initial_client_flight_bytes = 0usize;
        let mut saw_hello_retry_request = false;
        for _ in 0..8 {
            let from_client = drain_client(client);
            let from_server = drain_server(server);
            if from_client.is_empty() && from_server.is_empty() {
                assert!(!client.is_handshaking(), "client handshake stalled");
                assert!(!server.is_handshaking(), "server handshake stalled");
                return WireHandshakeStats {
                    client_hello_count,
                    initial_client_flight_bytes,
                    saw_hello_retry_request,
                };
            }
            if !from_client.is_empty() {
                if initial_client_flight_bytes == 0 {
                    initial_client_flight_bytes = from_client.len();
                }
                client_hello_count += count_plaintext_client_hellos(&from_client);
                push_server(server, &from_client);
            }
            if !from_server.is_empty() {
                if contains_hello_retry_request(&from_server, hrr_random.as_slice()) {
                    saw_hello_retry_request = true;
                }
                push_client(client, &from_server);
            }
        }
        panic!("tls handshake did not finish");
    }

    fn count_plaintext_client_hellos(bytes: &[u8]) -> usize {
        let mut count = 0usize;
        let mut rest = bytes;
        while rest.len() >= 5 {
            let content_type = rest[0];
            let record_len = u16::from_be_bytes([rest[3], rest[4]]) as usize;
            let Some(fragment) = rest.get(5..5 + record_len) else {
                break;
            };
            if content_type == 0x16 && fragment.first() == Some(&0x01) {
                count += 1;
            }
            rest = &rest[5 + record_len..];
        }
        count
    }

    fn contains_hello_retry_request(bytes: &[u8], hrr_random: &[u8]) -> bool {
        let mut rest = bytes;
        while rest.len() >= 5 {
            let content_type = rest[0];
            let record_len = u16::from_be_bytes([rest[3], rest[4]]) as usize;
            let Some(fragment) = rest.get(5..5 + record_len) else {
                break;
            };
            if content_type == 0x16
                && fragment.first() == Some(&0x02)
                && fragment.get(6..38) == Some(hrr_random)
            {
                return true;
            }
            rest = &rest[5 + record_len..];
        }
        false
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
