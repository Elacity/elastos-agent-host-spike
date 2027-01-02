//! The little book of `examples/owned-copies`, compiled from Rust, for persons
//! who hold a numbered copy of it. `tests/fixtures/components/owned-copy` says
//! how it was built. Its code names the edition of the maker whose key is here.
use super::paid_app::Shown;
use super::*;
use crate::collaboration_profile_authority::tests::write_test_profile;
use crate::owned_copies::{self, Allowed, Change, CopyId, Edition, Offer};

const BOOK: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/components/owned-copy"
);
const WASM: &str = "four-seasons.component.wasm";
const BEN: &str = "person:local:ben";

async fn starts(home: &Home, cid: &str, person: &str) -> Result<(), BundleRefusal> {
    let principal = crate::resource_bridge::BridgePrincipal::for_test(person);
    let data = home.data();
    let started = home
        .runtime
        .start_resident_by_bundle(&data, cid, Some(principal));
    let (handle, _) = started.await?;
    home.runtime.stop_capsule_by_id(&handle.id.0).await.unwrap();
    Ok(())
}

/// Reads the pages as they come until one says `words`. The longest wait is for
/// the end of a loan, half a minute.
async fn until(shown: &mut Shown, words: &str) {
    while !shown.page.contains(words) {
        shown.next_within(900).await;
    }
}

#[tokio::test]
async fn a_copy_opens_for_its_holder_moves_as_a_gift_and_closes_when_a_loan_ends() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let maker = key(137);
    let home = Home::trusting(&[&maker]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    write_test_profile(&data, PERSON, "Ada");
    write_test_profile(&data, BEN, "Ben");
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&data);

    let may = Allowed {
        give: true,
        lend_days: 1,
        ..Allowed::default()
    };
    let edition = Edition::new(&did(&maker.verifying_key()), 1, "Four seasons", 3, 5, may).unwrap();
    let manifest = fs::read(Path::new(BOOK).join("capsule.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let item = serde_json::to_value(edition.policy()).unwrap();
    assert_eq!(manifest["access"], item, "the book is of another edition");
    // Everything up to the loan happened an hour ago.
    let now = crate::auth::now_ts;
    let earlier = now() - 3600;
    let enter = |at, what| drop(owned_copies::change(&data, at, |_, _| Ok(what)).unwrap());
    let signed = edition.sign(&maker).unwrap();
    enter(earlier, Change::Issued { signed });

    // The Home gets its rights check as it always does, with its providers.
    let caps = CapabilityManager::new(Arc::default(), Arc::default(), Arc::default());
    let pending = Arc::new(PendingRequestStore::new(caps.audit_log().clone()));
    // Home's own registry: the runtime does not keep it alive.
    let registry = Arc::new(ProviderRegistry::new());
    home.runtime
        .set_provider_registry(registry.clone(), caps.into(), pending, data.clone())
        .await;
    let folder = home.dir.path().join("source/four-seasons");
    fs::create_dir_all(&folder).unwrap();
    for file in ["capsule.json", WASM] {
        fs::copy(Path::new(BOOK).join(file), folder.join(file)).unwrap();
    }
    let cid = home.stage(&folder, &maker).await;

    let id = edition.policy().canonical_item_id();
    let person = |name| owned_copies::profile_of(&data, name).unwrap();
    let (ada, ben) = (person(PERSON), person(BEN));
    let copy = || CopyId {
        edition: id.clone(),
        number: 1,
    };
    let by = ada.clone();
    enter(
        earlier,
        Change::Bought {
            copy: copy(),
            by,
            price: 5,
        },
    );

    // Off, a numbered copy is an item that this Home has no check for.
    let refused = |answer: Result<(), BundleRefusal>| answer.unwrap_err().to_string();
    let off = refused(starts(&home, &cid, PERSON).await);
    assert!(off.contains("no rights check configured"), "{off}");
    crate::config_file::update(&data, |table| {
        table.insert(owned_copies::ENABLED_CONFIG_KEY.into(), true.into());
        Ok(())
    })
    .unwrap();
    let not_held = "this person has no copy that opens now";
    let his = refused(starts(&home, &cid, BEN).await);
    assert!(his.contains(not_held), "{his}");

    // Home's check, and then the book's own.
    let mut hers = Shown::start_for(&home, &cid, PERSON).await;
    until(&mut hers, "Copy 1 of 3").await;
    assert!(hers.page.contains("Spring"), "{}", hers.page);
    hers.press("next").await;
    assert!(hers.page.contains("Summer"), "{}", hers.page);
    hers.stop().await;

    let offers = |by: &str, to: &str, offer| Change::Offered {
        copy: copy(),
        by: by.into(),
        to: Some(to.into()),
        offer,
    };
    let takes = |by: &str| Change::Taken {
        copy: copy(),
        by: by.into(),
    };
    enter(earlier, offers(&ada, &ben, Offer::Gift {}));
    starts(&home, &cid, PERSON).await.unwrap();
    enter(earlier, takes(&ben));
    let hers = refused(starts(&home, &cid, PERSON).await);
    assert!(hers.contains(not_held), "{hers}");
    let mut his = Shown::start_for(&home, &cid, BEN).await;
    until(&mut his, "Copy 1 of 3").await;
    his.stop().await;

    // Ben lends it back for a minute that has begun already, so its end comes
    // while the book is open, and the book covers itself then.
    let began = now() - 30;
    enter(began, offers(&ben, &ada, Offer::Loan { minutes: 1 }));
    enter(began, takes(&ada));
    let mut hers = Shown::start_for(&home, &cid, PERSON).await;
    until(&mut hers, "lent to you").await;
    assert!(refused(starts(&home, &cid, BEN).await).contains(not_held));
    until(&mut hers, "You do not hold this copy now").await;
    assert!(!hers.page.contains("Spring"), "{}", hers.page);
    hers.stop().await;
    starts(&home, &cid, BEN).await.unwrap();
}
