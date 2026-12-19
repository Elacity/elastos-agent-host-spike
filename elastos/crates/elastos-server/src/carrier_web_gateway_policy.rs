//! Signed web-gateway egress policy: https allow-list, PQ-TLS, SSRF guards.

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

#[derive(Debug, Clone)]
pub(super) struct AllowlistEntry {
    pub origin: Url,
    pub host: String,
    pub port: u16,
    pub gateway_did: String,
    pub pins: Option<super::relay::RelayPins>,
    pub peer_dids: Vec<String>,
}

/// Empty or missing `[carrier.web_gateway]` disables egress. A malformed
/// allow-list fails closed so startup cannot ignore it.
pub(super) fn load_from_data_dir(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, false)
}

#[cfg(test)]
pub(super) fn load_from_data_dir_for_fixture(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, true)
}

fn load_allowlist(data_dir: &Path, allow_loopback_fixture: bool) -> Result<Vec<AllowlistEntry>> {
    let table = crate::config_file::read(data_dir)?;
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
    let origin = Url::parse(&raw.origin).map_err(|_| anyhow::anyhow!("{HTTPS_RULE}"))?;
    anyhow::ensure!(origin.scheme() == "https", "{HTTPS_RULE}");
    anyhow::ensure!(
        origin.username().is_empty() && origin.password().is_none(),
        "{HTTPS_RULE}"
    );
    anyhow::ensure!(
        matches!(origin.path(), "" | "/")
            && origin.query().is_none()
            && origin.fragment().is_none(),
        "{HTTPS_RULE}"
    );
    let host = origin
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{HTTPS_RULE}"))?
        .to_owned();
    match origin.host() {
        Some(url::Host::Domain(_)) => {}
        Some(url::Host::Ipv4(ip)) if allow_loopback_fixture && ip.is_loopback() => {}
        Some(url::Host::Ipv6(ip)) if allow_loopback_fixture && ip.is_loopback() => {}
        Some(_) => anyhow::bail!("{HTTPS_RULE}"),
        None => anyhow::bail!("{HTTPS_RULE}"),
    }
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

pub(super) async fn admit_configured_allowlist(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    let entries = load_from_data_dir(data_dir)?;
    for entry in &entries {
        let _client = build_pinned_gateway_client(entry, None).await?;
    }
    Ok(entries)
}

pub(super) async fn build_pinned_gateway_client(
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
    let mut config = tls_config(test_ca_pem)?;
    if let Some(pins) = entry.pins {
        let roots = roots_for(test_ca_pem)?;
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
    let builder = match test_ca_pem {
        Some(pem) => crate::tls_provider::reqwest_client_builder_with_ca_pem(pem)?,
        None => crate::tls_provider::reqwest_client_builder(),
    };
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

fn tls_config(test_ca_pem: Option<&str>) -> Result<rustls::ClientConfig> {
    Ok(crate::tls_provider::reqwest_client_config_for(
        crate::tls_provider::process_provider(),
        roots_for(test_ca_pem)?,
    ))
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
mod tests {
    use super::*;

    fn write_config(dir: &Path, body: &str) {
        std::fs::write(dir.join("config.toml"), body).unwrap();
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
            let error = load_from_data_dir(dir.path()).unwrap_err().to_string();
            assert!(error.contains("https://"), "{origin}: {error}");
        }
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
        let entries = load_from_data_dir_for_fixture(dir.path()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].host, "127.0.0.1");
    }
}
