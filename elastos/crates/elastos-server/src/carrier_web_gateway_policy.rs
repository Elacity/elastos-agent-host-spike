//! Web gateway egress uses an unsigned, owner-only local policy file.
//! Home checks HTTPS origins at startup and the destination and hybrid TLS at dial time.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::Deserialize;
use url::Url;

const MAX_ALLOWLIST_ENTRIES: usize = 16;
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HTTPS_RULE: &str = "web gateway allow-list origins must be https:// hostnames without credentials, path, query, fragment, or an IP address";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WebGatewaySection {
    #[serde(default)]
    allowlist: Vec<RawEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    origin: String,
    gateway_did: String,
    #[serde(default)]
    spki_sha256_pins: Option<String>,
    #[serde(default)]
    peer_dids: Vec<String>,
}

/// A validated gateway origin with its identity and optional certificate pins.
#[derive(Debug, Clone)]
pub struct AllowlistEntry {
    pub(super) origin: Url,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) gateway_did: String,
    pub(super) pins: Option<super::relay::RelayPins>,
    pub(super) peer_dids: Vec<String>,
}

/// Empty or missing `[carrier.web_gateway]` disables egress. A malformed
/// allow-list fails closed so startup cannot ignore it.
pub fn load_from_data_dir(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, false)
}

#[cfg(test)]
pub(super) fn load_from_data_dir_for_fixture(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, true)
}

fn load_allowlist(data_dir: &Path, allow_loopback_fixture: bool) -> Result<Vec<AllowlistEntry>> {
    let table = crate::config_file::read_policy(data_dir, crate::config_file::PolicyRead::Gateway)?;
    parse_allowlist(&table, allow_loopback_fixture)
}

fn parse_allowlist(
    table: &toml::Table,
    allow_loopback_fixture: bool,
) -> Result<Vec<AllowlistEntry>> {
    let Some(web) = table
        .get("carrier")
        .and_then(|carrier| carrier.get("web_gateway"))
    else {
        return Ok(Vec::new());
    };
    let section: WebGatewaySection = web
        .clone()
        .try_into()
        .map_err(|error| anyhow::anyhow!("web gateway allow-list is invalid: {error}"))?;
    anyhow::ensure!(
        section.allowlist.len() <= MAX_ALLOWLIST_ENTRIES,
        "web gateway allow-list holds at most {MAX_ALLOWLIST_ENTRIES} entries"
    );
    let mut entries = Vec::with_capacity(section.allowlist.len());
    let mut seen = std::collections::BTreeSet::new();
    for raw in section.allowlist {
        let entry = validate_entry(raw, allow_loopback_fixture)?;
        anyhow::ensure!(
            seen.insert(entry.origin.as_str().to_owned()),
            "web gateway allow-list repeats an origin"
        );
        entries.push(entry);
    }
    Ok(entries)
}

fn validate_entry(raw: RawEntry, allow_loopback_fixture: bool) -> Result<AllowlistEntry> {
    // URL parsing normalizes away empty credentials, dot paths and extra slashes.
    // Check the original authority first, allowing just one optional root slash.
    let (scheme, authority) = raw
        .origin
        .split_once("://")
        .ok_or_else(|| anyhow::anyhow!("{HTTPS_RULE}"))?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    anyhow::ensure!(
        scheme.eq_ignore_ascii_case("https")
            && !authority.contains(['/', '\\', '@'])
            && !authority.ends_with(':')
            && !raw
                .origin
                .chars()
                .any(|c| c.is_whitespace() || c.is_control()),
        "{HTTPS_RULE}"
    );
    let origin = Url::parse(&raw.origin).map_err(|_| anyhow::anyhow!("{HTTPS_RULE}"))?;
    anyhow::ensure!(
        origin.query().is_none() && origin.fragment().is_none(),
        "{HTTPS_RULE}"
    );
    let host = match origin.host() {
        Some(url::Host::Domain(name)) if rustls::pki_types::DnsName::try_from(name).is_ok() => {
            name.to_owned()
        }
        Some(url::Host::Ipv4(ip)) if allow_loopback_fixture && ip.is_loopback() => ip.to_string(),
        Some(url::Host::Ipv6(ip)) if allow_loopback_fixture && ip.is_loopback() => ip.to_string(),
        _ => anyhow::bail!("{HTTPS_RULE}"),
    };
    anyhow::ensure!(
        super::did_to_public_key(&raw.gateway_did).is_some(),
        "web gateway allow-list gateway_did must be one canonical Ed25519 did:key"
    );
    for peer in &raw.peer_dids {
        anyhow::ensure!(
            super::did_to_public_key(peer).is_some(),
            "web gateway allow-list peer_dids must be canonical Ed25519 did:key values"
        );
    }
    let pins = raw
        .spki_sha256_pins
        .as_deref()
        .map(super::relay::RelayPins::parse)
        .transpose()
        .context("web gateway allow-list spki_sha256_pins is invalid")?;
    let port = origin
        .port_or_known_default()
        .ok_or_else(|| anyhow::anyhow!("{HTTPS_RULE}"))?;
    Ok(AllowlistEntry {
        origin,
        host,
        port,
        gateway_did: raw.gateway_did,
        pins,
        peer_dids: raw.peer_dids,
    })
}

/// Resolve and check the destination immediately before dialing this entry's origin.
pub async fn build_pinned_gateway_client(
    entry: &AllowlistEntry,
    test_ca_pem: Option<&str>,
) -> Result<reqwest::Client> {
    anyhow::ensure!(
        super::did_to_public_key(&entry.gateway_did).is_some()
            && entry
                .peer_dids
                .iter()
                .all(|did| super::did_to_public_key(did).is_some()),
        "web gateway allow-list identities must stay canonical Ed25519 did:key values"
    );
    let fixture = cfg!(test) && test_ca_pem.is_some();
    anyhow::ensure!(
        test_ca_pem.is_none() || cfg!(test),
        "fixture CA certificates are reserved for tests"
    );
    let addresses = resolve_checked_addresses(entry, fixture).await?;
    let config = tls_config(entry.pins, test_ca_pem)?;
    let builder = match test_ca_pem {
        Some(pem) => crate::tls_provider::reqwest_client_builder_with_ca_pem(pem)?,
        None => crate::tls_provider::reqwest_client_builder(),
    };
    #[cfg(test)]
    let builder = tests::untrusted_defaults(builder);
    builder
        .use_preconfigured_tls(config)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&entry.host, &addresses)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("web gateway client")
}

async fn resolve_checked_addresses(
    entry: &AllowlistEntry,
    fixture: bool,
) -> Result<Vec<SocketAddr>> {
    let addresses: Vec<SocketAddr> = tokio::time::timeout(
        DNS_TIMEOUT,
        tokio::net::lookup_host((entry.host.as_str(), entry.port)),
    )
    .await
    .context("web gateway hostname lookup timed out")?
    .context("web gateway hostname lookup failed")?
    .collect();
    anyhow::ensure!(
        !addresses.is_empty(),
        "web gateway hostname lookup returned no addresses"
    );
    if fixture {
        anyhow::ensure!(
            addresses.iter().all(|address| address.ip().is_loopback()),
            "web gateway fixture addresses must be loopback"
        );
    } else {
        anyhow::ensure!(
            addresses
                .iter()
                .all(|address| super::is_public_ip(address.ip())),
            "web gateway hostname resolved to a non-public address"
        );
    }
    Ok(addresses)
}

fn tls_config(
    pins: Option<super::relay::RelayPins>,
    test_ca_pem: Option<&str>,
) -> Result<rustls::ClientConfig> {
    let roots = roots_for(test_ca_pem)?;
    let mut config = crate::tls_provider::reqwest_client_config_for(
        crate::tls_provider::process_provider(),
        roots.clone(),
    );
    if let Some(pins) = pins {
        let inner = rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            crate::tls_provider::process_provider(),
        )
        .build()
        .context("web gateway TLS verifier")?;
        config
            .dangerous()
            .set_certificate_verifier(Arc::new(PinnedGatewayCert { inner, pins }));
    }
    Ok(config)
}

fn roots_for(test_ca_pem: Option<&str>) -> Result<rustls::RootCertStore> {
    match test_ca_pem {
        #[cfg(test)]
        Some(pem) => roots_from_pem(pem),
        #[cfg(not(test))]
        Some(_) => anyhow::bail!("fixture CA certificates are reserved for tests"),
        None => Ok(crate::tls_provider::webpki_root_store()),
    }
}

#[cfg(test)]
fn roots_from_pem(ca_pem: &str) -> Result<rustls::RootCertStore> {
    use rustls::pki_types::pem::PemObject as _;
    let mut roots = rustls::RootCertStore::empty();
    let mut added = 0usize;
    for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        let cert = cert.context("invalid fixture CA certificate")?;
        roots
            .add(cert)
            .map_err(|error| anyhow::anyhow!("invalid fixture CA certificate: {error}"))?;
        added += 1;
    }
    anyhow::ensure!(
        added > 0,
        "fixture CA certificate PEM contains no certificates"
    );
    Ok(roots)
}

#[derive(Debug)]
struct PinnedGatewayCert {
    inner: Arc<dyn ServerCertVerifier>,
    pins: super::relay::RelayPins,
}

impl ServerCertVerifier for PinnedGatewayCert {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        self.inner
            .verify_server_cert(cert, chain, name, ocsp, now)?;
        if self.pins.accepts(cert) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "web gateway identity changed".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

#[cfg(test)]
pub(super) const OWNERSHIP_SUPPORTED: bool = cfg!(all(
    any(target_os = "macos", target_os = "linux"),
    not(elastos_unsupported_os_check)
));

#[cfg(test)]
pub(super) fn assert_unsupported(error: anyhow::Error) {
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        error.to_string(),
        "This system cannot verify web gateway file ownership"
    );
}

#[cfg(test)]
pub(super) fn write_config(dir: &Path, body: &str) {
    let path = dir.join("config.toml");
    #[cfg(unix)]
    crate::auth::atomic_write(&path, body.as_bytes()).unwrap();
    #[cfg(not(unix))]
    std::fs::write(path, body).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    // Keep origin, identity and TLS tests active even where the file loader
    // must refuse policy. Only the test parser gets the fixture in that case.
    fn test_entries(dir: &Path, fixture: bool) -> Result<Vec<AllowlistEntry>> {
        let result = if fixture {
            load_from_data_dir_for_fixture(dir)
        } else {
            load_from_data_dir(dir)
        };
        if OWNERSHIP_SUPPORTED {
            return result;
        }
        assert_unsupported(result.unwrap_err());
        parse_allowlist(&crate::config_file::read(dir)?, fixture)
    }

    fn sample_did(seed: u8) -> String {
        crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
    }

    #[test]
    fn missing_web_gateway_section_disables_egress() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_from_data_dir(dir.path()).unwrap().is_empty());
        write_config(dir.path(), "dev_mode = true\n");
        assert!(load_from_data_dir(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn http_and_ip_origins_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let did = sample_did(3);
        for origin in [
            "http://gateway.example",
            "https://127.0.0.1:8443",
            "https://user:pass@gateway.example",
            "https://gateway.example/path",
            "https://gateway.example?q=1",
        ] {
            write_config(
                dir.path(),
                &format!(
                    "[[carrier.web_gateway.allowlist]]\norigin = \"{origin}\"\ngateway_did = \"{did}\"\n"
                ),
            );
            let error = test_entries(dir.path(), false).unwrap_err().to_string();
            assert!(error.contains("https://"), "{origin}: {error}");
        }
    }

    fn gateway(origin: &str) -> String {
        format!(
            "[[carrier.web_gateway.allowlist]]\norigin = {origin:?}\ngateway_did = {:?}\n",
            sample_did(4)
        )
    }

    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        not(elastos_unsupported_os_check)
    ))]
    mod policy_file {
        use super::*;
        use std::fs::{self, Permissions};
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        fn policy(mode: u32) -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            write_config(dir.path(), &gateway("https://gateway.example"));
            fs::set_permissions(dir.path().join("config.toml"), Permissions::from_mode(mode))
                .unwrap();
            dir
        }

        fn refused(dir: &Path, reason: &str) {
            for load in [load_from_data_dir, load_from_data_dir_for_fixture] {
                let result = load(dir);
                assert!(result.is_err(), "egress admitted from {dir:?}");
                assert_eq!(result.unwrap_err().to_string(), reason);
            }
        }

        #[test]
        fn symlink_disables_egress() {
            let target = policy(0o600);
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("config.toml");
            symlink(target.path().join("config.toml"), &file).unwrap();
            refused(
                dir.path(),
                "Web gateway config.toml cannot be a symbolic link",
            );
            fs::remove_file(target.path().join("config.toml")).unwrap();
            refused(
                dir.path(),
                "Web gateway config.toml cannot be a symbolic link",
            );
        }

        #[test]
        fn shared_write_disables_egress() {
            for mode in [0o620, 0o602, 0o666] {
                refused(
                    policy(mode).path(),
                    "Only the Home user can have access to web gateway config.toml",
                );
            }
        }

        #[test]
        fn shared_read_disables_egress() {
            for mode in [0o640, 0o604, 0o644] {
                refused(
                    policy(mode).path(),
                    "Only the Home user can have access to web gateway config.toml",
                );
            }
        }

        #[test]
        fn settings_update_cannot_make_a_shared_policy_private() {
            let dir = policy(0o622);
            let result = crate::config_file::update(dir.path(), |_| Ok(()));
            assert!(result.is_err(), "a settings save admitted a shared policy");
            assert_eq!(
                result.unwrap_err().to_string(),
                "Only the Home user can have access to web gateway config.toml"
            );
            assert_eq!(
                fs::metadata(dir.path().join("config.toml"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o622
            );
            assert_eq!(
                fs::read_to_string(dir.path().join("config.toml")).unwrap(),
                gateway("https://gateway.example")
            );
            crate::config_file::update(dir.path(), |_| panic!("edit ran before refusal"))
                .unwrap_err();
        }

        #[test]
        fn settings_save_preserves_private_policy_and_unrelated_settings() {
            let dir = policy(0o600);
            let parent = tempfile::tempdir().unwrap();
            let home = parent.path().join("My Home: 🔑");
            symlink(dir.path(), &home).unwrap();
            crate::config_file::update(&home, |_| Ok(())).unwrap();
            assert_eq!(
                load_from_data_dir(&home).unwrap()[0].host,
                "gateway.example"
            );
            let file = home.join("config.toml");
            write_config(
                &home,
                "label = 'My Home: 🔑'\n[other.nested.settings]\nkey = 'value'",
            );
            fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
            crate::config_file::update(&home, |_| Ok(())).unwrap();
            let saved = crate::config_file::read(&home).unwrap();
            assert_eq!(saved["label"].as_str(), Some("My Home: 🔑"));
            assert_eq!(
                saved["other"]["nested"]["settings"]["key"].as_str(),
                Some("value")
            );
            assert!(load_from_data_dir(&home).unwrap().is_empty());
        }

        #[test]
        fn original_policy_and_size_limit_still_apply() {
            let dir = policy(0o400);
            let path = dir.path().join("config.toml");
            assert_eq!(load_from_data_dir(dir.path()).unwrap().len(), 1);
            let mut body = gateway("https://gateway.example") + "#";
            body.push_str(&"x".repeat(crate::config_file::MAX_CONFIG_BYTES as usize - body.len()));
            crate::auth::atomic_write(&path, body.as_bytes()).unwrap();
            assert_eq!(load_from_data_dir(dir.path()).unwrap().len(), 1);
            body.push('x');
            write_config(dir.path(), &body);
            refused(dir.path(), "config.toml exceeds size limit");
            assert_eq!(fs::read_to_string(path).unwrap(), body);
        }

        #[test]
        fn open_and_parse_errors_disable_egress() {
            let dir = policy(0o600);
            let file = dir.path().join("config.toml");
            let error = load_from_data_dir(&file).unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::NotADirectory
            );
            write_config(dir.path(), "[bad");
            assert!(load_from_data_dir(dir.path())
                .unwrap_err()
                .is::<toml::de::Error>());
        }

        #[test]
        fn directory_disables_egress() {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("config.toml")).unwrap();
            refused(dir.path(), "Web gateway config.toml must be a regular file");
        }

        #[tokio::test]
        async fn shared_policy_stops_startup_before_identity_or_state() {
            let dir = policy(0o602);
            let key = ed25519_dalek::SigningKey::from_bytes(&[112; 32]);
            let error = crate::carrier::start_carrier_node(&key, "invalid", dir.path().to_owned())
                .await
                .err()
                .expect("startup must stop before bind");
            assert_eq!(
                error.to_string(),
                "Only the Home user can have access to web gateway config.toml"
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            assert_eq!(
                fs::read_to_string(dir.path().join("config.toml")).unwrap(),
                gateway("https://gateway.example")
            );
        }
    }

    #[test]
    fn startup_admits_offline_gateways_without_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let body = gateway("https://localhost") + &gateway("https://offline.invalid");
        write_config(dir.path(), &body);
        let entries = test_entries(dir.path(), false).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            body
        );
    }

    #[test]
    fn only_bare_https_origins_are_admitted() {
        let dir = tempfile::tempdir().unwrap();
        for origin in [
            "",
            "https://",
            "https://.",
            "https://..",
            "https://a..example",
            "https://[::1]",
            "https://[2001:db8::1]",
            "https://gateway.example#",
            "https://gateway.example?",
            "https://gateway.example/.",
            "https://gateway.example/..",
            "https://gateway.example/path/../",
            "https://gateway.example/%2e",
            "https://gateway.example//",
            "https://gateway.example\\",
            "https:///gateway.example",
            "https:gateway.example",
            "https:gateway.example/path://other.example",
            "https://@gateway.example",
            "https://user@gateway.example",
            "https://:password@gateway.example",
            "https://gateway.example:bad",
            "https://gateway.example:",
            "https://gateway.example ",
            "https://gate\tway.example",
        ] {
            write_config(dir.path(), &gateway(origin));
            assert_eq!(
                test_entries(dir.path(), false).unwrap_err().to_string(),
                HTTPS_RULE,
                "{origin}"
            );
        }
    }

    #[test]
    fn allowlist_limits_and_canonical_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let mut body = String::from("label = 'My Home: 🔑'\n");
        for n in 0..16 {
            body.push_str(&gateway(&format!("HTTPS://MyGateways{n}.Example:443/")));
        }
        write_config(dir.path(), &body);
        let entries = test_entries(dir.path(), false).unwrap();
        assert_eq!(entries.len(), 16);
        assert_eq!(entries[0].origin.as_str(), "https://mygateways0.example/");
        body.push_str(&gateway("https://other.example"));
        write_config(dir.path(), &body);
        assert_eq!(
            test_entries(dir.path(), false).unwrap_err().to_string(),
            "web gateway allow-list holds at most 16 entries"
        );
        let duplicate =
            gateway("https://GATEWAY.EXAMPLE:443/") + &gateway("https://gateway.example");
        write_config(dir.path(), &duplicate);
        assert_eq!(
            test_entries(dir.path(), false).unwrap_err().to_string(),
            "web gateway allow-list repeats an origin"
        );
    }

    #[test]
    fn allowlist_rejects_unknown_keys_invalid_dids_and_pins() {
        let dir = tempfile::tempdir().unwrap();
        let base = gateway("https://gateway.example");
        for (body, key) in [
            (
                "[carrier.web_gateway]\nallowLists = []".to_owned(),
                "allowLists",
            ),
            (base.clone() + "gatewayDid = 'typo'", "gatewayDid"),
            (base.clone() + "PEER_DIDS = []", "PEER_DIDS"),
        ] {
            write_config(dir.path(), &body);
            let error = test_entries(dir.path(), false).unwrap_err().to_string();
            assert!(error.contains(&format!("unknown field `{key}`")), "{error}");
        }
        let pin = "aB".repeat(32);
        let peer = sample_did(5);
        let valid = format!("{base}peer_dids = [{peer:?}]\nspki_sha256_pins = '{pin}'\n");
        write_config(dir.path(), &valid);
        let entry = &test_entries(dir.path(), false).unwrap()[0];
        assert_eq!(entry.gateway_did, sample_did(4));
        assert_eq!(entry.peer_dids, std::slice::from_ref(&peer));
        assert_eq!(
            entry.pins,
            Some(super::super::relay::RelayPins::parse(&pin).unwrap())
        );
        for (body, cause) in [
            (
                valid.replace(&sample_did(4), "did:key:bad"),
                "gateway_did must be one canonical Ed25519 did:key",
            ),
            (
                valid.replace(&peer, "did:key:bad"),
                "peer_dids must be canonical Ed25519 did:key values",
            ),
            (valid.replace(&pin, "bad"), "spki_sha256_pins is invalid"),
            (
                valid.replace(&pin, &format!("{pin},{pin},{pin}")),
                "spki_sha256_pins is invalid",
            ),
        ] {
            write_config(dir.path(), &body);
            assert_eq!(
                test_entries(dir.path(), false).unwrap_err().to_string(),
                format!("web gateway allow-list {cause}")
            );
        }
    }

    #[tokio::test]
    async fn gateway_dial_rejects_localhost_without_fixture_ca() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), &gateway("https://localhost"));
        let entry = &test_entries(dir.path(), false).unwrap()[0];
        assert_eq!(
            build_pinned_gateway_client(entry, None)
                .await
                .unwrap_err()
                .to_string(),
            "web gateway hostname resolved to a non-public address"
        );
    }

    // Force both overrides to matter, without changing process-wide proxy or DNS settings.
    pub(super) fn untrusted_defaults(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        builder
            .proxy(reqwest::Proxy::all("http://127.0.0.1:1").unwrap())
            .resolve("localhost", "127.0.0.2:1".parse().unwrap())
    }

    fn tls_fixture() -> (tokio_rustls::TlsAcceptor, String, String) {
        use rustls::pki_types::PrivatePkcs8KeyDer;
        use sha2::Digest as _;

        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin = format!("{:x}", sha2::Sha256::digest(key_pair.public_key_der()));
        let server =
            rustls::ServerConfig::builder_with_provider(crate::tls_provider::process_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivatePkcs8KeyDer::from(key_pair.serialize_der()).into(),
                )
                .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        (acceptor, cert.pem(), pin)
    }

    #[tokio::test]
    async fn gateway_hybrid_tls_requires_both_trust_and_pin() {
        let (acceptor, pem, pin) = tls_fixture();
        let (_, other, _) = tls_fixture();
        let wrong = "00".repeat(32);
        for (ca, digest) in [(&pem, &pin), (&pem, &wrong), (&other, &pin)] {
            let pins = super::super::relay::RelayPins::parse(digest).unwrap();
            let config = tls_config(Some(pins), Some(ca)).unwrap();
            let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
            let (client, server) = tokio::io::duplex(8192);
            let name = ServerName::try_from("localhost").unwrap();
            let (result, accepted) = tokio::time::timeout(CONNECT_TIMEOUT, async {
                tokio::join!(connector.connect(name, client), acceptor.accept(server))
            })
            .await
            .unwrap();
            // The two self-signed certificates have the same subject but different keys.
            if ca != &pem {
                assert!(matches!(
                    result
                        .unwrap_err()
                        .get_ref()
                        .unwrap()
                        .downcast_ref::<rustls::Error>(),
                    Some(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::BadSignature
                    ))
                ));
            } else if digest != &pin {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "unexpected error: web gateway identity changed"
                );
            } else {
                let tls = result.unwrap();
                assert!(accepted.is_ok());
                assert_eq!(
                    tls.get_ref()
                        .1
                        .negotiated_key_exchange_group()
                        .unwrap()
                        .name(),
                    rustls::NamedGroup::X25519MLKEM768
                );
            }
        }
    }

    #[tokio::test]
    async fn gateway_tls_pins_addresses_bypasses_proxy_and_returns_redirect() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let (acceptor, pem, pin) = tls_fixture();
        for (digest, matches) in [(pin, true), ("00".repeat(32), false)] {
            let body = format!("{}spki_sha256_pins = '{digest}'\n", gateway(&origin));
            write_config(dir.path(), &body);
            let entry = &test_entries(dir.path(), false).unwrap()[0];
            let client = build_pinned_gateway_client(entry, Some(&pem))
                .await
                .unwrap();
            let serve = async {
                let (socket, _) = listener.accept().await.unwrap();
                let result = acceptor.accept(socket).await;
                if !matches {
                    assert!(result.is_err(), "server accepted a mismatched pin");
                    return;
                }
                let mut tls = result.unwrap();
                let group = tls
                    .get_ref()
                    .1
                    .negotiated_key_exchange_group()
                    .unwrap()
                    .name();
                assert_eq!(group, rustls::NamedGroup::X25519MLKEM768);
                let mut method = [0; 5];
                tls.read_exact(&mut method).await.unwrap();
                assert_eq!(&method, b"POST ");
                tls.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:0/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                tls.shutdown().await.unwrap();
            };
            // One connection per case. The outer 35 s deadline covers the client’s
            // 30 s request timeout, including its 5 s connect timeout.
            let (_, response) = tokio::time::timeout(Duration::from_secs(35), async {
                tokio::join!(serve, client.post(entry.origin.clone()).send())
            })
            .await
            .expect("gateway handshake or redirect stalled");
            if matches {
                assert_eq!(response.unwrap().status(), reqwest::StatusCode::FOUND);
            } else {
                let error = anyhow::Error::from(response.unwrap_err());
                assert!(
                    error
                        .chain()
                        .any(|e| e.to_string().contains("web gateway identity changed")),
                    "{error:#}"
                );
            }
        }
    }

    #[tokio::test]
    async fn ipv6_fixture_resolves_without_url_brackets() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), &gateway("https://[::1]:8443"));
        let entry = &test_entries(dir.path(), true).unwrap()[0];
        assert_eq!(entry.host, "::1");
        assert_eq!(
            resolve_checked_addresses(entry, true).await.unwrap(),
            ["[::1]:8443".parse::<SocketAddr>().unwrap()]
        );
    }

    #[test]
    fn fixture_loader_accepts_loopback_https() {
        let dir = tempfile::tempdir().unwrap();
        let did = sample_did(4);
        write_config(
            dir.path(),
            &format!(
                "[[carrier.web_gateway.allowlist]]\norigin = \"https://127.0.0.1:8443\"\ngateway_did = \"{did}\"\n"
            ),
        );
        let entries = test_entries(dir.path(), true).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].host, "127.0.0.1");
    }
}
