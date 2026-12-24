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

    let recovered = commit_recovered_root_reassignment(data_dir.path(), reassignment).unwrap();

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
        match commit_recovered_root_reassignment(data_dir.path(), reassignment) {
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
