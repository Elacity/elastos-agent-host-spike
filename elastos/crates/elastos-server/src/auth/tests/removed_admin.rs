//! What a Recovery Kit of a removed person gives back.
use super::*;

/// A record whose passkeys were all removed gives its files back, not its role.
#[cfg(unix)]
#[test]
fn recovered_root_reassignment_leaves_a_removed_admins_role_behind() {
    let data_dir = tempfile::tempdir().unwrap();
    let (reassignment, current, _) = recovered_root_reassignment_fixture(data_dir.path());
    let removed = upsert_principal_for_binding_as_role(
        data_dir.path(),
        passkey_binding_with_credential("credential-removed", 1, 10, 10),
        reassignment.recovered_principal_id.clone(),
        RuntimePrincipalRole::Admin,
        10,
    )
    .unwrap();
    let home_admin = import_admin(data_dir.path());
    revoke_passkey_binding(data_dir.path(), &removed.proof_binding_id, now_ts()).unwrap();

    let recovered =
        commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment).unwrap();

    assert_eq!(recovered.proof_binding_id, current.proof_binding_id);
    assert_eq!(recovered.principal_id, removed.principal_id);
    assert_eq!(recovered.role, RuntimePrincipalRole::Guest);
    let admins = active_passkey_principals(data_dir.path())
        .unwrap()
        .into_iter()
        .filter(is_admin)
        .map(|principal| principal.proof_binding_id)
        .collect::<Vec<_>>();
    assert_eq!(admins, [home_admin.proof_binding_id]);
}

/// A Home without any active Admin is recovered by a removed Admin's Kit. A
/// removed Guest's Kit does not make an Admin.
#[cfg(unix)]
#[test]
fn recovered_root_reassignment_recovers_a_home_without_an_active_admin() {
    for role in [RuntimePrincipalRole::Admin, RuntimePrincipalRole::Guest] {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        let removed = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-removed", 1, 10, 10),
            reassignment.recovered_principal_id.clone(),
            role,
            10,
        )
        .unwrap();
        revoke_passkey_binding(data_dir.path(), &removed.proof_binding_id, now_ts()).unwrap();
        match commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment) {
            Ok(recovered) => {
                assert_eq!(role, RuntimePrincipalRole::Admin);
                assert_eq!(recovered.role, role);
            }
            Err(error) => {
                assert_eq!(role, RuntimePrincipalRole::Guest, "{error}");
                assert!(error.to_string().contains("active admin"), "{error}");
            }
        }
    }
}

/// An import moves the passkey to the account of the kit. The account it leaves
/// keeps its protection and has no record. A plain file there, such as the one
/// Finder writes, is protected by the command that Home names, and Home starts.
#[cfg(unix)]
#[test]
fn a_plain_file_of_an_account_left_by_an_import_gets_protected() {
    use crate::api::auth_gateway::{
        finalize_configured_principal_root_migrations_with_writer as clean_up,
        migrate_configured_principal_roots_offline as upgrade,
        verify_configured_principal_roots_ready as start,
    };
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let (reassignment, left, _) = recovered_root_reassignment_fixture(&dir);
    import_admin(&dir);
    let (id, root) = (&left.principal_id, &left.localhost_root);
    store_test_principal_root_protection_for(&dir, id, root);
    let uri = |name: &str| format!("{root}/Documents/{name}");
    let path = |name: &str| rooted_localhost_fs_path(&dir, &uri(name)).unwrap();
    let (kept, plain) = ("kept.md", ".DS_Store");
    write_principal_root_object(&dir, id, root, &uri(kept), &path(kept), b"kept").unwrap();
    commit_recovered_root_reassignment_for_test(&dir, reassignment).unwrap();
    assert!(stored_principal_record(&dir, id).unwrap().is_none());
    start(&dir).unwrap();

    std::fs::write(path(plain), b"finder").unwrap();
    let closed = start(&dir).unwrap_err();
    assert!(closed.is::<PrincipalRootMigrationRequiredV1>(), "{closed}");
    let backup = |name: &str| dir.join(format!("backups/principal-root-upgrade-{name}"));
    // A run that stops on the way leaves the file as it was.
    for (name, fault) in [
        ("prepared", PrincipalRootMigrationTestFault::JournalPrepared),
        ("stopped", PrincipalRootMigrationTestFault::Commit(0)),
    ] {
        inject_principal_root_migration_test_fault(&dir, fault);
        let stopped = upgrade(&dir, &backup(name)).unwrap_err().to_string();
        assert!(stopped.starts_with("injected"), "{stopped}");
        assert!(!stopped.contains("recovery also failed"), "{stopped}");
        assert_eq!(std::fs::read(path(plain)).unwrap(), b"finder");
        std::fs::remove_dir_all(backup(name)).unwrap();
    }
    let receipt = upgrade(&dir, &backup("done")).unwrap();
    assert_eq!((&*receipt.status, receipt.object_count), ("migrated", 1));
    start(&dir).unwrap();
    let writer = crate::install_transaction::InstallationGuard::acquire(&dir).unwrap();
    assert_eq!(clean_up(&dir, &dir.join("elastos"), &writer).unwrap(), 1);
    for (name, bytes) in [(kept, &b"kept"[..]), (plain, b"finder")] {
        assert_ne!(std::fs::read(path(name)).unwrap(), bytes);
        let opened = read_principal_root_object_locked(&dir, id, root, &uri(name), &path(name));
        assert_eq!(opened.unwrap(), bytes);
        // Nobody is signed in to that account, so nobody opens its files.
        let refused = read_principal_root_object(&dir, id, root, &uri(name), &path(name));
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("no stored record"), "{refused}");
    }

    // Only the address of the protection itself, and only what lies under it.
    let other = principal_localhost_root("person:local:somebody-else");
    for (root, object_uri) in [
        (root.clone(), format!("{other}/Documents/a.txt")),
        (other.clone(), format!("{other}/Documents/a.txt")),
    ] {
        let plan = PrincipalRootMigrationPlanV1 {
            schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
            principal_id: id.clone(),
            localhost_root: root,
            objects: vec![PrincipalRootMigrationSelectionV1 {
                object_uri,
                plaintext_sha256: sha256_label(b"finder"),
            }],
        };
        let refused = validate_principal_root_migration_plan(&dir, &plan).unwrap_err();
        assert!(
            refused.to_string().contains("no stored record"),
            "{refused}"
        );
    }
}
