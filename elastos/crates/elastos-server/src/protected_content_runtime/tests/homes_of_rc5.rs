//! What a buyer of the 2.1.0-rc.5 candidate keeps after the update.
use super::*;
use crate::home_of_2_1_fixture::{HomeOf21, NOTHING};
use crate::protected_content_runtime as pcr;
use elastos_protected_content_contracts::{
    KeyEnvelopeIdentityV1, PoolMintShareStatementV3, ProtectionExecutionPolicyV1,
    SignedPoolMintShareAnyV1, SignedPoolMintShareV3,
};

const BUYER: &str = "person:local:2084a2511a1954b534b8970ce5d9e655";
const WALLET: &str = "0x1c5a77d9fa7ef466951b2f01f724bca3a5820b63";

fn mint_of(name: &str) -> Digest32 {
    let id = name.trim_end_matches(".json");
    Digest32::new(hex::decode(id).unwrap().try_into().unwrap())
}

fn bought_mint(home: &HomeOf21) -> Digest32 {
    let [name] = home
        .names("protected-content/runtime-listings")
        .try_into()
        .unwrap();
    mint_of(&name)
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

#[test]
fn rc5_buyers_keep_their_purchases_and_library_files() {
    for name in ["buyer-v3", "buyer-v2"] {
        let home = HomeOf21::open_rc5(name);
        let before = home.files();
        let mint = bought_mint(&home);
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
                matches!(progress, RuntimeCustodyPurchaseProgress::Complete { .. }),
                "{progress:?}"
            );
        }
        assert_eq!(owned.address, WALLET);
        assert_eq!(owned.listing_sha256, listing.portable_package_digest());
        let profile = pcr::load_runtime_custody_profile_did(&home.dir, BUYER).unwrap();
        pcr::validate_runtime_custody_viewer_asset(&listing, BUYER, &profile, mint, &owned)
            .unwrap();
        let videos = "localhost://Users/dde5d1c6a6a0e0dd4459ecbd/Videos";
        let list = json!({"op": "list", "principal_id": BUYER, "uri": videos});
        let shelf = crate::library::handle_object_provider_raw_request(&home.dir, &list);
        let file = shelf["data"]["objects"]
            .as_array()
            .unwrap_or_else(|| panic!("{shelf}"))
            .iter()
            .find(|object| {
                object["metadata"]["protected_content"]["mint_id"]
                    == listing.package.mint_id.as_str()
            })
            .unwrap_or_else(|| panic!("{shelf}"));
        assert_eq!(file["uri"], format!("{videos}/Untitled.ddrm"));
        assert_eq!(home.changed(&before), NOTHING);
    }
}

#[test]
fn rc5_share_v3_loads_with_its_signed_policy() {
    for (name, policy) in [
        ("buyer-v3", ProtectionExecutionPolicyV1::LocalProviderV1),
        ("buyer-v2", ProtectionExecutionPolicyV1::PoolServedV2),
    ] {
        let home = HomeOf21::open_rc5(name);
        let listing = pcr::load_runtime_custody_listing(&home.dir, bought_mint(&home))
            .unwrap()
            .unwrap();
        let package = &listing.package;
        let share = pcr::listing_pool_mint_share(package).unwrap().unwrap();
        assert_eq!(share.execution_policy(), policy);
        let encoded = package.pool_mint_share_b64.clone().unwrap();
        assert_eq!(b64(&share.canonical_bytes().unwrap()), encoded);

        let content = HomeOf21::open_rc5(&format!("{name}-content"));
        let document = content
            .dir
            .join(&package.metadata_cid)
            .join("metadata.json");
        let document: Value = serde_json::from_slice(&fs::read(document).unwrap()).unwrap();
        let dataset = pcr::shared_read_dataset(&document).unwrap().unwrap();
        assert_eq!(
            dataset.pool_mint_share_b64.as_deref(),
            Some(encoded.as_str())
        );
    }

    let home = HomeOf21::open_rc5("buyer-v3");
    let listing = pcr::load_runtime_custody_listing(&home.dir, bought_mint(&home))
        .unwrap()
        .unwrap();
    let package = &listing.package;
    let envelope =
        KeyEnvelopeIdentityV1::from_canonical_bytes(&unb64(&package.key_envelope_identity_base64))
            .unwrap();
    let sealed = package.sealed_policy().unwrap().unwrap();
    let kid = sealed.content_access_id();
    let encoded = package.pool_mint_share_b64.as_deref().unwrap();
    assert!(pcr::verify_pool_mint_share(Some(encoded), &envelope, kid, Some(&sealed)).is_ok());
    // The origin is required, and so is the item's own KID.
    assert!(pcr::verify_pool_mint_share(Some(encoded), &envelope, kid, None).is_err());
    let other_kid = ContentAccessIdV1::new([0x42; 16]).unwrap();
    assert!(
        pcr::verify_pool_mint_share(Some(encoded), &envelope, other_kid, Some(&sealed)).is_err()
    );

    let SignedPoolMintShareAnyV1::V3(share) =
        SignedPoolMintShareAnyV1::from_canonical_bytes(&unb64(encoded)).unwrap()
    else {
        panic!("a V3 share");
    };
    let statement = share.statement();
    let restated = |policy, contract| {
        PoolMintShareStatementV3::new(
            *statement.pool(),
            statement.minter_runtime_issuer(),
            statement.key_envelope().clone(),
            statement.content_access_id(),
            statement.origin_chain_id(),
            contract,
            policy,
        )
        .unwrap()
    };
    // Another policy under the same signature.
    let changed = SignedPoolMintShareV3::new(
        restated(
            ProtectionExecutionPolicyV1::PoolServedV2,
            *statement.rights_contract(),
        ),
        share.runtime_signature().to_vec(),
    )
    .unwrap();
    let changed = b64(&changed.canonical_bytes().unwrap());
    assert!(pcr::verify_pool_mint_share(Some(&changed), &envelope, kid, Some(&sealed)).is_err());
    // A valid signature of the same minter for another rights contract.
    let (minter, _) = elastos_identity::derive_did(&[0x5a; 32]);
    let foreign = restated(statement.execution_policy(), [0xee; 20]);
    let signature = minter.sign(&foreign.canonical_bytes().unwrap()).to_bytes();
    let foreign = SignedPoolMintShareV3::new(foreign, signature.to_vec()).unwrap();
    foreign.verify_signature().unwrap();
    let foreign = b64(&foreign.canonical_bytes().unwrap());
    assert!(pcr::verify_pool_mint_share(Some(&foreign), &envelope, kid, Some(&sealed)).is_err());
}

#[test]
fn absent_setting_stays_on_for_a_home_with_purchases() {
    for name in ["buyer-v3", "buyer-v2"] {
        let home = HomeOf21::open_rc5(name);
        let before = home.files();
        let config = home.dir.join("config.toml");
        assert!(pcr::protected_content_enabled(&home.dir));
        assert_eq!(home.changed(&before), NOTHING);
        for (text, on) in [
            ("protected_content = false\n", false),
            ("protected_content = true\n", true),
            ("protected_content = \"true\"\n", false),
            ("protected_content = [\n", false),
            ("other = true\n", true),
        ] {
            fs::write(&config, text).unwrap();
            assert_eq!(pcr::protected_content_enabled(&home.dir), on, "{text}");
            assert_eq!(fs::read_to_string(&config).unwrap(), text);
        }
        fs::remove_file(&config).unwrap();
        assert!(pcr::protected_content_enabled(&home.dir));
    }
    let fresh = tempfile::tempdir().unwrap();
    assert!(!pcr::protected_content_enabled(fresh.path()));
    fs::create_dir_all(fresh.path().join("protected-content/runtime-purchases/ab")).unwrap();
    assert!(!pcr::protected_content_enabled(fresh.path()));
}

/// Each store of a purchase, an unfinished purchase, an own item or a
/// listing keeps an absent setting on by itself.
#[test]
fn absent_setting_stays_on_for_a_home_with_any_item_of_its_own() {
    let stores = [
        ("buyer-v3", "runtime-purchases"),
        ("buyer-v3", "market-purchases"),
        ("buyer-v3", "runtime-listings"),
        ("paying", "runtime-purchases"),
        ("creator", "runtime-listings"),
        ("creator", "runtime-mint"),
        ("creator", "runtime-pool-mints"),
        ("creator", "runtime-mint-pending-terms"),
        ("creator", "pending-finality"),
        ("creator", "policy-seals"),
        ("kit", "creator-recovery-wraps"),
        ("share-owner", "runtime-mint"),
    ];
    for (name, store) in stores {
        let home = if name == "buyer-v3" {
            HomeOf21::open_rc5(name)
        } else {
            HomeOf21::open(name)
        };
        let root = home.dir.join("protected-content");
        for entry in fs::read_dir(&root).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() == store {
                continue;
            }
            if path.is_dir() {
                fs::remove_dir_all(path).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
        }
        let config = home.dir.join("config.toml");
        fs::write(&config, "other = true\n").unwrap();
        assert!(pcr::protected_content_enabled(&home.dir), "{name} {store}");
        fs::write(&config, "protected_content = false\n").unwrap();
        assert!(!pcr::protected_content_enabled(&home.dir), "{name} {store}");
        fs::remove_file(&config).unwrap();
        assert!(pcr::protected_content_enabled(&home.dir), "{name} {store}");
        for record in home.files().into_keys() {
            let record = home.dir.join(record);
            if record.starts_with(root.join(store)) && !record.to_str().unwrap().ends_with(".lock")
            {
                fs::remove_file(record).unwrap();
            }
        }
        assert!(!pcr::protected_content_enabled(&home.dir), "{name} {store}");
    }
    // What else the candidate writes for an item of its own.
    for record in [
        "runtime-listing-sources/ab.json",
        "runtime-mint-staging/ab/identity",
        "market-resales/ab/1-0x0-0x1.json",
        "earnings-operatives/ab.json",
        "earnings-withdrawals/ab/0x0-0x1.json",
        "listing-copy-placements.json",
        "creator-channels.json",
    ] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("protected-content").join(record);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path.with_file_name(".lock"), "").unwrap();
        assert!(!pcr::protected_content_enabled(home.path()), "{record}");
        fs::write(&path, "{}").unwrap();
        assert!(pcr::protected_content_enabled(home.path()), "{record}");
    }
    for name in ["pool", "dismissed", "directory-no"] {
        let home = HomeOf21::open(name);
        assert!(!pcr::protected_content_enabled(&home.dir), "{name}");
    }
}

#[test]
fn an_unconfined_decrypt_provider_is_refused() {
    let mut status = protected_content_decrypt_provider_status();
    pcr::require_protected_content_decrypt_provider_status(&status).unwrap();
    for tier in ["none", "micro_vm_isolated", "hardware_attested"] {
        status["data"]["isolation_tier"] = json!(tier);
        assert!(pcr::require_protected_content_decrypt_provider_status(&status).is_err());
    }
    status["data"]
        .as_object_mut()
        .unwrap()
        .remove("isolation_tier");
    assert!(pcr::require_protected_content_decrypt_provider_status(&status).is_err());
}
