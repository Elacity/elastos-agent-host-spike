//! Resolve a Bus target DID to one verified device binding.

#[cfg(test)]
use std::sync::{Arc, Weak};

#[cfg(test)]
use elastos_common::parse_did_shape;

use crate::carrier::did_to_public_key;
use crate::collaboration_contact_store::CollaborationContactStore;
use crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument;

pub(crate) const REMOVED_PROFILE_CONTACT: &str = "recipient Profile contact was removed";
#[cfg(test)]
pub(crate) const UNACCEPTED_PROFILE_CONTACT: &str = "recipient Profile contact is not accepted";
#[cfg(test)]
const UNSUPPORTED_DID_METHOD: &str = "the DID method is not supported";
const PROFILE_DEVICE_UNVERIFIED: &str = "the Profile does not authorize one verified device";
#[cfg(test)]
const CONTACT_STORE_UNAVAILABLE: &str = "the Profile contact store is unavailable";
#[cfg(test)]
const INVALID_DEVICE_DID: &str = "the device DID is not a canonical Ed25519 key";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DidRouteBinding {
    DirectDeviceKey,
    ProfileToDevice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedDidRoute {
    pub target_did: String,
    pub device_did: String,
    pub binding: DidRouteBinding,
}

pub(crate) trait DidRouteResolver: Send + Sync {
    fn resolve(&self, target_did: &str) -> Result<ResolvedDidRoute, String>;
}

#[cfg(test)]
pub(crate) trait ProfileBindingLookup: Send + Sync {
    fn removed_profile(&self, profile_did: &str) -> Result<bool, String>;
    fn pending_profile(&self, profile_did: &str) -> Result<bool, String>;
    fn accepted_profile(
        &self,
        profile_did: &str,
    ) -> Result<Option<VerifiedCollaborationProfileDocument>, String>;
    fn local_device_for_profile(
        &self,
        profile_did: &str,
    ) -> Result<Option<(VerifiedCollaborationProfileDocument, String)>, String>;
}

#[cfg(test)]
pub(crate) struct ContactStoreBindingLookup {
    store: Weak<CollaborationContactStore>,
    local_profile: VerifiedCollaborationProfileDocument,
}

#[cfg(test)]
impl ContactStoreBindingLookup {
    pub(crate) fn new(
        store: Weak<CollaborationContactStore>,
        local_profile: VerifiedCollaborationProfileDocument,
    ) -> Self {
        Self {
            store,
            local_profile,
        }
    }

    fn store(&self) -> Result<Arc<CollaborationContactStore>, String> {
        self.store
            .upgrade()
            .ok_or_else(|| CONTACT_STORE_UNAVAILABLE.to_string())
    }
}

#[cfg(test)]
impl ProfileBindingLookup for ContactStoreBindingLookup {
    fn removed_profile(&self, profile_did: &str) -> Result<bool, String> {
        let snapshot = self.store()?.snapshot().map_err(|e| e.to_string())?;
        Ok(snapshot
            .removed()
            .iter()
            .any(|removed| removed.remote_profile_did() == profile_did))
    }

    fn pending_profile(&self, profile_did: &str) -> Result<bool, String> {
        let store = self.store()?;
        let snapshot = store.read_only_snapshot().map_err(|e| e.to_string())?;
        let incoming = snapshot
            .pending_incoming_requests()
            .map_err(|e| e.to_string())?;
        if incoming
            .iter()
            .any(|r| r.requester_profile_did() == profile_did)
        {
            return Ok(true);
        }
        let outgoing = snapshot
            .outgoing_pending_requests(crate::auth::now_ts())
            .map_err(|e| e.to_string())?;
        Ok(outgoing
            .iter()
            .any(|r| r.recipient_profile_did == profile_did))
    }

    fn accepted_profile(
        &self,
        profile_did: &str,
    ) -> Result<Option<VerifiedCollaborationProfileDocument>, String> {
        self.store()?
            .accepted_profile(profile_did)
            .map_err(|e| e.to_string())
    }

    fn local_device_for_profile(
        &self,
        profile_did: &str,
    ) -> Result<Option<(VerifiedCollaborationProfileDocument, String)>, String> {
        let store = self.store()?;
        if store.local_profile_did() != profile_did {
            return Ok(None);
        }
        Ok(Some((
            self.local_profile.clone(),
            store.local_device_did().to_string(),
        )))
    }
}

#[cfg(test)]
pub(crate) struct RuntimeDidRouteResolver {
    lookup: Arc<dyn ProfileBindingLookup>,
}

#[cfg(test)]
impl RuntimeDidRouteResolver {
    pub(crate) fn new(lookup: Arc<dyn ProfileBindingLookup>) -> Self {
        Self { lookup }
    }
}

#[cfg(test)]
impl DidRouteResolver for RuntimeDidRouteResolver {
    fn resolve(&self, target_did: &str) -> Result<ResolvedDidRoute, String> {
        resolve_did_route(target_did, self.lookup.as_ref())
    }
}

fn verified_sole_device_did(
    profile: &VerifiedCollaborationProfileDocument,
) -> Result<String, String> {
    let device_did = profile
        .sole_endpoint_did()
        .map_err(|_| PROFILE_DEVICE_UNVERIFIED.to_string())?
        .to_string();
    if !profile.authorizes_endpoint(&device_did) || did_to_public_key(&device_did).is_none() {
        return Err(PROFILE_DEVICE_UNVERIFIED.to_string());
    }
    Ok(device_did)
}

pub(crate) fn device_did_for_accepted_profile(
    store: &CollaborationContactStore,
    profile_did: &str,
) -> anyhow::Result<(VerifiedCollaborationProfileDocument, String)> {
    let snapshot = store.snapshot()?;
    if snapshot
        .removed()
        .iter()
        .any(|removed| removed.remote_profile_did() == profile_did)
    {
        anyhow::bail!("{REMOVED_PROFILE_CONTACT}");
    }
    let profile = store
        .accepted_profile(profile_did)?
        .ok_or_else(|| anyhow::anyhow!("direct message recipient Profile is not accepted"))?;
    let device_did = verified_sole_device_did(&profile).map_err(|error| anyhow::anyhow!(error))?;
    let route = ResolvedDidRoute {
        target_did: profile_did.to_string(),
        device_did,
        binding: DidRouteBinding::ProfileToDevice,
    };
    let _ = (&route.target_did, route.binding);
    Ok((profile, route.device_did))
}

#[cfg(test)]
fn resolve_did_route(
    target_did: &str,
    lookup: &dyn ProfileBindingLookup,
) -> Result<ResolvedDidRoute, String> {
    let shape = parse_did_shape(target_did).map_err(|error| error.to_string())?;
    if shape.method() != "key" {
        return Err(UNSUPPORTED_DID_METHOD.to_string());
    }
    if lookup.removed_profile(target_did)? {
        return Err(REMOVED_PROFILE_CONTACT.to_string());
    }
    if lookup.pending_profile(target_did)? {
        return Err(UNACCEPTED_PROFILE_CONTACT.to_string());
    }
    if let Some(profile) = lookup.accepted_profile(target_did)? {
        return Ok(ResolvedDidRoute {
            target_did: target_did.to_string(),
            device_did: verified_sole_device_did(&profile)?,
            binding: DidRouteBinding::ProfileToDevice,
        });
    }
    if let Some((profile, device_did)) = lookup.local_device_for_profile(target_did)? {
        if !profile.authorizes_endpoint(&device_did) || did_to_public_key(&device_did).is_none() {
            return Err(PROFILE_DEVICE_UNVERIFIED.to_string());
        }
        return Ok(ResolvedDidRoute {
            target_did: target_did.to_string(),
            device_did,
            binding: DidRouteBinding::ProfileToDevice,
        });
    }
    if did_to_public_key(target_did).is_none() {
        return Err(INVALID_DEVICE_DID.to_string());
    }
    Ok(ResolvedDidRoute {
        target_did: target_did.to_string(),
        device_did: target_did.to_string(),
        binding: DidRouteBinding::DirectDeviceKey,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn did_route_resolver_covers_shape_profile_and_refusals() {
        let root = tempfile::tempdir().unwrap();
        let pair =
            crate::collaboration_discovery_runtime::tests::direct_peer_pair(root.path()).await;
        let lookup = ContactStoreBindingLookup::new(
            std::sync::Arc::downgrade(&pair.store_a),
            pair.profile_a.clone(),
        );
        let overlong = format!("did:key:{}", "a".repeat(300));
        for target in [
            "127.0.0.1:8080",
            "https://example.invalid/peer",
            "did:web:x",
            overlong.as_str(),
        ] {
            assert!(resolve_did_route(target, &lookup).is_err(), "{target}");
        }
        let stranger = elastos_identity::derive_did(&[3; 32]).1;
        let direct = resolve_did_route(&stranger, &lookup).unwrap();
        assert_eq!(direct.binding, DidRouteBinding::DirectDeviceKey);
        let remote_profile = pair.profile_b.document().profile_did.clone();
        let remote_device = crate::crypto::encode_signing_key_did(&pair.key_b);
        let route = resolve_did_route(&remote_profile, &lookup).unwrap();
        assert_eq!(route.device_did, remote_device);
        assert_eq!(route.binding, DidRouteBinding::ProfileToDevice);
        let local_profile = pair.profile_a.document().profile_did.clone();
        assert_eq!(
            resolve_did_route(&local_profile, &lookup)
                .unwrap()
                .device_did,
            pair.store_a.local_device_did()
        );
        pair.service_a
            .remove_contact(
                &pair.store_a,
                &pair.profile_a,
                &remote_profile,
                crate::auth::now_ts(),
            )
            .await
            .unwrap();
        assert_eq!(
            resolve_did_route(&remote_profile, &lookup).unwrap_err(),
            REMOVED_PROFILE_CONTACT
        );
        crate::carrier::tests::shutdown_test_carrier_node(pair._node_a).await;
        crate::carrier::tests::shutdown_test_carrier_node(pair._node_b).await;
    }
}
