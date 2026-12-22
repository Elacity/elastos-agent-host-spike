use crate::{
    auth::now_ts, capability_summary::*, crypto, provider_install::InstallRequest, publisher_key,
};
use anyhow::{ensure, Result};
use elastos_bundle_identity::LabCid;
use elastos_common::ManifestAsk;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
pub(crate) const TOPIC: &str = "__elastos_internal/marketplace-capsules-v1";
pub(crate) const SCHEMA: &str = "elastos.marketplace.capsule-announcement/v1";
const DOMAIN: &str = "elastos.marketplace.capsule-announcement.v1";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapsuleAnnouncementV1 {
    pub(crate) payload: Listing,
    pub(crate) signature: String,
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
    pub bus_contract: String,
    pub asks: Vec<ManifestAsk>,
    pub provider: Option<InstallRequest>,
    pub provider_authority: Option<elastos_common::ProviderAuthority>,
    pub provides: Option<String>,
    pub provider_asks: Option<Vec<ManifestAsk>>,
}
impl Listing {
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
        v["human_asks"] = json!(summarize_app_asks(&self.name, &self.asks).render());
        if let Some(p) = &self.provider {
            v["provider"]["human_summary"] = json!(summarize_provider_install(p, None).render());
        }
        v
    }
}
pub(crate) fn sign_capsule_announcement(
    key: &publisher_key::PublisherKey,
    payload: Listing,
) -> Result<CapsuleAnnouncementV1> {
    let bytes = serde_json::to_vec(&json!(payload))?;
    let (signature, _) = crypto::domain_separated_sign(key.signing_key(), DOMAIN, &bytes);
    let signed = CapsuleAnnouncementV1 { payload, signature };
    verify_capsule_announcement(&signed)?;
    Ok(signed)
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
    key: &publisher_key::PublisherKey,
    n: CapsuleAnnouncementV1,
) -> Result<CapsuleAnnouncementV1> {
    verify_notice(&n)?;
    ensure!(n.payload.publisher_did == key.did(), "invalid_announcement");
    let mut payload = n.payload;
    payload.published_at = now_ts();
    sign_capsule_announcement(key, payload)
}
/// Everything about a notice except its age.
fn verify_notice(n: &CapsuleAnnouncementV1) -> Result<()> {
    let p = &n.payload;
    let key = crypto::decode_did_key(&p.publisher_did)
        .map_err(|_| anyhow::anyhow!("invalid_announcement"))?;
    ensure!(
        p.schema == SCHEMA
            && p.published_at > 0
            && !p.name.is_empty()
            && p.name.len() <= 128
            && p.version.len() <= 64
            && p.description.as_ref().is_none_or(|d| d.len() <= 4096)
            && serde_json::to_vec(n)?.len() <= 65536
            && p.bus_contract == elastos_common::ELASTOS_BUS_V2_CONTRACT
            && p.publisher_fingerprint == publisher_key::fingerprint(&key)
            && crate::carrier::did_to_public_key(&p.holder_did).is_some()
            && p.bundle_cid.parse::<LabCid>().is_ok()
            && p.provider
                .as_ref()
                .is_none_or(|r| r.publisher_did == p.publisher_did
                    && r.bundle_cid.parse::<LabCid>().is_ok()),
        "invalid_announcement"
    );
    let bytes = serde_json::to_vec(&json!(p))?;
    crypto::verify_domain_separated_signature(&p.publisher_did, DOMAIN, &bytes, &n.signature)
        .map_err(|_| anyhow::anyhow!("invalid_announcement"))
}
#[derive(Default)]
pub(crate) struct MarketplaceCapsuleDiscovery(Vec<CapsuleAnnouncementV1>);
impl MarketplaceCapsuleDiscovery {
    pub fn entries(&mut self) -> &[CapsuleAnnouncementV1] {
        self.0.retain(|n| is_current(n.payload.published_at));
        &self.0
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
                if old.payload.name == p.name {
                    let prior = old.payload.published_at;
                    ensure!(prior < p.published_at, "stale_announcement");
                    *old = n;
                    return Ok(());
                }
            }
        }
        ensure!(self.0.len() < 256 && count < 8, "discovery_full");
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
            "bus_contract":elastos_common::ELASTOS_BUS_V2_CONTRACT}))?;
        let notice = sign_capsule_announcement(&key, row)?;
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
    let early = serde_json::to_string(&sign_capsule_announcement(&key, early)?)?;
    MarketplaceCapsuleDiscovery::default().receive(&early)?;
    let mut old = cache.0[0].clone().payload;
    old.published_at = now_ts() - 86400;
    let bytes = serde_json::to_vec(&json!(old))?;
    let (signature, _) = crypto::domain_separated_sign(key.signing_key(), DOMAIN, &bytes);
    let old = CapsuleAnnouncementV1 {
        payload: old,
        signature,
    };
    assert_eq!(
        code(verify_capsule_announcement(&old)),
        "invalid_announcement"
    );
    verify_capsule_announcement(&renew_notice(&key, old.clone())?)?;
    let other = tempfile::tempdir()?;
    let other = publisher_key::open_publisher_key(other.path())?;
    assert!(renew_notice(&other, old).is_err());
    assert_eq!(code(cache.receive(&ninth)), "discovery_full");
    let mut other = cache.0[0].clone();
    other.payload.publisher_did = "other".into();
    cache.0 = vec![other; 256];
    assert_eq!(code(cache.receive(&first)), "discovery_full");
    Ok(())
}
