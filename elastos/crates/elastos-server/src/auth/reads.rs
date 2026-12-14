//! Verified Auth snapshots for readiness, principals and audit-chain reads.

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

/// Stored principals and guest policy from one verified Auth read.
pub(crate) struct PrincipalView {
    verified: VerifiedAuth,
}

impl PrincipalView {
    pub(crate) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    pub(crate) fn by_id(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|p| p.principal_id == id)
    }

    /// Presence matches a stored binding. A live-person check also requires
    /// the quarantine check in `load_principal_for_proof_binding`.
    pub(crate) fn by_proof_binding(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|p| p.proof_binding_id == id)
    }

    fn into_principals(self) -> Vec<PrincipalRecord> {
        self.verified.state.principals
    }

    fn into_passkeys(self) -> impl Iterator<Item = PrincipalRecord> {
        self.into_principals()
            .into_iter()
            .filter(|principal| principal.proof_binding.passkey.is_some())
    }

    fn guest_registration_enabled(&self) -> bool {
        self.verified.state.guest_registration_enabled
    }
}

/// Agent code receives only the owner's principals from the sign-in file.
pub(crate) fn load_owner_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?.into_principals())
}

pub fn list_passkey_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?.into_passkeys().collect())
}

pub fn active_passkey_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?
        .into_passkeys()
        .filter(active_passkey)
        .collect())
}

pub fn guest_registration_enabled(data_dir: &Path) -> anyhow::Result<bool> {
    Ok(PrincipalView::read(data_dir)?.guest_registration_enabled())
}

pub fn load_principal_for_proof_binding(
    data_dir: &Path,
    proof_binding_id: &str,
) -> anyhow::Result<PrincipalRecord> {
    if proof_binding_id.starts_with("proof:signin-wallet:") {
        return wallet_signin::principal(data_dir, proof_binding_id);
    }
    let view = PrincipalView::read(data_dir)?;
    let principal = view
        .by_proof_binding(proof_binding_id)
        .ok_or_else(|| anyhow!("proof binding not found"))?;
    refuse_named_quarantine(view.verified.state(), &principal.principal_id)?;
    Ok(principal.clone())
}

/// Retained rows and their boundary from one verified read.
pub(crate) struct AuditChainView {
    verified: VerifiedAuth,
}

impl AuditChainView {
    pub(crate) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    pub(crate) fn rows(&self) -> &[RuntimeAuditEventV1] {
        &self.verified.state.audit
    }

    pub(crate) fn into_rows(self) -> Vec<RuntimeAuditEventV1> {
        self.verified.state.audit
    }

    /// Resolve a failed stop's actor from the same snapshot as the chain.
    pub(crate) fn stop_principal(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|principal| principal.principal_id == id)
    }

    pub(crate) fn chain_rolled_off(&self, at: u64) -> bool {
        row_rolled_off(self.verified.state(), at)
    }

    pub(crate) fn landed(
        &self,
        at: u64,
        matches: impl FnMut(&RuntimeAuditEventV1) -> bool,
    ) -> bool {
        self.rows().iter().any(matches) || self.chain_rolled_off(at)
    }
}

// With an anchor, only a strictly older retained event proves coverage.
fn row_rolled_off(state: &AuthState, at: u64) -> bool {
    let oldest = state.audit.first().map(|event| event.occurred_at);
    !(state.audit_chain_anchor.is_none() || oldest.is_some_and(|oldest| oldest < at))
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
