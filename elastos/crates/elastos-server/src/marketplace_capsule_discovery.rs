use crate::{auth::now_ts, capability_summary::*, crypto, publisher_key};
use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::LabCid;
use elastos_common::{AccessPolicy, ManifestAsk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::Read, path::Path};
pub(crate) const TOPIC: &str = "__elastos_internal/marketplace-capsules-v1";
pub(crate) const SCHEMA: &str = "elastos.marketplace.capsule-announcement/v1";
const DOMAIN: &str = "elastos.marketplace.capsule-announcement.v1";
/// How many apps of one publisher a Home shows.
pub(crate) const MAX_NAMES: usize = 8;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapsuleAnnouncementV1 {
    pub(crate) payload: Listing,
    pub(crate) signature: String,
}
impl CapsuleAnnouncementV1 {
    pub fn bundle_cid(&self) -> &str {
        &self.payload.bundle_cid
    }
    pub fn publisher_did(&self) -> &str {
        &self.payload.publisher_did
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Listing {
    pub schema: String,
    pub publisher_did: String,
    pub publisher_fingerprint: String,
    pub holder_did: String,
    pub published_at: u64,
    pub bundle_cid: String,
    pub detached_signature: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// Small signed PNG previews. Home exposes only a reference on the screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<(String, String)>,
    /// Each interface package that the app uses, as its manifest names it.
    pub wit_interfaces: BTreeMap<String, String>,
    pub asks: Vec<ManifestAsk>,
    /// This is a service for apps and not an app. A Home that does not know
    /// services does not read such a notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<crate::outside_services::Service>,
    /// This is a WebSpace and not an app. A Home that does not know them does
    /// not read such a notice either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webspace: Option<crate::built_webspaces::offer::Offer>,
    /// The item that opens a paid app, as its manifest names it. An offer
    /// without it is for a free app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessPolicy>,
}
/// Only small raster images can be shown before an app is installed.
pub(crate) fn screenshot(encoded: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    // How every PNG begins, up to its size.
    const PNG: [u8; 16] = [
        0x89, b'P', b'N', b'G', 13, 10, 0x1a, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
    ];
    if !bytes.starts_with(&PNG) {
        return None;
    }
    for size in [bytes.get(16..20)?, bytes.get(20..24)?] {
        if !(1..=2048).contains(&u32::from_be_bytes(size.try_into().ok()?)) {
            return None;
        }
    }
    // Check the entire file without inflating pictures from incoming notices.
    let mut chunks = &bytes[8..];
    let mut pixels = false;
    loop {
        let size = u32::from_be_bytes(chunks.get(..4)?.try_into().ok()?) as usize;
        let (chunk, rest) = chunks.get(4..)?.split_at_checked(size.checked_add(4)?)?;
        let (checksum, tail) = rest.split_at_checked(4)?;
        let mut crc = flate2::Crc::new();
        crc.update(chunk);
        if checksum != crc.sum().to_be_bytes() {
            return None;
        }
        match &chunk[..4] {
            b"IDAT" if size > 0 => pixels = true,
            b"IEND" if pixels && size == 0 && tail.is_empty() => break,
            b"IEND" => return None,
            _ => {}
        }
        chunks = tail;
    }
    Some(bytes)
}

impl Listing {
    /// An app, a service and a WebSpace of one publisher can have the same name.
    /// None of them is a newer notice of another.
    fn is_about_the_same(&self, other: &Self) -> bool {
        let kind = |it: &Self| (it.service.is_some(), it.webspace.is_some());
        self.name == other.name && kind(self) == kind(other)
    }
    /// Only interfaces that this Home has, all in one form: what the app's own
    /// manifest may name.
    fn names_its_interface(&self) -> bool {
        let named = &self.wit_interfaces;
        named.contains_key("elastos:core@0.1") && elastos_common::form_of(named).is_ok()
    }
    pub fn trusted(&self, rows: &[elastos_runtime::bootstrap::TrustedPublisher]) -> bool {
        let (did, fp) = (&self.publisher_did, &self.publisher_fingerprint);
        rows.iter()
            .any(|r| r.approved_at > 0 && r.did == *did && r.fingerprint == *fp)
    }
    pub fn view(&self, announcement: Option<&CapsuleAnnouncementV1>, trusted: bool) -> Value {
        let mut v = json!(self);
        v["announcement"] = json!(announcement);
        v["trust_state"] = json!(if trusted { "trusted" } else { "untrusted" });
        v["install_state"] = json!("available");
        v["human_asks"] = json!(match (&self.service, &self.webspace) {
            (Some(service), _) => service.words().join("\n"),
            (None, Some(webspace)) => webspace.words().join("\n"),
            (None, None) => summarize_app_asks(&self.name, &self.asks).render(),
        });
        v
    }
}
pub(crate) fn sign_capsule_announcement(
    key: &impl crypto::DomainSigner,
    payload: Listing,
) -> Result<CapsuleAnnouncementV1> {
    let bytes = serde_json::to_vec(&json!(payload))?;
    let (signature, _) = crypto::sign_in_domain(key, DOMAIN, &bytes)?;
    let signed = CapsuleAnnouncementV1 { payload, signature };
    verify_capsule_announcement(&signed)?;
    Ok(signed)
}
/// The offer of a small app.
#[cfg(all(test, unix))]
pub(crate) fn offer_for_test(key: &publisher_key::PublisherKey) -> CapsuleAnnouncementV1 {
    let row = json!({"schema":SCHEMA, "publisher_did":key.did(),
        "publisher_fingerprint":key.fingerprint(), "holder_did":key.did(), "published_at":now_ts(),
        "bundle_cid":crate::bundle_admission::tests::CID_A, "detached_signature":"sample",
        "name":"notes", "version":"1", "description":"Notes", "asks":[],
        "wit_interfaces":elastos_common::app_interfaces()});
    sign_capsule_announcement(key.signing_key(), serde_json::from_value(row).unwrap()).unwrap()
}
/// An offer of a program that does not look at what it signs.
#[cfg(test)]
pub(crate) fn sign_unchecked_for_test(
    key: &publisher_key::PublisherKey,
    payload: Listing,
) -> CapsuleAnnouncementV1 {
    let bytes = serde_json::to_vec(&json!(payload)).unwrap();
    let (signature, _) = crypto::domain_separated_sign(key.signing_key(), DOMAIN, &bytes);
    CapsuleAnnouncementV1 { payload, signature }
}
/// A notice counts for a day. Two Homes' clocks may differ by a few minutes.
fn is_current(published_at: u64) -> bool {
    let now = now_ts();
    published_at <= now.saturating_add(300) && now < published_at.saturating_add(86400)
}
pub fn verify_capsule_announcement(n: &CapsuleAnnouncementV1) -> Result<()> {
    verify_notice(n)?;
    if !is_current(n.payload.published_at) {
        let old = n.payload.published_at < now_ts();
        anyhow::bail!(if old {
            "offer_ended"
        } else {
            "invalid_announcement"
        });
    }
    Ok(())
}
/// Sign one of this Home's own notices again with today's date.
pub(crate) fn renew_notice(
    key: &impl crypto::DomainSigner,
    n: CapsuleAnnouncementV1,
) -> Result<CapsuleAnnouncementV1> {
    verify_notice(&n)?;
    ensure!(
        n.payload.publisher_did == key.signer_did(),
        "invalid_announcement"
    );
    let mut payload = n.payload;
    payload.published_at = now_ts();
    sign_capsule_announcement(key, payload)
}
/// Everything about a notice except its age.
pub(crate) fn verify_notice(n: &CapsuleAnnouncementV1) -> Result<()> {
    let p = &n.payload;
    let key = crypto::decode_did_key(&p.publisher_did)
        .map_err(|_| anyhow::anyhow!("invalid_announcement"))?;
    ensure!(
        p.schema == SCHEMA
            && p.published_at > 0
            && crate::bundle_admission::plain_app_name(&p.name)
            && p.version.len() <= 64
            && p.description.as_ref().is_none_or(|d| d.len() <= 4096)
            && serde_json::to_vec(n)?.len() <= 65536
            && p.screenshots.len() <= 3
            && p.screenshots.iter().map(String::len).sum::<usize>() <= 32768
            && p.screenshots
                .iter()
                .all(|image| screenshot(image).is_some())
            && p.dependencies.len() < crate::bundle_admission::CLOSURE_MAX_MEMBERS
            && p.dependencies
                .iter()
                .all(|(name, cid)| crate::bundle_admission::plain_app_name(name)
                    && cid.parse::<LabCid>().is_ok())
            && p.names_its_interface()
            && p.publisher_fingerprint == publisher_key::fingerprint(&key)
            && crate::carrier::did_to_public_key(&p.holder_did).is_some()
            && p.bundle_cid.parse::<LabCid>().is_ok()
            && p.service.as_ref().is_none_or(|service| {
                let same = (&service.word, &service.version) == (&p.name, &p.version);
                same && p.asks.is_empty() && service.is_plausible(&p.publisher_did)
            })
            && p.webspace.as_ref().is_none_or(|webspace| {
                let only = p.service.is_none() && p.access.is_none() && p.asks.is_empty();
                only && webspace.is_plausible(&p.name, &p.version)
            }),
        "invalid_announcement"
    );
    let bytes = serde_json::to_vec(&json!(p))?;
    crypto::verify_domain_separated_signature(&p.publisher_did, DOMAIN, &bytes, &n.signature)
        .map_err(|_| anyhow::anyhow!("invalid_announcement"))
}
/// The offers a Home keeps on disk, so it can show them at once when it starts.
const FOUND: &str = "marketplace-found-offers.json";
const MAX_OFFERS: usize = 256;
/// The offers that arrived, and the Home they are for. A full list always has a
/// place for a publisher whom this Home knows: a stranger's offer leaves for it.
#[derive(Clone, Default)]
pub(crate) struct MarketplaceCapsuleDiscovery(
    Vec<CapsuleAnnouncementV1>,
    Option<std::path::PathBuf>,
);
impl MarketplaceCapsuleDiscovery {
    pub fn of_home(home: &std::path::Path) -> Self {
        Self(Vec::new(), Some(home.into()))
    }
    /// The owner approved this publisher or has an app of theirs installed.
    fn knows(&self) -> impl Fn(&str) -> bool {
        let dir = self.1.as_deref();
        let dir = dir.map(crate::runtime::shared_home_bundle_and_trust_dir);
        let (mut approved, mut installed) = (Vec::new(), Vec::new());
        if let Some(dir) = dir {
            approved = crate::runtime::read_trusted_publishers_bounded(&dir);
            installed = crate::app_install::list_installed_apps(&dir).unwrap_or_default();
        }
        move |did| {
            approved.iter().any(|one| one.did == did)
                || installed.iter().any(|app| app.publisher_did == did)
        }
    }
    /// The offers this Home had. Each is checked again, like one that arrives.
    pub fn kept(home: &Path) -> Self {
        let read = || -> Result<Vec<CapsuleAnnouncementV1>> {
            let limit = MAX_OFFERS as u64 * 65537 + 2;
            let mut bytes = Vec::new();
            std::fs::File::open(home.join(FOUND))?
                .take(limit)
                .read_to_end(&mut bytes)?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let mut found = Self::of_home(home);
        // Without the file, or with a damaged one, the offers arrive again.
        for offer in read().unwrap_or_default() {
            let _ = serde_json::to_string(&offer).map(|text| found.receive(&text));
        }
        found
    }
    pub fn keep(&self, home: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(&self.0)?;
        crate::auth_state_files::write_secret_bytes_atomic(&home.join(FOUND), &bytes)?;
        Ok(())
    }
    pub fn entries(&mut self) -> &[CapsuleAnnouncementV1] {
        self.0.retain(|n| is_current(n.payload.published_at));
        &self.0
    }
    #[cfg(test)]
    pub fn forget_for_test(&mut self) {
        self.0.clear();
    }
    pub fn receive(&mut self, text: &str) -> Result<()> {
        ensure!(text.len() <= 65536, "announcement_too_large");
        let n: CapsuleAnnouncementV1 = serde_json::from_str(text)?;
        verify_capsule_announcement(&n)?;
        let p = &n.payload;
        self.entries();
        let mut count = 0;
        for old in &mut self.0 {
            if old.payload.publisher_did == p.publisher_did {
                count += 1;
                if old.payload.is_about_the_same(p) {
                    let prior = old.payload.published_at;
                    ensure!(prior < p.published_at, "stale_announcement");
                    *old = n;
                    return Ok(());
                }
            }
        }
        ensure!(count < MAX_NAMES, "discovery_full");
        if self.0.len() >= MAX_OFFERS {
            let knows = self.knows();
            ensure!(knows(&p.publisher_did), "discovery_full");
            let mut offers = self.0.iter();
            let place = offers.position(|old| !knows(&old.payload.publisher_did));
            self.0.remove(place.context("discovery_full")?);
        }
        self.0.push(n);
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[test]
fn marketplace_limits_signed_discovery() -> Result<()> {
    let home = tempfile::tempdir()?;
    let key = publisher_key::open_publisher_key(home.path())?;
    let mut cache = MarketplaceCapsuleDiscovery::default();
    let code = |r: Result<()>| r.unwrap_err().to_string();
    let large = " ".repeat(65537);
    assert_eq!(code(cache.receive(&large)), "announcement_too_large");
    let signed = |i| -> Result<String> {
        let row = serde_json::from_value(json!({"schema":SCHEMA, "publisher_did":key.did(),
            "publisher_fingerprint":key.fingerprint(), "holder_did":key.did(), "published_at":now_ts(),
            "bundle_cid":crate::bundle_admission::tests::CID_A, "detached_signature":"sample",
            "name":format!("notes-{i}"), "version":"1", "description":"Notes: 📝", "asks":[],
            "wit_interfaces":elastos_common::app_interfaces()}))?;
        let notice = sign_capsule_announcement(key.signing_key(), row)?;
        Ok(serde_json::to_string(&notice)?)
    };
    let first = signed(0)?;
    cache.receive(&first)?;
    assert_eq!(code(cache.receive(&first)), "stale_announcement");
    for i in 1..8 {
        cache.receive(&signed(i)?)?;
    }
    let ninth = signed(8)?;
    // A publisher's clock may run ahead. A day-old notice is renewed, not lost.
    let mut early = cache.0[0].clone().payload;
    early.published_at = now_ts() + 60;
    let early = serde_json::to_string(&sign_capsule_announcement(key.signing_key(), early)?)?;
    MarketplaceCapsuleDiscovery::default().receive(&early)?;
    let mut old = cache.0[0].clone().payload;
    old.published_at = now_ts() - 86400;
    let bytes = serde_json::to_vec(&json!(old))?;
    let (signature, _) = crypto::domain_separated_sign(key.signing_key(), DOMAIN, &bytes);
    let old = CapsuleAnnouncementV1 {
        payload: old,
        signature,
    };
    assert_eq!(code(verify_capsule_announcement(&old)), "offer_ended");
    verify_capsule_announcement(&renew_notice(key.signing_key(), old.clone())?)?;
    let other = tempfile::tempdir()?;
    let other = publisher_key::open_publisher_key(other.path())?;
    assert!(renew_notice(other.signing_key(), old).is_err());
    assert_eq!(code(cache.receive(&ninth)), "discovery_full");
    let mut other = cache.0[0].clone();
    other.payload.publisher_did = "other".into();
    cache.0 = vec![other; 256];
    assert_eq!(code(cache.receive(&first)), "discovery_full");
    // One publisher here has an installed app, and the owner approved another.
    let (home, installed) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let installed = publisher_key::open_publisher_key(installed.path())?;
    let app = serde_json::from_value(json!({"publisher_did":installed.did(), "app_name":"notes",
        "active_cid":crate::bundle_admission::tests::CID_A, "active_version":"1.0.0", "approved_asks":[],
        "previous_cid":null, "pending_update":null, "updated_at":1}))?;
    crate::app_install::list_app_for_test(home.path(), app)?;
    cache.0[0].payload.publisher_did = installed.did().into();
    cache.1 = MarketplaceCapsuleDiscovery::of_home(home.path()).1;
    assert_eq!(code(cache.receive(&first)), "discovery_full");
    let (did, print) = (key.did(), key.fingerprint());
    let trust =
        format!("[[trusted_publishers]]\ndid='{did}'\nfingerprint='{print}'\napproved_at=1\n");
    std::fs::write(home.path().join("config.toml"), trust)?;
    cache.receive(&first)?;
    // A stranger's offer left for it, and not the one of the installed app.
    assert_eq!(cache.0.len(), 256);
    assert_eq!(cache.0[0].payload.publisher_did, installed.did());
    assert_eq!(cache.0[255].payload.publisher_did, did);
    for old in &mut cache.0[..255] {
        old.payload.publisher_did = installed.did().into();
    }
    assert_eq!(code(cache.receive(&signed(1)?)), "discovery_full");
    assert_eq!(cache.0.len(), 256);
    Ok(())
}

/// A publisher has an app and a WebSpace of one name. Each keeps its own notice.
#[cfg(all(test, unix))]
#[test]
fn an_app_and_a_webspace_of_one_name_do_not_replace_each_other() -> Result<()> {
    let home = tempfile::tempdir()?;
    let key = publisher_key::open_publisher_key(home.path())?;
    let app = offer_for_test(&key).payload;
    let mut space = app.clone();
    space.version = "1.0.0".into();
    space.published_at += 1;
    space.webspace = Some(serde_json::from_value(json!({"about": {
        "schema": "elastos.webspace/v1", "name": app.name, "title": "Notes",
        "about": "Keeps notes.", "everybody": ["read"],
        "places": [{"name": "shelf", "kind": "folder", "title": "Shelf", "rules": ""}]}}))?);
    let mut found = MarketplaceCapsuleDiscovery::default();
    for one in [&app, &space] {
        let signed = sign_capsule_announcement(key.signing_key(), one.clone())?;
        found.receive(&serde_json::to_string(&signed)?)?;
    }
    let kinds: Vec<_> = found
        .entries()
        .iter()
        .map(|n| n.payload.webspace.is_some())
        .collect();
    assert_eq!(kinds, [false, true]);
    Ok(())
}

/// An offer names its app as an app may be named, so Marketplace shows no other.
#[cfg(all(test, unix))]
#[test]
fn an_offer_has_a_name_that_an_app_may_have() -> Result<()> {
    let home = tempfile::tempdir()?;
    let key = publisher_key::open_publisher_key(home.path())?;
    let offer = |name: &str| -> Result<_> {
        let listing = serde_json::from_value(json!({"schema":SCHEMA, "publisher_did":key.did(),
            "publisher_fingerprint":key.fingerprint(), "holder_did":key.did(), "published_at":now_ts(),
            "bundle_cid":crate::bundle_admission::tests::CID_A, "detached_signature":"sample",
            "name":name, "version":"1", "description":null, "asks":[],
            "wit_interfaces":elastos_common::app_interfaces()}))?;
        sign_capsule_announcement(key.signing_key(), listing)
    };
    offer("notes.2_a-b")?;
    for name in ["Notes, the best one", "notes\n", "-notes", &"n".repeat(65)] {
        let refused = offer(name).err().unwrap().to_string();
        assert_eq!(refused, "invalid_announcement", "{name}");
    }
    Ok(())
}
