//! What a Home of 2.1.0-rc.4 holds is here after the update: bought and published
//! items, pools, shares kept for others, limits of rights, answers in Custody.
use super::*;
use crate::home_of_2_1_fixture::{HomeOf21, NOTHING};
use crate::protected_content_runtime as pcr;
use elastos_protected_content_contracts::SignedPoolMintShareAnyV1;
use elastos_protected_content_custody::NodeCustodySecretKeyV1;

const BUYER: &str = "person:local:2084a2511a1954b534b8970ce5d9e655";
const CREATOR: &str = "person:local:44e5544867077cf840f6eca638f14ac3";

fn mint_of(name: &str) -> Digest32 {
    let id = name.trim_end_matches(".json").trim_end_matches(".bin");
    Digest32::new(hex::decode(id).unwrap().try_into().unwrap())
}

/// The mints in the journal of this Home.
fn mints(home: &HomeOf21) -> Vec<Digest32> {
    let names = home.names("protected-content/runtime-mint");
    let is_mint = |name: &&String| !name.contains('-');
    names
        .iter()
        .filter(is_mint)
        .map(|name| mint_of(name))
        .collect()
}

#[test]
fn a_bought_item_is_owned() {
    let home = HomeOf21::open("bought");
    let before = home.files();
    let mint = mint_of(&home.names("protected-content/runtime-listings")[0]);
    let listing = pcr::load_runtime_custody_listing(&home.dir, mint)
        .unwrap()
        .unwrap();
    let market = crate::protected_content_market::load_runtime_market_purchase_by_key(
        &home.dir,
        BUYER,
        &listing.package.chain_namespace,
        &listing.package.ledger,
        &listing.package.token_id,
    )
    .unwrap()
    .expect("the purchase in Marketplace");
    let owned = pcr::load_runtime_custody_purchase(&home.dir, BUYER, mint)
        .unwrap()
        .expect("the item in Library");
    for progress in [&market.progress, &owned.progress] {
        assert!(
            matches!(
                progress,
                pcr::RuntimeCustodyPurchaseProgress::Complete { .. }
            ),
            "{progress:?}"
        );
    }
    assert_eq!(owned.mint_id, listing.package.mint_id);
    // The pool that can open it.
    crate::protected_content_config::verify_installed_custody_composition(&home.dir).unwrap();
    assert_eq!(home.changed(&before), NOTHING);
}

#[test]
fn a_published_item_keeps_its_mint_its_keys_and_its_wait() {
    let home = HomeOf21::open("creator");
    let before = home.files();
    let [mint] = mints(&home)[..] else {
        panic!("one mint");
    };
    let journal = pcr::runtime_mint_journal(&home.dir).load(mint).unwrap();
    let terminal = journal.creator_state().and_then(|state| state.terminal());
    let terminal = terminal.expect("the settled mint");
    let listing = pcr::load_runtime_custody_listing(&home.dir, mint)
        .unwrap()
        .unwrap();
    assert_eq!(listing.package.token_id, terminal.token_id());
    let wrap = pcr::load_creator_recovery_wrap(&home.dir, mint).unwrap();
    let wrap = wrap.expect("the key of the item");
    assert_eq!(
        wrap.envelope_commitment(),
        journal.draft().content_key_commitment()
    );
    // Its transaction waits to be final, and Creator goes on with that.
    let waits = pcr::creator_finality_watcher::creator_pending_finality_ready_at(
        &home.dir,
        terminal.chain_namespace(),
        terminal.ledger(),
        terminal.token_id(),
        0,
    );
    assert!(waits.unwrap().is_some());
    let terms = pcr::pending_terms::load(
        &home.dir,
        CREATOR,
        "localhost://Users/c5149ba562eeacbba8a73da2/Documents/market-asset-proof.mp4",
        "protected_principal_root",
    )
    .unwrap()
    .expect("the terms that were saved before the keys were");
    assert_eq!(terms.desired_terms.copies(), "0x1");
    assert_eq!(home.changed(&before), NOTHING);
}

/// A mint with two of three members: the owner of the pool and one member hold
/// their shares, and a share for the third one waits at both.
#[test]
fn shares_kept_for_others_open_and_wait_for_their_member() {
    let owner = HomeOf21::open("share-owner");
    let member = HomeOf21::open("share-member");
    let before = (owner.files(), member.files());
    let [mint] = mints(&owner)[..] else {
        panic!("one mint");
    };
    let journal = pcr::runtime_mint_journal(&owner.dir).load(mint).unwrap();
    let evidence = journal.quorum_evidence().expect("two receipts");
    let share = pcr::runtime_pool_mint_record(&owner.dir, mint)
        .unwrap()
        .unwrap();
    let share = base64::engine::general_purpose::STANDARD
        .decode(share.mint_share_base64)
        .unwrap();
    let share = SignedPoolMintShareAnyV1::from_canonical_bytes(&share).unwrap();
    assert!(share.origin().is_some(), "it names its chain and contract");
    let device = fs::read(owner.dir.join("identity/device.key")).unwrap();
    let device = SigningKey::from_bytes(&device.try_into().unwrap());
    let issuer = RuntimeOperationIssuerKeyV1::new(device.verifying_key().to_bytes()).unwrap();

    let key = |root: &Path, name: &str| -> [u8; 32] {
        let text = fs::read_to_string(root.join(name)).unwrap();
        hex::decode(text.trim()).unwrap().try_into().unwrap()
    };
    for home in [&owner, &member] {
        let roots = pcr::custody_provider_root_paths(&home.dir).unwrap();
        let [root] = roots.as_slice() else {
            panic!("one pool: {roots:?}");
        };
        let root = pcr::custody_root_dir(&home.dir, root);
        let node = SigningKey::from_bytes(&key(&root, "node-signing-key"));
        let node = NodePublicKey::new(node.verifying_key().to_bytes()).unwrap();
        assert_ne!(node, evidence.missing_recipient());
        let store = elastos_protected_content_custody::NodeLocalShareStoreV1::new(
            node,
            pcr::custody_node_share_store_dir(&root).unwrap(),
        );
        let secret = zeroize::Zeroizing::new(key(&root, "node-custody-secret"));
        let secret = NodeCustodySecretKeyV1::from_guarded_bytes(secret).unwrap();
        let kept =
            store.load_node_share_if_present(journal.draft().key_envelope(), issuer, &secret);
        assert!(kept.unwrap().is_some(), "the share opens");
        assert!(crate::carrier::mint_handoff_storage_bytes(&home.dir).unwrap() > 0);
        let copies = home
            .dir
            .join("protected-content/custody-member-copies.json");
        let copies: Value = serde_json::from_slice(&fs::read(copies).unwrap()).unwrap();
        let [copy] = copies["copies"].as_array().unwrap().as_slice() else {
            panic!("one copy: {copies}");
        };
        let copy = copy["cid"].as_str().unwrap();
        let copy = crate::custody_consent::member_copy(&home.dir, copy).unwrap();
        assert!(
            copy.expect("the copy").prelisting,
            "it waits for its listing"
        );
    }
    let served = crate::custody_consent::served_pools(&member.dir).unwrap();
    let [entry] = served.entries.values().collect::<Vec<_>>()[..] else {
        panic!("one served pool");
    };
    assert!(entry.descriptor.is_some() && served.v1_needs_attention.is_empty());
    for (home, before) in [(&owner, &before.0), (&member, &before.1)] {
        assert_eq!(home.changed(before), NOTHING);
    }
}

#[test]
fn a_pool_of_three_homes_keeps_its_members() {
    let home = HomeOf21::open("pool");
    let pool = crate::custody_pool_setup::read_pool(&home.dir)
        .unwrap()
        .unwrap();
    let mut members: Vec<_> = pool
        .members
        .iter()
        .map(|member| {
            let name = |value: &Option<String>| value.clone().unwrap();
            assert!(member.registered);
            (
                name(&member.run_by),
                name(&member.location),
                member.this_home,
            )
        })
        .collect();
    members.sort();
    let member = |name: &str, place: &str, here| (name.to_owned(), place.to_owned(), here);
    assert_eq!(
        members,
        [
            member("Alice", "Lisbon", false),
            member("Bob", "Oslo", false),
            member("Home", "Paris", true),
        ]
    );
    assert!(pool.cards_kept && pool.term.days == 365);
    let checked = crate::custody_pool_setup::verify(&home.dir).unwrap();
    assert_eq!(checked.fingerprint_full, pool.fingerprint_full);

    let home = HomeOf21::open("dismissed");
    let asked = crate::custody_owner_requests::node_requests_view(&home.dir, 0).unwrap();
    let [asked] = asked.as_slice() else {
        panic!("one request");
    };
    let dismissed = crate::custody_owner_requests::OwnerRequestState::Dismissed;
    assert!(asked.state == dismissed && asked.card.is_none());
}

/// A right for a limited number of uses has the uses left that it had.
#[tokio::test]
async fn limits_of_rights_count_on() {
    use elastos_runtime::capability::{token::TokenId, CapabilityStore};
    let home = HomeOf21::open("paying");
    let folder = home.dir.join("capability_store");
    let [once_of_three, spent, taken_back] = [1, 2, 3].map(|id| TokenId::from_bytes([id; 16]));
    for _ in 0..2 {
        let store = CapabilityStore::with_persistence(&folder).await.unwrap();
        assert_eq!(store.current_epoch(), 1);
        assert_eq!(store.get_use_count(&once_of_three).await, 1);
        assert!(!store.has_exceeded_uses(&once_of_three, 3).await);
        assert!(store.has_exceeded_uses(&spent, 1).await);
        assert!(!store.is_token_revoked(&spent).await);
        assert!(store.is_token_revoked(&taken_back).await);
        store.persist().await.unwrap();
    }
}
