//! Signed web-gateway egress policy: https allow-list, PQ-TLS, SSRF guards.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use url::Url;

const MAX_ALLOWLIST_ENTRIES: usize = 16;
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const HTTPS_RULE: &str = "web gateway allow-list origins must be https:// hostnames without credentials, path, query, fragment, or an IP address";

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WebGatewaySection {
    #[serde(default)]
    allowlist: Vec<RawEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    origin: String,
    gateway_did: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spki_sha256_pins: Option<String>,
    #[serde(default)]
    peer_dids: Vec<String>,
}

/// A validated gateway origin with its identity and optional certificate pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowlistEntry {
    pub(super) origin: Url,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) gateway_did: String,
    pub(super) pins: Option<super::relay::RelayPins>,
    pub(super) peer_dids: Vec<String>,
}

impl AllowlistEntry {
    /// Whether a source's gateway is this one. `https://host` and
    /// `https://host:443/` are the same address.
    pub(super) fn is_origin(&self, gateway: &str) -> bool {
        Url::parse(gateway).is_ok_and(|url| url == self.origin)
    }
}

const UNSIGNED_SECTION: &str = say!("server.home_does_not_use_the_unsigned_carrier_web");
const DOMAIN: &str = "elastos.web-gateway-policy.v1";
pub(crate) const FILE: &str = "web-gateway-policy.sig.json";

/// Only a gateway list signed by this Home enables gateway dials. Home signs it
/// when the owner allows a host (`with_trusted_gateways`).
pub fn load_from_data_dir(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, false)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(super) fn load_from_data_dir_for_fixture(data_dir: &Path) -> Result<Vec<AllowlistEntry>> {
    load_allowlist(data_dir, true)
}

fn load_section(data_dir: &Path) -> Result<Option<WebGatewaySection>> {
    use crate::signature_envelope::{verify_envelope, SignaturePolicy};
    let dir = data_dir.join("carrier");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let bytes = crate::carrier_www::read_policy_bytes(&dir, FILE)?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let bytes: Option<Vec<u8>> = {
        anyhow::ensure!(
            !dir.join(FILE).try_exists()?,
            say!("server.web_gateways_are_unavailable_on_this_system")
        );
        None
    };
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let policy = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let (payload, signer) = verify_envelope(&bytes, DOMAIN, &policy)
        .context(say!("server.the_web_gateway_signature_is_invalid"))?;
    anyhow::ensure!(
        signer == elastos_identity::existing_runtime_did(data_dir)?,
        say!("server.another_home_signed_the_web_gateway_policy")
    );
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(|error| anyhow::anyhow!("web gateway allow-list is invalid: {error}"))
}

/// An older `[carrier.web_gateway]` section allows nothing. It must not stop a
/// Home that was updated either, so its operator reads this in the log.
pub(super) fn warn_of_unsigned_section(data_dir: &Path) {
    let section = |config: toml::Table| Some(config.get("carrier")?.get("web_gateway")?.clone());
    if crate::config_file::read(data_dir).is_ok_and(|config| section(config).is_some()) {
        tracing::warn!("{UNSIGNED_SECTION}");
    }
}

/// The owner would allow more publishers' addresses than Home can sign.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Debug)]
pub(crate) struct TooManyGateways;

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl std::error::Error for TooManyGateways {}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl std::fmt::Display for TooManyGateways {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            say!("server.home_can_use_max_allowlist_entries_publisher"),
            MAX_ALLOWLIST_ENTRIES = MAX_ALLOWLIST_ENTRIES
        )
    }
}

/// A gateway's address as its source names it, and what Home can sign for it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
type TrustedGateway = (String, Option<(RawEntry, AllowlistEntry)>);

/// The gateways of Home's trusted sources, and for each what Home can sign.
/// That is nothing when its source does not say which publisher answers there.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn trusted_gateways(sources: &crate::sources::TrustedSourcesConfig) -> Result<Vec<TrustedGateway>> {
    let mut trusted = Vec::new();
    for source in &sources.sources {
        let publisher = source.publisher_node_id.parse::<iroh::PublicKey>().ok();
        let did = publisher
            .as_ref()
            .map(super::public_key_to_did)
            .transpose()?;
        for origin in crate::sources::normalize_gateways(&source.gateways) {
            let entry = did.clone().and_then(|gateway_did| {
                let raw = RawEntry {
                    origin: origin.clone(),
                    gateway_did,
                    spki_sha256_pins: None,
                    peer_dids: Vec::new(),
                };
                let entry = validate_entry(&raw, false).ok()?;
                Some((raw, entry))
            });
            trusted.push((origin, entry));
        }
    }
    Ok(trusted)
}

/// What the owner's yes to a host would give Home. Two publishers can share a
/// host, so one gateway there can be usable while another is not.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Default)]
pub(crate) struct HostGateways {
    pub usable: bool,
    pub incomplete: bool,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn gateways_on(data_dir: &Path, host: &str) -> HostGateways {
    let mut found = HostGateways::default();
    let gateways = crate::sources::load_trusted_sources(data_dir)
        .and_then(|sources| trusted_gateways(&sources));
    for (origin, entry) in gateways.unwrap_or_default() {
        if Url::parse(&origin).is_ok_and(|url| url.host_str() == Some(host)) {
            found.usable |= entry.is_some();
            found.incomplete |= entry.is_none();
        }
    }
    found
}

/// The list with the gateways of Home's trusted sources added, for each
/// host the owner allows. `None` when it would not change. A gateway answers
/// for its source's publisher, so an entry names that identity.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn with_trusted_gateways(
    data_dir: &Path,
    sources: &crate::sources::TrustedSourcesConfig,
    allows: impl Fn(&str) -> bool,
) -> Result<Option<Vec<u8>>> {
    let mut section = load_section(data_dir)?.unwrap_or_default();
    let before = serde_json::to_vec(&section)?;
    let trusted = trusted_gateways(sources)?;
    let trusted: Vec<_> = trusted.into_iter().filter_map(|(_, entry)| entry).collect();
    // Home can sign a plain entry again later. One with pins or peers is kept.
    let plain = |raw: &RawEntry| raw.spki_sha256_pins.is_none() && raw.peer_dids.is_empty();
    for (raw, entry) in &trusted {
        if !allows(&entry.host) {
            continue;
        }
        let same = |old: &RawEntry| entry.is_origin(&old.origin);
        if let Some(old) = section.allowlist.iter_mut().find(|old| same(old)) {
            // The source has a new publisher, and none names the old one here.
            let named = trusted
                .iter()
                .any(|(other, _)| same(other) && other.gateway_did == old.gateway_did);
            if plain(old) && !named {
                old.gateway_did.clone_from(&raw.gateway_did);
            }
            continue;
        }
        if section.allowlist.len() >= MAX_ALLOWLIST_ENTRIES {
            // Make room by dropping a gateway that no source names any more,
            // or whose host is no longer allowed.
            let named = |old: &RawEntry| trusted.iter().any(|(_, new)| new.is_origin(&old.origin));
            let refused =
                |old: &RawEntry| validate_entry(old, true).is_ok_and(|old| !allows(&old.host));
            let unused = |old: &RawEntry| plain(old) && (!named(old) || refused(old));
            let unused = section.allowlist.iter().position(unused);
            let unused = unused.ok_or(TooManyGateways)?;
            section.allowlist.remove(unused);
        }
        section.allowlist.push(raw.clone());
    }
    let payload = serde_json::to_vec(&section)?;
    if payload == before {
        return Ok(None);
    }
    Ok(Some(payload))
}

/// Home's signature on the list from `with_trusted_gateways`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn signed_with_trusted_gateways(data_dir: &Path, list: &[u8]) -> Result<Vec<u8>> {
    let key = elastos_identity::existing_runtime_signer(data_dir)?;
    crate::signature_envelope::sign_envelope(&key, list, DOMAIN)
}

fn load_allowlist(data_dir: &Path, allow_loopback_fixture: bool) -> Result<Vec<AllowlistEntry>> {
    let section = load_section(data_dir)?.unwrap_or_default();
    anyhow::ensure!(
        section.allowlist.len() <= MAX_ALLOWLIST_ENTRIES,
        "web gateway allow-list holds at most {MAX_ALLOWLIST_ENTRIES} entries"
    );
    let mut entries = Vec::with_capacity(section.allowlist.len());
    let mut seen = std::collections::BTreeSet::new();
    for raw in section.allowlist {
        let entry = validate_entry(&raw, allow_loopback_fixture)?;
        anyhow::ensure!(
            seen.insert(entry.origin.as_str().to_owned()),
            "web gateway allow-list repeats an origin"
        );
        entries.push(entry);
    }
    Ok(entries)
}

fn validate_entry(raw: &RawEntry, allow_loopback_fixture: bool) -> Result<AllowlistEntry> {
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
        gateway_did: raw.gateway_did.clone(),
        pins,
        peer_dids: raw.peer_dids.clone(),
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
pub(super) mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(in crate::carrier) fn write_config(dir: &Path, body: &str) {
        std::fs::write(dir.join("config.toml"), body).unwrap();
        let config: toml::Table = body.parse().unwrap();
        let Some(section) = config.get("carrier").and_then(|c| c.get("web_gateway")) else {
            return;
        };
        let (key, _) = elastos_identity::load_or_create_did(dir).unwrap();
        let payload = serde_json::to_vec(section).unwrap();
        let bytes = crate::signature_envelope::sign_envelope(&key, &payload, DOMAIN).unwrap();
        let folder = dir.join("carrier");
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(&folder).unwrap();
        let file = tempfile::NamedTempFile::new_in(&folder).unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        file.persist(folder.join(FILE)).unwrap();
    }

    fn sample_did(seed: u8) -> String {
        crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
    }

    /// An unsigned section never opens a gateway, and never stops Home.
    #[test]
    fn web1_ignores_unsigned_gateway() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            gateway("https://gateway.example"),
        )
        .unwrap();
        assert!(load_from_data_dir(dir.path()).unwrap().is_empty());
        assert!(!dir.path().join("carrier").join(FILE).try_exists().unwrap());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn two_publishers_on_one_host_are_told_apart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let node = iroh::SecretKey::from_bytes(&[46; 32]).public().to_string();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        for (name, gateway, node) in [
            ("Whole", "https://shared.example", node.as_str()),
            ("Part", "https://shared.example:8443", ""),
            ("Alone", "https://alone.example", node.as_str()),
        ] {
            sources
                .sources
                .push(serde_json::from_value(serde_json::json!({
                    "name":name, "gateways":[gateway], "publisher_node_id":node
                }))?);
        }
        crate::sources::save_trusted_sources(dir.path(), &sources)?;
        for (host, usable, incomplete) in [
            ("shared.example", true, true),
            ("alone.example", true, false),
            ("other.example", false, false),
        ] {
            let found = gateways_on(dir.path(), host);
            assert_eq!(
                (found.usable, found.incomplete),
                (usable, incomplete),
                "{host}"
            );
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn allowing_a_host_signs_its_trusted_gateway() -> Result<()> {
        use crate::carrier_www::set_policy;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        elastos_identity::load_or_create_did(home)?;
        let publisher = iroh::SecretKey::from_bytes(&[46; 32]).public();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources
            .sources
            .push(serde_json::from_value(serde_json::json!({
                "name":"Test", "publisher_node_id":publisher.to_string(),
                "gateways":["https://one.example/", "https://two.example", "https://127.0.0.1"]
            }))?);
        crate::sources::save_trusted_sources(home, &sources)?;
        let hosts = || -> Result<Vec<String>> {
            let list = load_from_data_dir(home)?;
            let did = super::super::public_key_to_did(&publisher)?;
            assert!(list.iter().all(|entry| entry.gateway_did == did));
            Ok(list.into_iter().map(|entry| entry.host).collect())
        };
        let file = home.join("carrier").join(FILE);
        set_policy(home, false, None)?;
        assert!(!file.exists(), "turning access off signs nothing");
        set_policy(home, true, Some(vec!["other.example".into()]))?;
        assert!(!file.exists(), "an unrelated host names no gateway");
        set_policy(home, true, Some(vec!["one.example".into()]))?;
        assert_eq!(hosts()?, ["one.example"]);
        set_policy(home, true, None)?;
        assert_eq!(hosts()?, ["one.example", "two.example"]);
        let signed = std::fs::read(&file)?;
        set_policy(home, true, None)?;
        assert_eq!(std::fs::read(&file)?, signed, "nothing new to sign");
        // An older version saved the owner's list and signed no gateway. The
        // next start signs those the list already allows, and no other.
        use crate::carrier_www::sign_allowed_gateways;
        set_policy(home, true, Some(vec!["one.example".into()]))?;
        std::fs::remove_file(&file)?;
        sign_allowed_gateways(home)?;
        assert_eq!(hosts()?, ["one.example"]);
        set_policy(home, false, None)?;
        std::fs::remove_file(&file)?;
        sign_allowed_gateways(home)?;
        assert!(!file.exists(), "access is off");
        set_policy(home, true, None)?;
        std::fs::write(&file, &signed)?;
        // The same address with its default port written out is not another one.
        let sources = |gateways: Vec<String>, publisher: &iroh::PublicKey| -> Result<()> {
            let mut sources = crate::sources::TrustedSourcesConfig::empty();
            sources
                .sources
                .push(serde_json::from_value(serde_json::json!({
                    "name":"Test", "publisher_node_id":publisher.to_string(), "gateways":gateways
                }))?);
            crate::sources::save_trusted_sources(home, &sources)
        };
        sources(vec!["https://ONE.example:443".into()], &publisher)?;
        set_policy(home, true, None)?;
        assert_eq!(
            std::fs::read(&file)?,
            signed,
            "one.example is already listed"
        );
        assert!(load_from_data_dir(home)?[0].is_origin("https://ONE.example:443"));
        // Gateways the owner replaced make room for the ones allowed now.
        let name = |n: usize| format!("g{n}.example");
        for n in 0..MAX_ALLOWLIST_ENTRIES + 3 {
            sources(vec![format!("https://{}", name(n))], &publisher)?;
            set_policy(home, true, Some(vec![name(n)]))?;
            assert!(hosts()?.contains(&name(n)), "{n}");
        }
        assert_eq!(hosts()?.len(), MAX_ALLOWLIST_ENTRIES);
        // While all of them stay named and allowed there is no room for one
        // more. Home says so before it asks for the passkey, and saves nothing.
        let mut all = hosts()?;
        let urls = |hosts: &[String]| -> Vec<String> {
            hosts.iter().map(|host| format!("https://{host}")).collect()
        };
        set_policy(home, true, Some(all.clone()))?;
        let saved = || -> Result<_> {
            let policy = home.join("carrier/www-policy.json");
            Ok((std::fs::read(&file)?, std::fs::read(policy)?))
        };
        let before = saved()?;
        let extra = name(MAX_ALLOWLIST_ENTRIES + 9);
        sources(
            urls(&[all.clone(), vec![extra.clone()]].concat()),
            &publisher,
        )?;
        let refused = crate::carrier_www::allow_hosts_if(home, vec![extra.clone()], || {
            panic!("the passkey is not asked for")
        });
        assert!(refused.err().unwrap().is::<TooManyGateways>());
        assert_eq!(saved()?, before);
        all[0] = extra;
        set_policy(home, true, Some(all.clone()))?;
        assert!(hosts()?.contains(&all[0]), "removing one makes room");
        // A publisher changes only the port. The new address takes the place
        // of the old one, though the host stays allowed and the list is full.
        let mut moved = urls(&all);
        let old = std::mem::replace(&mut moved[1], format!("https://{}:8443", all[1]));
        sources(moved.clone(), &publisher)?;
        set_policy(home, true, Some(all.clone()))?;
        let list = load_from_data_dir(home)?;
        assert_eq!(list.len(), MAX_ALLOWLIST_ENTRIES);
        assert!(!list.iter().any(|entry| entry.is_origin(&old)));
        for url in &moved {
            assert!(list.iter().any(|entry| entry.is_origin(url)), "{url}");
        }
        // A source with a new publisher keeps a working gateway.
        let last = name(MAX_ALLOWLIST_ENTRIES + 2);
        let next = iroh::SecretKey::from_bytes(&[47; 32]).public();
        sources(vec![format!("https://{last}")], &next)?;
        set_policy(home, true, Some(vec![last.clone()]))?;
        let list = load_from_data_dir(home)?;
        let entry = list.iter().find(|entry| entry.host == last).unwrap();
        assert_eq!(entry.gateway_did, super::super::public_key_to_did(&next)?);
        // A changed list is neither repaired nor signed again.
        std::fs::write(&file, b"{}")?;
        set_policy(home, true, None)?;
        assert_eq!(std::fs::read(&file)?, b"{}");
        assert!(load_from_data_dir(home).is_err());
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    #[test]
    fn web1_unsupported_system_refuses_gateway_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("carrier");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join(FILE), b"{}")?;
        assert_eq!(
            load_from_data_dir(dir.path()).unwrap_err().to_string(),
            "Web gateways are unavailable on this system."
        );
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn web1_explains_gateway_file_permissions_and_type() -> Result<()> {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let folder = home.join("carrier");
        let file = folder.join(FILE);
        let load = || load_from_data_dir(home).unwrap_err().to_string();
        write_config(home, &gateway("https://gateway.example"));
        fs::set_permissions(&folder, Permissions::from_mode(0o755))?;
        assert_eq!(
            load(),
            "Only the Home user can own and access the web settings folder."
        );
        fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
        fs::set_permissions(&file, Permissions::from_mode(0o644))?;
        assert_eq!(
            load(),
            "Only the Home user can own and access the web settings file."
        );
        fs::set_permissions(&file, Permissions::from_mode(0o600))?;
        assert_eq!(load_from_data_dir(home)?.len(), 1);
        fs::rename(&file, home.join("original"))?;
        fs::create_dir(&file)?;
        fs::set_permissions(&file, Permissions::from_mode(0o700))?;
        assert_eq!(load(), "Web settings require a regular file.");
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn web1_requires_this_home_and_a_bounded_regular_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let path = home.join("carrier").join(FILE);
        write_config(home, &gateway("https://gateway.example"));
        let load = || load_from_data_dir(home).unwrap_err().to_string();
        let key = ed25519_dalek::SigningKey::from_bytes(&[22; 32]);
        let sign =
            |domain| crate::signature_envelope::sign_envelope(&key, br#"{"allowlist":[]}"#, domain);
        std::fs::write(&path, sign(DOMAIN)?)?;
        assert_eq!(load(), "Another Home signed the web gateway policy.");
        std::fs::write(&path, sign("elastos.home.launch.v4")?)?;
        assert_eq!(load(), "The web gateway signature is invalid.");
        std::fs::write(
            &path,
            vec![0; crate::signature_envelope::MAX_ENVELOPE_BYTES + 1],
        )?;
        assert_eq!(load(), "Web access settings exceed 64 KiB.");
        write_config(home, &gateway("https://gateway.example"));
        let copy = home.join("other");
        std::fs::rename(&path, &copy)?;
        std::os::unix::fs::symlink(copy, path)?;
        assert!(load_from_data_dir(home).is_err());
        Ok(())
    }

    #[test]
    fn missing_web_gateway_section_disables_egress() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_from_data_dir(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
        assert!(load_from_data_dir(dir.path()).unwrap().is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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

    fn gateway(origin: &str) -> String {
        format!(
            "[[carrier.web_gateway.allowlist]]\norigin = {origin:?}\ngateway_did = {:?}\n",
            sample_did(4)
        )
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn startup_admits_offline_gateways_without_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let body = gateway("https://localhost") + &gateway("https://offline.invalid");
        write_config(dir.path(), &body);
        let entries = load_from_data_dir(dir.path()).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            body
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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
                load_from_data_dir(dir.path()).unwrap_err().to_string(),
                HTTPS_RULE,
                "{origin}"
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn allowlist_limits_and_canonical_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let mut body = String::from("label = 'My Home: 🔑'\n");
        for n in 0..16 {
            body.push_str(&gateway(&format!("HTTPS://MyGateways{n}.Example:443/")));
        }
        write_config(dir.path(), &body);
        let entries = load_from_data_dir(dir.path()).unwrap();
        assert_eq!(entries.len(), 16);
        assert_eq!(entries[0].origin.as_str(), "https://mygateways0.example/");
        body.push_str(&gateway("https://other.example"));
        write_config(dir.path(), &body);
        assert_eq!(
            load_from_data_dir(dir.path()).unwrap_err().to_string(),
            "web gateway allow-list holds at most 16 entries"
        );
        let duplicate =
            gateway("https://GATEWAY.EXAMPLE:443/") + &gateway("https://gateway.example");
        write_config(dir.path(), &duplicate);
        assert_eq!(
            load_from_data_dir(dir.path()).unwrap_err().to_string(),
            "web gateway allow-list repeats an origin"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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
            let error = load_from_data_dir(dir.path()).unwrap_err().to_string();
            assert!(error.contains(&format!("unknown field `{key}`")), "{error}");
        }
        let pin = "aB".repeat(32);
        let peer = sample_did(5);
        let valid = format!("{base}peer_dids = [{peer:?}]\nspki_sha256_pins = '{pin}'\n");
        write_config(dir.path(), &valid);
        let entry = &load_from_data_dir(dir.path()).unwrap()[0];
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
                load_from_data_dir(dir.path()).unwrap_err().to_string(),
                format!("web gateway allow-list {cause}")
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn gateway_dial_rejects_localhost_without_fixture_ca() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), &gateway("https://localhost"));
        let entry = &load_from_data_dir(dir.path()).unwrap()[0];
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

    pub(in crate::carrier) fn tls_fixture() -> (tokio_rustls::TlsAcceptor, String, String) {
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

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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
            let entry = &load_from_data_dir(dir.path()).unwrap()[0];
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

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn ipv6_fixture_resolves_without_url_brackets() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), &gateway("https://[::1]:8443"));
        let entry = &load_from_data_dir_for_fixture(dir.path()).unwrap()[0];
        assert_eq!(entry.host, "::1");
        assert_eq!(
            resolve_checked_addresses(entry, true).await.unwrap(),
            ["[::1]:8443".parse::<SocketAddr>().unwrap()]
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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
