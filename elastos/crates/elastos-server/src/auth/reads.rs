//! One verified Auth snapshot, reused by readiness.

use std::path::Path;

use anyhow::anyhow;

use super::*;

/// Auth state that has already passed the audit-chain and activation checks.
pub(crate) struct VerifiedAuth {
    state: AuthState,
}

impl VerifiedAuth {
    pub(crate) fn state(&self) -> &AuthState {
        &self.state
    }

    pub(crate) fn protections(&self) -> &[PrincipalRootProtectionV1] {
        &self.state.principal_root_protections
    }
}

/// Read and check Auth once. The device key is read only when a chain or an
/// activation record needs the Runtime DID, and a missing key is not created.
pub(crate) fn verify_ready(data_dir: &Path) -> anyhow::Result<VerifiedAuth> {
    let (state, _) = super::load_auth_state_with_identity(data_dir)?;
    Ok(VerifiedAuth { state })
}

fn with_verified_snapshot<T>(
    data_dir: &Path,
    body: impl FnOnce(&VerifiedAuth) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _object_guard = super::principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = super::lock_principal_root_lifecycle(data_dir)?;
    super::require_no_principal_root_migration_journal(data_dir)?;
    let verified = verify_ready(data_dir)?;
    body(&verified)
}

pub(super) fn declared_principal_roots_ready(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
) -> anyhow::Result<Vec<String>> {
    with_verified_snapshot(data_dir, |verified| {
        readiness_from_snapshot(data_dir, declarations, verified)
    })
}

pub(crate) fn configured_principal_roots_ready(
    data_dir: &Path,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<Vec<String>> {
    with_verified_snapshot(data_dir, |verified| {
        let declarations = declarations_from(verified.protections())?;
        readiness_from_snapshot(data_dir, &declarations, verified)
    })
}

fn readiness_from_snapshot(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    verified: &VerifiedAuth,
) -> anyhow::Result<Vec<String>> {
    let preflight = preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        declarations,
        PrincipalRootScanMode::Readiness,
        verified.state(),
    )?;
    if let Some(unencrypted) = preflight.unencrypted {
        return Err(unencrypted.into());
    }
    Ok(preflight.notices.iter().map(ToString::to_string).collect())
}

pub(super) fn preflight_declared_principal_root_upgrade_with_state(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    mode: PrincipalRootScanMode,
    state: &AuthState,
) -> anyhow::Result<super::PrincipalRootUpgradePreflight> {
    let mut protections = std::collections::BTreeMap::new();
    for protection in &state.principal_root_protections {
        super::validate_sign_in_file_protection(protection)?;
        let key = (
            protection.principal_id.clone(),
            protection.localhost_root.clone(),
        );
        if protections.insert(key, protection.clone()).is_some() {
            anyhow::bail!("configured principal-root protections contain a duplicate binding");
        }
    }
    let mut declared = std::collections::BTreeMap::new();
    for declaration in declarations {
        let key = (
            declaration.principal_id.clone(),
            declaration.localhost_root.clone(),
        );
        if declared.insert(key, declaration).is_some() {
            anyhow::bail!("principal-root upgrade declarations contain a duplicate binding");
        }
    }
    if protections.keys().ne(declared.keys()) {
        anyhow::bail!(
            "principal-root upgrade declarations must exactly match configured protections"
        );
    }

    let mut preflight = super::PrincipalRootUpgradePreflight::default();
    for (key, protection) in protections {
        let declaration = declared
            .get(&key)
            .ok_or_else(|| anyhow!("principal-root upgrade declaration disappeared"))?;
        let scan = super::scan_principal_root_with_protection(
            data_dir,
            &declaration.principal_id,
            &declaration.localhost_root,
            &declaration.inventory,
            Some(&protection),
            mode,
        )?;
        preflight.notices.extend(scan.notices);
        if !scan.selections.is_empty() {
            let plan = PrincipalRootMigrationPlanV1 {
                schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
                principal_id: declaration.principal_id.clone(),
                localhost_root: declaration.localhost_root.clone(),
                objects: scan.selections,
            };
            super::validate_principal_root_migration_plan(data_dir, &plan)?;
            preflight.plans.push(plan);
        }
        if preflight.unencrypted.is_none() {
            preflight.unencrypted = super::principal_root_migration_required(
                data_dir,
                &declaration.principal_id,
                &declaration.localhost_root,
                &scan.plaintext,
            )
            .filter(|_| mode == PrincipalRootScanMode::Readiness);
        }
    }
    Ok(preflight)
}
