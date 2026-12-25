//! TLS certificate management for the ElastOS runtime
//!
//! Generates a self-signed CA on first boot and creates leaf certificates
//! signed by that CA. Only `elastos serve --capsule` with a microVM serves
//! them. Home's own pages do not, so nobody has to trust the CA.

use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};

/// TLS file paths within the data directory
pub struct TlsPaths {
    pub ca_cert: PathBuf,
    pub ca_key: PathBuf,
    pub leaf_cert: PathBuf,
    pub leaf_key: PathBuf,
}

impl TlsPaths {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            ca_cert: data_dir.join("ca.pem"),
            ca_key: data_dir.join("ca.key"),
            leaf_cert: data_dir.join("tls.pem"),
            leaf_key: data_dir.join("tls.key"),
        }
    }
}

/// Load or create the TLS configuration.
///
/// Returns an `axum_server::tls_rustls::RustlsConfig` built with `provider`
/// rather than the process-wide global default. On first boot, generates a CA
/// and leaf cert. On subsequent boots, reuses the CA and regenerates the leaf
/// cert if IPs changed, it ends soon, or its two files cannot be used together.
pub async fn load_or_create_tls_config(
    data_dir: &Path,
    provider: std::sync::Arc<tokio_rustls::rustls::crypto::CryptoProvider>,
) -> anyhow::Result<axum_server::tls_rustls::RustlsConfig> {
    fs::create_dir_all(data_dir)?;
    let paths = TlsPaths::new(data_dir);

    // Ensure CA exists
    let (ca_cert_pem, ca_key_pem) = ensure_ca(&paths)?;

    // Detect current IPs for SANs
    let ips = detect_ips();
    tracing::info!(
        "Detected IPs for TLS cert: {:?}",
        ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>()
    );

    // Check if leaf cert needs regeneration
    let build = || build_server_config(&paths.leaf_cert, &paths.leaf_key, provider.clone());
    let reused = if needs_regeneration(&paths.leaf_cert, &ips) {
        None
    } else {
        build().ok()
    };

    let mut server_config = if let Some(config) = reused {
        tracing::info!("Reusing existing TLS leaf certificate");
        config
    } else {
        tracing::info!("Generating TLS leaf certificate...");
        generate_leaf_cert(&paths, &ca_cert_pem, &ca_key_pem, &ips, now())?;
        // Store IPs for change detection
        let mut ip_strs: Vec<String> = ips.iter().map(|ip| ip.to_string()).collect();
        ip_strs.sort();
        fs::write(paths.leaf_cert.with_extension("ips"), ip_strs.join(","))?;
        tracing::info!(
            "TLS leaf certificate written to {}",
            paths.leaf_cert.display()
        );
        build()?
    };
    server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let config =
        axum_server::tls_rustls::RustlsConfig::from_config(std::sync::Arc::new(server_config));

    Ok(config)
}

fn build_server_config(
    cert_path: &Path,
    key_path: &Path,
    provider: std::sync::Arc<tokio_rustls::rustls::crypto::CryptoProvider>,
) -> anyhow::Result<tokio_rustls::rustls::ServerConfig> {
    use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};

    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| anyhow::anyhow!("failed to read cert PEM {}: {e}", cert_path.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("failed to parse cert PEM: {e}"))?;
    let key: PrivateKeyDer<'static> = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| anyhow::anyhow!("failed to read/parse key PEM {}: {e}", key_path.display()))?;

    let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(config)
}

/// Writes a certificate and its key. The old key goes first, so a stop on the
/// way leaves no key or a cut one, and the next start makes both files again.
fn write_pair(cert_path: &Path, cert: &str, key_path: &Path, key: &str) -> std::io::Result<()> {
    match fs::remove_file(key_path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::write(cert_path, cert)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(key_path)?.write_all(key.as_bytes())
}

/// Ensure the CA certificate and key exist. Creates them if not, or if one of
/// them holds something else.
fn ensure_ca(paths: &TlsPaths) -> anyhow::Result<(String, String)> {
    if paths.ca_cert.exists() && paths.ca_key.exists() {
        let cert_pem = fs::read_to_string(&paths.ca_cert)?;
        let key_pem = fs::read_to_string(&paths.ca_key)?;
        if KeyPair::from_pem(&key_pem).is_ok()
            && CertificateParams::from_ca_cert_pem(&cert_pem).is_ok()
        {
            tracing::info!("Loaded existing CA from {}", paths.ca_cert.display());
            return Ok((cert_pem, key_pem));
        }
    }

    tracing::info!("Generating new ElastOS CA certificate...");

    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "ElastOS CA");
    params
        .distinguished_name
        .push(DnType::OrganizationName, "ElastOS");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);

    // 10-year validity
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now;
    params.not_after = now + time::Duration::days(3650);

    let key_pair = KeyPair::generate()?;
    let cert = params.self_signed(&key_pair)?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    write_pair(&paths.ca_cert, &cert_pem, &paths.ca_key, &key_pem)?;

    tracing::info!("CA certificate written to {}", paths.ca_cert.display());

    Ok((cert_pem, key_pem))
}

fn now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}

/// A start makes a new leaf certificate when the old one has less time left.
const RENEW_BEFORE_END: time::Duration = time::Duration::days(30);

/// Generate a leaf certificate signed by the CA, valid from `now`.
fn generate_leaf_cert(
    paths: &TlsPaths,
    ca_cert_pem: &str,
    ca_key_pem: &str,
    ips: &[IpAddr],
    now: time::OffsetDateTime,
) -> anyhow::Result<()> {
    // Reconstruct CA from stored PEM
    let ca_key = KeyPair::from_pem(ca_key_pem)?;
    let ca_params = CertificateParams::from_ca_cert_pem(ca_cert_pem)?;
    let ca_cert = ca_params.self_signed(&ca_key)?;

    // Build leaf cert params
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "ElastOS Runtime");
    params
        .distinguished_name
        .push(DnType::OrganizationName, "ElastOS");
    params.is_ca = IsCa::NoCa;

    // 1-year validity
    params.not_before = now;
    params.not_after = now + time::Duration::days(365);

    // SANs: localhost + all detected IPs
    let mut sans = vec![SanType::DnsName("localhost".try_into()?)];
    for ip in ips {
        sans.push(SanType::IpAddress(*ip));
    }
    // Always include loopback
    let loopback_v4: IpAddr = "127.0.0.1".parse().unwrap();
    if !ips.contains(&loopback_v4) {
        sans.push(SanType::IpAddress(loopback_v4));
    }
    params.subject_alt_names = sans;

    let leaf_key = KeyPair::generate()?;
    let leaf_cert = params.signed_by(&leaf_key, &ca_cert, &ca_key)?;

    // Write leaf cert (include CA cert for chain)
    let leaf_pem = format!("{}{}", leaf_cert.pem(), ca_cert_pem);
    let leaf_key_pem = leaf_key.serialize_pem();

    write_pair(&paths.leaf_cert, &leaf_pem, &paths.leaf_key, &leaf_key_pem)?;
    Ok(())
}

/// Detect local IP addresses (LAN, Tailscale, etc.)
fn detect_ips() -> Vec<IpAddr> {
    let mut ips = Vec::new();

    // Parse /proc/net/fib_trie or use a simpler approach: read from ip command
    // For portability, try reading network interfaces
    if let Ok(output) = std::process::Command::new("/bin/hostname")
        .arg("-I")
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for part in stdout.split_whitespace() {
                if let Ok(ip) = part.parse::<IpAddr>() {
                    ips.push(ip);
                }
            }
        }
    }

    // Fallback: at minimum include loopback
    if ips.is_empty() {
        ips.push("127.0.0.1".parse().unwrap());
    }

    ips
}

/// Check if the leaf cert SANs match the current IPs and it stays valid.
/// Returns true if regeneration is needed.
fn needs_regeneration(cert_path: &Path, current_ips: &[IpAddr]) -> bool {
    // Simple approach: read the cert PEM and check if each IP is present as a string
    let cert_pem = match fs::read_to_string(cert_path) {
        Ok(pem) => pem,
        Err(_) => return true,
    };

    // Parse the cert to check SANs would require x509-parser crate.
    // Simple heuristic: check if the IPs file exists and matches.
    // We'll store the IP list alongside the cert for easy comparison.
    let ips_path = cert_path.with_extension("ips");
    let stored_ips = match fs::read_to_string(&ips_path) {
        Ok(s) => s,
        Err(_) => return true,
    };

    let mut current: Vec<String> = current_ips.iter().map(|ip| ip.to_string()).collect();
    current.sort();
    let current_str = current.join(",");

    if stored_ips.trim() != current_str {
        return true;
    }

    // The first certificate in the file is the leaf. One that cannot be read
    // is made again too.
    match CertificateParams::from_ca_cert_pem(&cert_pem) {
        Ok(leaf) => leaf.not_after - now() < RENEW_BEFORE_END,
        Err(_) => true,
    }
}

/// What a person needs to know about the CA certificate: nothing uses it that
/// they have to trust, and an earlier version may have told them to add it.
pub fn certificate_notice(data_dir: &Path) -> String {
    let ca = TlsPaths::new(data_dir).ca_cert;
    let place = if ca.exists() {
        format!("The certificate is {}\n", ca.display())
    } else {
        String::new()
    };
    format!(
        "{place}Home's pages do not use a certificate, so there is nothing to trust. \
         Only `elastos serve --capsule` uses one, for an app in a small virtual machine.\n\
         If you added \"ElastOS CA\" to the trusted certificates of this computer or a browser before, remove it there."
    )
}

/// Regenerate the leaf certificate (e.g., after IP change)
pub fn regenerate_leaf(data_dir: &Path) -> anyhow::Result<()> {
    let paths = TlsPaths::new(data_dir);

    if !paths.ca_cert.exists() || !paths.ca_key.exists() {
        anyhow::bail!("No CA certificate found. Run 'elastos serve' first to generate one.");
    }

    let ca_cert_pem = fs::read_to_string(&paths.ca_cert)?;
    let ca_key_pem = fs::read_to_string(&paths.ca_key)?;
    let ips = detect_ips();

    generate_leaf_cert(&paths, &ca_cert_pem, &ca_key_pem, &ips, now())?;

    // Store IPs for change detection
    let mut ip_strs: Vec<String> = ips.iter().map(|ip| ip.to_string()).collect();
    ip_strs.sort();
    fs::write(paths.leaf_cert.with_extension("ips"), ip_strs.join(","))?;

    println!("Leaf certificate regenerated with SANs:");
    println!("  localhost, 127.0.0.1");
    for ip in &ips {
        if ip.to_string() != "127.0.0.1" {
            println!("  {}", ip);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_ips_returns_at_least_loopback() {
        let ips = detect_ips();
        assert!(!ips.is_empty());
    }

    #[test]
    fn test_tls_paths() {
        let paths = TlsPaths::new(Path::new("/tmp/test"));
        assert_eq!(paths.ca_cert, PathBuf::from("/tmp/test/ca.pem"));
        assert_eq!(paths.ca_key, PathBuf::from("/tmp/test/ca.key"));
        assert_eq!(paths.leaf_cert, PathBuf::from("/tmp/test/tls.pem"));
        assert_eq!(paths.leaf_key, PathBuf::from("/tmp/test/tls.key"));
    }

    #[test]
    fn test_ca_generation_and_leaf_cert() {
        let dir = tempfile::tempdir().unwrap();
        let paths = TlsPaths::new(dir.path());

        // Generate CA
        let (ca_cert_pem, ca_key_pem) = ensure_ca(&paths).unwrap();
        assert!(ca_cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(ca_key_pem.contains("BEGIN PRIVATE KEY"));
        assert!(paths.ca_cert.exists());
        assert!(paths.ca_key.exists());

        // Generate leaf cert
        let ips = vec![
            "127.0.0.1".parse().unwrap(),
            "192.168.1.100".parse().unwrap(),
        ];
        generate_leaf_cert(&paths, &ca_cert_pem, &ca_key_pem, &ips, now()).unwrap();
        assert!(paths.leaf_cert.exists());
        assert!(paths.leaf_key.exists());

        // Leaf cert should contain both leaf and CA certs
        let leaf_pem = fs::read_to_string(&paths.leaf_cert).unwrap();
        assert_eq!(leaf_pem.matches("BEGIN CERTIFICATE").count(), 2);
    }

    /// The lines that a new certificate writes to the log.
    #[derive(Default)]
    struct Log(std::sync::Mutex<String>);

    impl tracing::Subscriber for Log {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Line<'a>(&'a mut String);
            impl tracing::field::Visit for Line<'_> {
                fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                    self.0.push_str(&format!("{value:?}\n"));
                }
            }
            event.record(&mut Line(&mut self.0.lock().unwrap()));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Home serves its pages without this certificate. So neither the log of
    /// the first start nor the command asks anybody to trust it.
    #[test]
    fn nobody_is_asked_to_trust_the_ca() {
        let dir = tempfile::tempdir().unwrap();
        let log = std::sync::Arc::new(Log::default());
        let before = certificate_notice(dir.path());
        // With one subscriber alone, a test on another thread could switch its
        // lines off (isolated_test_subscriber.rs in elastos-runtime).
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        tracing::subscriber::with_default(log.clone(), || {
            tracing::callsite::rebuild_interest_cache();
            ensure_ca(&TlsPaths::new(dir.path())).unwrap()
        });
        let log = log.0.lock().unwrap().clone();
        assert!(log.contains("CA certificate written to"), "{log}");
        let after = certificate_notice(dir.path());
        assert!(after.contains("ca.pem"), "{after}");
        for text in [&before, &after] {
            assert!(text.contains("there is nothing to trust"), "{text}");
        }
        for text in [&log, &before, &after] {
            for step in [
                "elastos tls trust",
                "sudo",
                "certutil",
                "add-trusted",
                "Import",
            ] {
                assert!(!text.contains(step), "{step}: {text}");
            }
        }
    }

    #[test]
    fn test_ca_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let paths = TlsPaths::new(dir.path());

        let (pem1, key1) = ensure_ca(&paths).unwrap();
        let (pem2, key2) = ensure_ca(&paths).unwrap();

        // Should reuse same CA
        assert_eq!(pem1, pem2);
        assert_eq!(key1, key2);
    }

    #[tokio::test]
    async fn a_start_renews_a_certificate_that_ends_soon() {
        let dir = tempfile::tempdir().unwrap();
        let paths = TlsPaths::new(dir.path());
        let provider =
            std::sync::Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
        let start = || load_or_create_tls_config(dir.path(), provider.clone());
        start().await.unwrap();
        let (ca_cert, ca_key) = ensure_ca(&paths).unwrap();
        // Made so many days ago; it is valid for 365.
        for (age, renewed) in [(300, false), (334, false), (336, true), (400, true)] {
            let made = now() - time::Duration::days(age);
            generate_leaf_cert(&paths, &ca_cert, &ca_key, &detect_ips(), made).unwrap();
            let before = fs::read_to_string(&paths.leaf_cert).unwrap();
            start().await.unwrap();
            let after = fs::read_to_string(&paths.leaf_cert).unwrap();
            assert_eq!(after != before, renewed, "{age} days");
            let leaf = CertificateParams::from_ca_cert_pem(&after).unwrap();
            assert!(leaf.not_after - now() > RENEW_BEFORE_END, "{age} days");
        }
        // The CA is the same one all the time.
        assert_eq!(fs::read_to_string(&paths.ca_cert).unwrap(), ca_cert);

        // A file that holds no certificate is made again as well.
        fs::write(&paths.leaf_cert, "-----BEGIN CERTIFICATE-----\n").unwrap();
        start().await.unwrap();
        let leaf = fs::read_to_string(&paths.leaf_cert).unwrap();
        CertificateParams::from_ca_cert_pem(&leaf).unwrap();
    }

    /// What a stop between or inside the writes of an earlier start can leave.
    #[tokio::test]
    async fn a_start_makes_a_pair_again_that_does_not_fit_together() {
        let provider =
            std::sync::Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
        let other_key = KeyPair::generate().unwrap().serialize_pem();
        for (name, left) in [
            ("tls.key", other_key.as_str()),
            ("tls.key", "-----BEGIN PRIVATE KEY-----\n"),
            ("tls.key", ""),
            ("tls.pem", ""),
            ("ca.key", ""),
            ("ca.pem", ""),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let start = || load_or_create_tls_config(dir.path(), provider.clone());
            start().await.unwrap();
            fs::write(dir.path().join(name), left).unwrap();
            // Only a start that makes a leaf certificate uses the CA.
            if name.starts_with("ca") {
                fs::remove_file(dir.path().join("tls.key")).unwrap();
            }
            if let Err(error) = start().await {
                panic!("{name} with {left:?}: {error}");
            }
            assert_ne!(fs::read_to_string(dir.path().join(name)).unwrap(), left);
        }
    }

    #[test]
    fn a_new_certificate_never_stands_beside_the_old_key() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = (dir.path().join("a.pem"), dir.path().join("a.key"));
        fs::write(&key, "old").unwrap();
        write_pair(&cert, "new", &key, "new").unwrap();
        assert_eq!(fs::read_to_string(&key).unwrap(), "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // The certificate cannot be written here, so the writes end there.
        write_pair(dir.path(), "newer", &key, "newer").unwrap_err();
        assert!(!key.exists());
    }

    #[tokio::test]
    async fn test_load_or_create_tls_config_creates_then_reloads_same_cert() {
        let dir = tempfile::tempdir().unwrap();
        let paths = TlsPaths::new(dir.path());
        let provider =
            std::sync::Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());

        let _first = load_or_create_tls_config(dir.path(), std::sync::Arc::clone(&provider))
            .await
            .expect("create initial TLS config");
        let ca_pem = fs::read_to_string(&paths.ca_cert).unwrap();
        let ca_key = fs::read_to_string(&paths.ca_key).unwrap();
        let leaf_pem = fs::read_to_string(&paths.leaf_cert).unwrap();
        let leaf_key = fs::read_to_string(&paths.leaf_key).unwrap();
        assert!(ca_pem.contains("BEGIN CERTIFICATE"));
        assert_eq!(leaf_pem.matches("BEGIN CERTIFICATE").count(), 2);

        let _reloaded = load_or_create_tls_config(dir.path(), provider)
            .await
            .expect("reload existing TLS config");
        assert_eq!(fs::read_to_string(&paths.ca_cert).unwrap(), ca_pem);
        assert_eq!(fs::read_to_string(&paths.ca_key).unwrap(), ca_key);
        assert_eq!(fs::read_to_string(&paths.leaf_cert).unwrap(), leaf_pem);
        assert_eq!(fs::read_to_string(&paths.leaf_key).unwrap(), leaf_key);
    }
}
