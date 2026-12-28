//! A Home in which everything was used starts again, updates, and keeps it all.

use super::*;
use elastos_runtime::capability::{
    Action, CapabilityManager, CapabilityStore, CapabilityToken, ResourceId, TokenConstraints,
};
use std::path::Path;

/// What was used in this Home, by the file that each use leaves. A `*` is any name.
const USED: [&str; 9] = [
    "protected-content/runtime-mint/*",
    "protected-content/runtime-pool-mints/*.json",
    "protected-content/custody-member-copies.json",
    "protected-content/custody-node-requests-out.json",
    "protected-content/custody-provider/inactive/data/node-shares/*",
    "protected-content/custody-provider/pools/*/data/node-shares/*",
    "Users/*/.AppData/ElastOS/Runtime/transaction-effects*.json",
    "Local/Shared/System/*/public-directory-policy.json",
    "capability_store/use_counts",
];

fn there(folder: &Path, place: &str) -> bool {
    let (name, rest) = match place.split_once('/') {
        Some((name, rest)) => (name, Some(rest)),
        None => (place, None),
    };
    let (start, end) = name.split_once('*').unwrap_or((name, ""));
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).any(|path| {
        let own = path.file_name().unwrap().to_string_lossy();
        let fits = own == name
            || name.contains('*')
                && own.len() >= start.len() + end.len()
                && own.starts_with(start)
                && own.ends_with(end);
        fits && rest.map_or(path.exists(), |rest| there(&path, rest))
    })
}

/// Adds the files of `from` that `to` does not have.
fn add(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let (from, to) = entry
            .map(|entry| (entry.path(), to.join(entry.file_name())))
            .unwrap();
        if from.is_dir() {
            add(&from, &to);
        } else if from.is_file() && !to.exists() {
            std::fs::copy(from, to).unwrap();
        }
    }
}

async fn rights(home: &Path) -> CapabilityManager {
    let store = CapabilityStore::with_persistence(home.join("capability_store")).await;
    CapabilityManager::load_or_generate(
        home,
        std::sync::Arc::new(store.unwrap()),
        std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
        std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    )
    .unwrap()
}

async fn used(rights: &CapabilityManager, right: &CapabilityToken) -> bool {
    let photo = ResourceId::new("localhost://Users/self/Pictures/photo.jpg");
    let answer = rights.validate(right, "viewer", Action::Read, &photo, None);
    answer.await.is_ok()
}

#[tokio::test]
async fn a_home_in_which_everything_was_used_starts_again_and_updates() {
    let _guard = enter_heavy_protected_content_gateway_mock_test_guard().await;
    reset_mock_chain_raw_requests();
    reset_mock_protected_content_chain_mode();
    reset_mock_protected_content_purchase_fixture();
    set_mock_protected_content_purchase_native();

    // Something of one's own published and paid for, and a Recovery Kit.
    let asset = publish_two_runtime_market_asset().await;
    let home = asset._runtime_a.path();
    let creator = &asset._creator;
    let person =
        crate::auth::load_principal_for_proof_binding(home, &creator.proof_binding_id).unwrap();
    let kit = super::super::recovery::export_full_recovery_bundle_response(
        &asset._app_a,
        home,
        creator,
        &person,
    )
    .await;
    assert_eq!(kit.status(), StatusCode::OK);
    let kit = axum::body::to_bytes(kit.into_body(), usize::MAX).await;
    let kit: Value = serde_json::from_slice(&kit.unwrap()).unwrap();
    assert!(kit["data_kit"].is_object());

    // A Yes to both public lists.
    for list in [&MARKET_DIRECTORY, &CREATOR_CHANNEL_DIRECTORY] {
        list.store_policy(home, &person.principal_id, 1).unwrap();
    }

    // Custody's own files, as the same Home would have them.
    let (_running, custody) = crate::custody_consent::tests::home_that_used_custody().await;
    add(
        &custody.join("protected-content"),
        &home.join("protected-content"),
    );

    // One right for three uses, used once, and one for one use, used up.
    let manager = rights(home).await;
    let grant = |uses| {
        let photo = ResourceId::new("localhost://Users/self/Pictures/photo.jpg");
        let limit = TokenConstraints::new(0, false, None, Some(uses));
        manager.grant("viewer", photo, Action::Read, limit, None)
    };
    let (three, one) = (grant(3), grant(1));
    assert!(used(&manager, &three).await && used(&manager, &one).await);
    drop(manager);

    let unused: Vec<_> = USED.iter().filter(|place| !there(home, place)).collect();
    assert!(unused.is_empty(), "nothing used {unused:?}");

    crate::host_lock::authorize_host_process_start(home).unwrap();
    crate::update::tests::installer::installs_3_0_0_and_updates_to_3_0_1(home).await;
    crate::host_lock::authorize_host_process_start(home).unwrap();
    let store = CapabilityStore::with_persistence(home.join("capability_store")).await;
    let store = store.unwrap();
    assert_eq!(store.get_use_count(three.id()).await, 1);
    assert_eq!(store.get_use_count(one.id()).await, 1);
    let manager = rights(home).await;
    assert!(used(&manager, &three).await);
    assert!(!used(&manager, &one).await, "it was for one use");
}
