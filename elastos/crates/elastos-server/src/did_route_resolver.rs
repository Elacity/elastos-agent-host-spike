//! Resolve a Bus target DID to one verified device binding.

use std::sync::Weak;

use elastos_common::parse_did_shape;

use crate::carrier::did_to_public_key;
use crate::collaboration_contact_store::{
    CollaborationAcceptedContact, CollaborationContactReadSnapshot,
    CollaborationContactRelationship, CollaborationContactStore,
};
use crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument;

pub(crate) const REMOVED_PROFILE_CONTACT: &str = "recipient Profile contact was removed";
pub(crate) const UNACCEPTED_PROFILE_CONTACT: &str = "recipient Profile contact is not accepted";
const UNSUPPORTED_DID_METHOD: &str = "the DID method is not supported";
const PROFILE_DEVICE_UNVERIFIED: &str = "the Profile does not authorize one verified device";
pub(crate) const CONTACT_STORE_UNAVAILABLE: &str = "the Profile contact store is unavailable";
const LOCAL_PROFILE_UNAVAILABLE: &str = "the local Profile could not be verified";
const INVALID_DEVICE_DID: &str = "the device DID is not a canonical Ed25519 key";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DidRouteBinding {
    DirectDeviceKey,
    ProfileToDevice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDidRoute {
    pub target_did: String,
    pub device_did: String,
    pub binding: DidRouteBinding,
}

pub trait DidRouteResolver: Send + Sync {
    fn resolve(&self, target_did: &str) -> Result<ResolvedDidRoute, String>;
}

/// Only an unknown DID can fall back to a direct device key.
pub trait ProfileBindingLookup: Send + Sync {
    fn lookup_profile(&self, did: &str) -> Result<Option<String>, String>;
}

fn unavailable(_: anyhow::Error) -> String {
    tracing::warn!("Cannot read verified Profile contact data");
    CONTACT_STORE_UNAVAILABLE.to_string()
}

// The contact projection verifies sole_endpoint_did for both the original
// signed chain (remote_presentation) and rotated heads (parse_accepted_profile_heads).
// Keep the identity and endpoint together through direct-message verification.
fn accepted_contact(
    view: &CollaborationContactReadSnapshot<'_>,
    did: &str,
) -> Result<Option<CollaborationAcceptedContact>, String> {
    let contacts = view.snapshot().map_err(unavailable)?;
    if let Some(contact) = contacts
        .contacts()
        .iter()
        .find(|c| c.remote_profile_did() == did)
    {
        return Ok(Some(contact.clone()));
    }
    if contacts
        .removed()
        .iter()
        .any(|r| r.remote_profile_did() == did)
    {
        return Err(REMOVED_PROFILE_CONTACT.to_string());
    }
    Ok(None)
}

impl ProfileBindingLookup for Weak<CollaborationContactStore> {
    fn lookup_profile(&self, did: &str) -> Result<Option<String>, String> {
        let store = self
            .upgrade()
            .ok_or_else(|| CONTACT_STORE_UNAVAILABLE.to_string())?;
        let view = store.read_only_snapshot().map_err(unavailable)?;
        if did == store.local_profile_did() {
            let profile = crate::collaboration_profile_authority::load_profile_authority(
                store.data_root(),
                store.principal_id(),
                store.localhost_root(),
            )
            .map_err(|_| {
                tracing::warn!("Cannot read the local Profile");
                LOCAL_PROFILE_UNAVAILABLE.to_string()
            })?
            .ok_or_else(|| LOCAL_PROFILE_UNAVAILABLE.to_string())?;
            return verified_local_device(&profile, did, store.local_device_did()).map(Some);
        }
        if let Some(contact) = accepted_contact(&view, did)? {
            return Ok(Some(contact.remote_presence_device_did().to_owned()));
        }
        // Consult the same loaded state even if a removal commits mid-lookup.
        match view
            .relationship_with(did, crate::auth::now_ts())
            .map_err(unavailable)?
        {
            CollaborationContactRelationship::None => Ok(None),
            _ => Err(UNACCEPTED_PROFILE_CONTACT.to_string()),
        }
    }
}

pub struct RuntimeDidRouteResolver<L> {
    lookup: L,
}

impl<L: ProfileBindingLookup> RuntimeDidRouteResolver<L> {
    pub fn new(lookup: L) -> Self {
        Self { lookup }
    }
}

impl<L: ProfileBindingLookup> DidRouteResolver for RuntimeDidRouteResolver<L> {
    fn resolve(&self, target_did: &str) -> Result<ResolvedDidRoute, String> {
        resolve_did_route(target_did, &self.lookup)
    }
}

fn verified_local_device(
    profile: &VerifiedCollaborationProfileDocument,
    did: &str,
    device: &str,
) -> Result<String, String> {
    if profile.document().profile_did != did || profile.sole_endpoint_did().ok() != Some(device) {
        return Err(PROFILE_DEVICE_UNVERIFIED.to_string());
    }
    Ok(device.to_owned())
}

pub(crate) fn accepted_message_recipient(
    store: &CollaborationContactStore,
    profile_did: &str,
) -> anyhow::Result<CollaborationAcceptedContact> {
    let view = store
        .read_only_snapshot()
        .map_err(|e| anyhow::anyhow!(unavailable(e)))?;
    accepted_contact(&view, profile_did)
        .map_err(anyhow::Error::msg)?
        .ok_or_else(|| anyhow::anyhow!("direct message recipient Profile is not accepted"))
}

fn resolve_did_route(
    target_did: &str,
    lookup: &dyn ProfileBindingLookup,
) -> Result<ResolvedDidRoute, String> {
    let shape = parse_did_shape(target_did).map_err(|error| error.to_string())?;
    if shape.method() != "key" {
        return Err(UNSUPPORTED_DID_METHOD.to_string());
    }
    if did_to_public_key(target_did).is_none() {
        return Err(INVALID_DEVICE_DID.to_string());
    }
    let (device_did, binding) = match lookup.lookup_profile(target_did)? {
        Some(device) if did_to_public_key(&device).is_some() => {
            (device, DidRouteBinding::ProfileToDevice)
        }
        Some(_) => return Err(PROFILE_DEVICE_UNVERIFIED.to_string()),
        None => (target_did.to_owned(), DidRouteBinding::DirectDeviceKey),
    };
    Ok(ResolvedDidRoute {
        target_did: target_did.to_owned(),
        device_did,
        binding,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn did_route_resolver_validates_before_lookup() {
        struct NoLookup;
        impl ProfileBindingLookup for NoLookup {
            fn lookup_profile(&self, _: &str) -> Result<Option<String>, String> {
                panic!("invalid targets must fail before lookup")
            }
        }
        let lookup = NoLookup;
        for text in [
            "",
            "IP:12",
            "[::1]:80",
            "host:443",
            "http://example.org",
            "tcp://host",
            "udp://host",
            "DID:key:x",
            "did:Key:x",
            "did:KEY:x",
            "did:key:",
            "did:keyName:x",
        ] {
            assert_eq!(
                resolve_did_route(text, &lookup).unwrap_err(),
                parse_did_shape(text).unwrap_err().to_string()
            );
        }
        for text in ["did:web:x", "did:keys:x"] {
            assert_eq!(
                resolve_did_route(text, &lookup).unwrap_err(),
                UNSUPPORTED_DID_METHOD
            );
        }
        for text in [
            "did:key:notakey",
            "did:key:.",
            "did:key:..",
            "did:key:x?y",
            "did:key:x#z",
        ] {
            assert_eq!(
                resolve_did_route(text, &lookup).unwrap_err(),
                INVALID_DEVICE_DID
            );
        }
    }

    #[test]
    fn did_route_resolver_rejects_ambiguous_signed_endpoints() {
        use crate::collaboration_profile_authority::signed_profile_document_for_test;
        use elastos_runtime::signature::generate_keypair;
        let (key, _) = generate_keypair();
        let devices = vec![
            elastos_identity::derive_did(&[1; 32]).1,
            elastos_identity::derive_did(&[2; 32]).1,
        ];
        let did = crate::crypto::encode_signing_key_did(&key);
        let device = devices[0].clone();
        for endpoints in [vec![], devices.clone(), vec![devices[1].clone()]] {
            let profile =
                signed_profile_document_for_test(&key, "Alice Smith", None, 1, None, 1, endpoints)
                    .unwrap();
            assert_eq!(
                verified_local_device(&profile, &did, &device).unwrap_err(),
                PROFILE_DEVICE_UNVERIFIED
            );
        }
        let other = signed_profile_document_for_test(
            &key,
            "Alice Smith",
            None,
            1,
            None,
            1,
            vec![device.clone()],
        )
        .unwrap();
        assert_eq!(
            verified_local_device(&other, &devices[1], &device).unwrap_err(),
            PROFILE_DEVICE_UNVERIFIED
        );
    }

    #[test]
    fn did_route_resolver_checks_the_returned_key_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Lookup(AtomicUsize);
        impl ProfileBindingLookup for Lookup {
            fn lookup_profile(&self, _: &str) -> Result<Option<String>, String> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(Some("did:key:notakey".into()))
            }
        }
        let lookup = Lookup(AtomicUsize::new(0));
        let target = elastos_identity::derive_did(&[9; 32]).1;
        assert_eq!(
            resolve_did_route(&target, &lookup).unwrap_err(),
            PROFILE_DEVICE_UNVERIFIED
        );
        assert_eq!(lookup.0.load(Ordering::Relaxed), 1);
    }

    #[cfg(unix)]
    pub(crate) mod contacts {
        use super::*;
        use crate::collaboration_discovery::CollaborationContactDecision::{Accepted, Declined};
        use crate::collaboration_discovery_runtime::{
            tests::{durable_profile_identity, signed_profile, DurableProfileIdentity},
            CollaborationDiscoveryService,
        };
        use elastos_runtime::{provider::ProviderRegistry, signature::generate_keypair};
        use std::sync::Arc;

        pub(crate) struct Home {
            pub(crate) identity: DurableProfileIdentity,
            pub(crate) store: Arc<CollaborationContactStore>,
            pub(crate) service: CollaborationDiscoveryService,
        }

        impl Home {
            async fn new(root: &std::path::Path, name: &str) -> Self {
                let root = root.join(name);
                let identity = durable_profile_identity(&root, name, None, crate::auth::now_ts());
                let network = signed_profile("resolver-test", &generate_keypair().0, vec![]);
                let store = Arc::new(
                    CollaborationContactStore::new(
                        &root,
                        &identity.principal_id,
                        &identity.localhost_root,
                        network.clone(),
                        &identity.profile,
                        &crate::crypto::encode_signing_key_did(&identity.device_key),
                    )
                    .unwrap(),
                );
                let service = CollaborationDiscoveryService::new(
                    identity.device_key.clone(),
                    network,
                    Arc::new(ProviderRegistry::new()),
                )
                .await
                .unwrap();
                Self {
                    identity,
                    store,
                    service,
                }
            }

            fn lookup(&self) -> Weak<CollaborationContactStore> {
                Arc::downgrade(&self.store)
            }

            async fn ask(&self, other: &Self, now: u64) {
                self.service
                    .send_profile_contact_request(
                        &self.store,
                        other.store.local_profile_did(),
                        &[],
                        &self.identity.profile,
                        now,
                    )
                    .await
                    .unwrap();
                let requests = self
                    .store
                    .resendable_outgoing_profile_contact_requests(now)
                    .unwrap();
                other
                    .store
                    .record_incoming_profile_contact_request(&requests[0], now)
                    .unwrap();
            }
        }

        #[tokio::test]
        async fn did_route_resolver_refuses_pending_and_declined() {
            let root = tempfile::tempdir().unwrap();
            let a = Home::new(root.path(), "Alice").await;
            let b = Home::new(root.path(), "Bob").await;
            let now = crate::auth::now_ts();
            a.ask(&b, now).await;
            let lookup = b.lookup();
            let did = a.store.local_profile_did();
            assert_eq!(
                resolve_did_route(b.store.local_profile_did(), &a.lookup()).unwrap_err(),
                UNACCEPTED_PROFILE_CONTACT
            );
            assert_eq!(
                resolve_did_route(did, &lookup).unwrap_err(),
                UNACCEPTED_PROFILE_CONTACT
            );
            let requests = b.store.pending_incoming_requests(now).unwrap();
            b.service
                .submit_contact_decision(
                    &b.store,
                    &b.identity.profile,
                    requests[0].request_hash(),
                    Declined,
                    now,
                )
                .await
                .unwrap();
            assert_eq!(
                resolve_did_route(did, &lookup).unwrap_err(),
                UNACCEPTED_PROFILE_CONTACT
            );
        }

        pub(crate) async fn crossed_pair() -> (tempfile::TempDir, Home, Home) {
            let root = tempfile::tempdir().unwrap();
            let a = Home::new(root.path(), "Alice").await;
            let b = Home::new(root.path(), "Bob").await;
            let now = crate::auth::now_ts();
            b.service
                .send_profile_contact_request(
                    &b.store,
                    a.store.local_profile_did(),
                    &[],
                    &b.identity.profile,
                    now,
                )
                .await
                .unwrap();
            a.ask(&b, now).await;
            let requests = b.store.pending_incoming_requests(now).unwrap();
            b.service
                .submit_contact_decision(
                    &b.store,
                    &b.identity.profile,
                    requests[0].request_hash(),
                    Accepted,
                    now,
                )
                .await
                .unwrap();
            (root, a, b)
        }

        #[tokio::test]
        async fn did_route_resolver_keeps_accepted_contact_with_outstanding_request() {
            let (_root, a, b) = crossed_pair().await;
            let now = crate::auth::now_ts();
            assert_eq!(b.store.outgoing_pending_requests(now).unwrap().len(), 1);
            assert_eq!(
                resolve_did_route(a.store.local_profile_did(), &b.lookup())
                    .unwrap()
                    .device_did,
                a.store.local_device_did()
            );
        }

        /// Bob and Alice ask each other at the same time and Bob accepts.
        /// Bob removes Alice; Alice then accepts the request Bob sent first,
        /// which Alice's Inbox still shows. Bob gets no question, so Alice
        /// stays removed.
        #[tokio::test]
        async fn a_removed_person_who_accepts_an_older_request_stays_removed() {
            let (_root, a, b) = crossed_pair().await;
            let now = crate::auth::now_ts();
            let older = b
                .store
                .resendable_outgoing_profile_contact_requests(now)
                .unwrap();
            a.store
                .record_incoming_profile_contact_request(&older[0], now)
                .unwrap();
            let did = a.store.local_profile_did();
            b.service
                .remove_contact(&b.store, &b.identity.profile, did, now + 1)
                .await
                .unwrap();
            let requests = a.store.pending_incoming_requests(now + 1).unwrap();
            a.service
                .submit_contact_decision(
                    &a.store,
                    &a.identity.profile,
                    requests[0].request_hash(),
                    Accepted,
                    now + 1,
                )
                .await
                .unwrap();
            for answer in a
                .store
                .resendable_profile_contact_decisions(now + 1)
                .unwrap()
            {
                let _ = b.store.record_profile_contact_decision(
                    &answer.receipt,
                    &answer.recipient_profile,
                    now + 1,
                );
            }
            let read = b.store.read_only_snapshot().unwrap();
            assert_eq!(
                read.relationship_with(did, now + 1).unwrap().as_str(),
                "removed"
            );
            assert_eq!(
                resolve_did_route(did, &b.lookup()).unwrap_err(),
                REMOVED_PROFILE_CONTACT
            );
        }

        #[tokio::test]
        async fn did_route_resolver_hides_contact_store_errors() {
            let (_root, a, b) = crossed_pair().await;
            let uri = format!(
                "{}/.AppData/ElastOS/People/profile-contact-state.json",
                b.store.localhost_root()
            );
            let path =
                elastos_common::localhost::rooted_localhost_fs_path(b.store.data_root(), &uri)
                    .unwrap();
            assert!(path.is_file());
            std::fs::write(&path, b"invalid").unwrap();
            let did = a.store.local_profile_did();
            assert_eq!(
                resolve_did_route(did, &b.lookup()).unwrap_err(),
                CONTACT_STORE_UNAVAILABLE
            );
            assert_eq!(
                accepted_message_recipient(&b.store, did)
                    .unwrap_err()
                    .to_string(),
                CONTACT_STORE_UNAVAILABLE
            );
            assert_eq!(std::fs::read(path).unwrap(), b"invalid");
        }

        #[tokio::test]
        async fn did_route_resolver_reloads_local_authority_and_refuses_dropped_store() {
            let root = tempfile::tempdir().unwrap();
            let home = Home::new(root.path(), "Alice").await;
            let lookup = home.lookup();
            let did = home.store.local_profile_did().to_owned();
            let path = crate::collaboration_profile_authority::profile_authority_path(
                home.store.data_root(),
                home.store.localhost_root(),
            )
            .unwrap();
            assert_eq!(
                resolve_did_route(&did, &lookup).unwrap().device_did,
                home.store.local_device_did()
            );
            let missing = path.with_extension("missing");
            std::fs::rename(&path, &missing).unwrap();
            assert_eq!(
                resolve_did_route(&did, &lookup).unwrap_err(),
                LOCAL_PROFILE_UNAVAILABLE
            );
            std::fs::rename(&missing, &path).unwrap();
            std::fs::write(path, b"invalid").unwrap();
            let refused = resolve_did_route(&did, &lookup);
            drop(home);
            assert_eq!(
                resolve_did_route(&did, &lookup).unwrap_err(),
                CONTACT_STORE_UNAVAILABLE
            );
            assert_eq!(refused.unwrap_err(), LOCAL_PROFILE_UNAVAILABLE);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn did_route_resolver_covers_shape_profile_and_refusals() {
        let (_root, remote, local) = contacts::crossed_pair().await;
        let lookup = std::sync::Arc::downgrade(&local.store);
        let overlong = format!("did:key:{}", "a".repeat(300));
        let one_over = format!("did:key:{}", "a".repeat(233));
        assert_eq!(
            resolve_did_route(&one_over, &lookup).unwrap_err(),
            "the DID is longer than 240 characters"
        );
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
        assert_eq!(direct.target_did, stranger);
        assert_eq!(direct.device_did, stranger);
        assert_eq!(
            accepted_message_recipient(&local.store, &stranger)
                .unwrap_err()
                .to_string(),
            "direct message recipient Profile is not accepted"
        );
        assert_eq!(direct.binding, DidRouteBinding::DirectDeviceKey);
        let remote_profile = remote.identity.profile.document().profile_did.clone();
        let remote_device = crate::crypto::encode_signing_key_did(&remote.identity.device_key);
        let route = resolve_did_route(&remote_profile, &lookup).unwrap();
        assert_eq!(route.device_did, remote_device);
        assert_eq!(route.binding, DidRouteBinding::ProfileToDevice);
        let local_profile = local.identity.profile.document().profile_did.clone();
        assert_eq!(
            resolve_did_route(&local_profile, &lookup)
                .unwrap()
                .device_did,
            local.store.local_device_did()
        );
        let before = local.store.read_only_snapshot().unwrap();
        local
            .service
            .remove_contact(
                &local.store,
                &local.identity.profile,
                &remote_profile,
                crate::auth::now_ts(),
            )
            .await
            .unwrap();
        // Finish an in-flight read after removal, then start a fresh read.
        let original = accepted_contact(&before, &remote_profile).unwrap().unwrap();
        assert_eq!(original.remote_presence_device_did(), remote_device);
        assert_eq!(
            resolve_did_route(&remote_profile, &lookup).unwrap_err(),
            REMOVED_PROFILE_CONTACT
        );
    }
}
