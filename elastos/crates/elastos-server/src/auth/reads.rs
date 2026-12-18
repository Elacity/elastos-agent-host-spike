//! Verified Auth snapshots for readiness, principals, sessions, owner setup and audit reads.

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

    pub(crate) fn owner_setup_completed(&self) -> bool {
        super::setup_lifecycle::setup_closed(&self.state)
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

    pub(crate) fn into_principals(self) -> Vec<PrincipalRecord> {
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

/// A session decision requires both stores. Keep wallet grants separate from
/// the verified Auth snapshot and look up its own grants first.
struct SessionGrantView {
    verified: VerifiedAuth,
    wallet_sessions: Vec<StoredAuthSession>,
}

impl SessionGrantView {
    fn read(data_dir: &Path) -> anyhow::Result<Self> {
        let verified = verify_ready(data_dir)?;
        let wallet_sessions = wallet_signin::sessions(data_dir, verified.state())
            .context("failed to read the wallet sign-in store")?;
        Ok(Self {
            verified,
            wallet_sessions,
        })
    }

    fn sessions(&self) -> impl Iterator<Item = &StoredAuthSession> {
        self.verified
            .state
            .sessions
            .iter()
            .chain(&self.wallet_sessions)
    }
}

pub fn load_active_session_grant(
    data_dir: &Path,
    session_id: &str,
    now: u64,
) -> anyhow::Result<AuthSessionGrantV1> {
    let view = SessionGrantView::read(data_dir)?;
    let stored = view
        .sessions()
        .find(|stored| stored.grant.session_id == session_id)
        .ok_or_else(|| anyhow!("auth session not found"))?;
    if stored.revoked_at.is_some() || stored.grant.expires_at <= now {
        anyhow::bail!("auth session is not active");
    }
    refuse_named_quarantine(view.verified.state(), &stored.grant.principal_id)?;
    if stored
        .grant
        .proof_binding_id
        .starts_with("proof:signin-wallet:")
    {
        let owner = wallet_signin::principal(data_dir, &stored.grant.proof_binding_id)?;
        if owner.principal_id != stored.grant.principal_id {
            anyhow::bail!("wallet session account changed");
        }
    }
    Ok(stored.grant.clone())
}

pub fn is_auth_session_active(data_dir: &Path, session_id: &str, now: u64) -> anyhow::Result<bool> {
    let view = SessionGrantView::read(data_dir)?;
    let active = view.sessions().any(|stored| {
        stored.grant.session_id == session_id
            && stored.revoked_at.is_none()
            && stored.grant.expires_at > now
            && quarantine_reason(view.verified.state(), &stored.grant.principal_id).is_none()
            && (!stored
                .grant
                .proof_binding_id
                .starts_with("proof:signin-wallet:")
                || wallet_signin::principal(data_dir, &stored.grant.proof_binding_id)
                    .is_ok_and(|p| p.principal_id == stored.grant.principal_id))
    });
    Ok(active)
}

/// Owner enrollment and recovery depend only on the verified Auth record.
pub(super) struct OwnerSetupView {
    verified: VerifiedAuth,
}

impl OwnerSetupView {
    pub(super) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    /// Only a wrong code for a live record counts toward the failure limit.
    pub(super) fn refused_digest(
        &self,
        client: &OwnerRecoveryClient<'_>,
        now: u64,
    ) -> anyhow::Result<Option<[u8; 32]>> {
        let state = self.verified.state();
        let armed = state.owner_recovery.as_ref().ok_or(OwnerEnrollmentDenied)?;
        if armed.expires_at <= now {
            return enrollment_denied();
        }
        if require_owner_recovery(state, client, now).is_ok() {
            return Ok(None);
        }
        Ok(Some(armed.secret_digest))
    }

    fn pending(&self) -> bool {
        self.verified
            .state
            .owner_enrollment
            .as_ref()
            .is_some_and(|record| matches!(record.phase, OwnerEnrollmentPhase::Verified { .. }))
    }
}

pub(crate) fn owner_setup_pending(data_dir: &Path) -> anyhow::Result<bool> {
    Ok(OwnerSetupView::read(data_dir)?.pending())
}

pub(crate) fn confirmed_initial_profile_name(
    data_dir: &Path,
    grant: &AuthSessionGrantV1,
) -> anyhow::Result<Option<String>> {
    let view = SessionGrantView::read(data_dir)?;
    if !view.sessions().any(|s| {
        s.grant.grant_id == grant.grant_id
            && s.grant.session_id == grant.session_id
            && s.grant.principal_id == grant.principal_id
            && s.grant.proof_binding_id == grant.proof_binding_id
            && s.revoked_at.is_none()
            && s.grant.expires_at > now_ts()
    }) {
        return enrollment_denied();
    }
    let state = view.verified.state();
    let principal = state
        .principals
        .iter()
        .find(|p| {
            p.principal_id == grant.principal_id && p.proof_binding_id == grant.proof_binding_id
        })
        .ok_or(OwnerEnrollmentDenied)?;
    refuse_named_quarantine(state, &grant.principal_id)?;
    ensure_proof_binding_not_revoked(principal)?;
    Ok(principal.initial_profile_display_name.clone())
}

/// Root decisions use the verified principal store. A child Runtime can read
/// its parent's store, but the device identity always belongs to the Runtime.
struct PrincipalRootView<'a> {
    data_dir: &'a Path,
    auth_data_dir: &'a Path,
    principals: PrincipalView,
}

impl<'a> PrincipalRootView<'a> {
    fn read(data_dir: &'a Path) -> anyhow::Result<Self> {
        Self::read_from(data_dir, data_dir)
    }

    fn read_from(data_dir: &'a Path, auth_data_dir: &'a Path) -> anyhow::Result<Self> {
        Ok(Self {
            data_dir,
            auth_data_dir,
            principals: PrincipalView::read(auth_data_dir)?,
        })
    }

    fn record(&self, principal_id: &str) -> Option<&PrincipalRecord> {
        self.principals.by_id(principal_id)
    }

    fn refuse_quarantine(&self, principal_id: &str) -> anyhow::Result<()> {
        refuse_named_quarantine(self.principals.verified.state(), principal_id)
    }

    fn protection(
        &self,
        principal_id: &str,
        localhost_root: &str,
    ) -> anyhow::Result<Option<PrincipalRootProtectionV1>> {
        let verified = &self.principals.verified;
        authorize_principal_protection(verified.state(), principal_id)?;
        let Some(protection) = verified.protections().iter().find(|stored| {
            stored.principal_id == principal_id && stored.localhost_root == localhost_root
        }) else {
            // Agent protections live in the agent records file.
            return crate::agents::stored_protection(
                self.auth_data_dir,
                principal_id,
                localhost_root,
            );
        };
        validate_sign_in_file_protection(protection)?;
        ensure_users_ai_protection_owner(verified.state(), protection)?;
        Ok(Some(protection.clone()))
    }

    fn check_reassignment(
        self,
        proof_binding_id: &str,
        principal_id: &str,
        localhost_root: &str,
        data_key_id: &str,
    ) -> anyhow::Result<()> {
        let mut state = self.principals.verified.state;
        normalize_principal_records(&mut state);
        ensure_recovered_root_reassignable_in_state(
            &state,
            proof_binding_id,
            principal_id,
            localhost_root,
            data_key_id,
        )
    }

    fn stored_root(&self, principal_id: &str) -> anyhow::Result<Option<(String, PrincipalKind)>> {
        self.refuse_quarantine(principal_id)?;
        let Some(record) = self.record(principal_id) else {
            return Ok(None);
        };
        let root = match record.kind {
            PrincipalKind::Human if record.localhost_root.starts_with("localhost://Users/") => {
                record.localhost_root.clone()
            }
            PrincipalKind::Human => anyhow::bail!("stored human principal root is invalid"),
            PrincipalKind::Agent => principal_kind_localhost_root(principal_id, record.kind),
        };
        Ok(Some((root, record.kind)))
    }

    fn validate_object_binding(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
    ) -> anyhow::Result<()> {
        self.refuse_quarantine(principal_id)?;
        if let Some(record) = self.record(principal_id) {
            if record.kind == PrincipalKind::Human {
                if !record.localhost_root.starts_with("localhost://Users/")
                    || localhost_root != record.localhost_root
                    || !object_uri_is_under_root(localhost_root, object_uri)
                {
                    anyhow::bail!("principal localhost root must be the stored human root");
                }
                return Ok(());
            }
            return validate_principal_root_object_binding_for_kind(
                principal_id,
                localhost_root,
                object_uri,
                record.kind,
            );
        }
        if !principal_id.starts_with("device:") {
            anyhow::bail!("principal has no stored record; its kind cannot be chosen");
        }
        let resolved = ResolvedPrincipalRoot::from_view(self, principal_id)?;
        if localhost_root != resolved.localhost_root()
            || !object_uri_is_under_root(localhost_root, object_uri)
        {
            anyhow::bail!("principal localhost root must be the verified device root");
        }
        Ok(())
    }
}

/// Hold parent activation off until the child has finished the operation.
/// Only the launch Runtime can create the lifecycle file.
pub(crate) fn guard_child_root(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<FileLock>> {
    let parent = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    if parent == data_dir {
        return Ok(None);
    }
    let guard = lock_principal_root_lifecycle_file(&parent, false)
        .map_err(|_| ProtectedRecordKeptElsewhere)?;
    if principal_root_protected_elsewhere(&parent, principal_id, localhost_root) {
        return Err(ProtectedRecordKeptElsewhere.into());
    }
    Ok(Some(guard))
}

pub fn load_principal_root_protection(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<PrincipalRootProtectionV1>> {
    PrincipalRootView::read(data_dir)?.protection(principal_id, localhost_root)
}

pub fn ensure_recovered_root_reassignable(
    data_dir: &Path,
    proof_binding_id: &str,
    recovered_principal_id: &str,
    recovered_localhost_root: &str,
    recovered_data_key_id: &str,
) -> anyhow::Result<()> {
    PrincipalRootView::read(data_dir)?.check_reassignment(
        proof_binding_id,
        recovered_principal_id,
        recovered_localhost_root,
        recovered_data_key_id,
    )
}

/// The root a principal owns. Human records retain their stored root, including
/// a migrated root; Agent records use the root of their minted kind (A5-S3,
/// rong-ruling-a5-s3-0025 C3). A legacy record with no kind field reads as
/// Human. A missing record or unreadable state refuses.
pub(crate) fn principal_stored_localhost_root(
    data_dir: Option<&Path>,
    principal_id: &str,
) -> Result<String, String> {
    let data_dir = data_dir.ok_or("principal roots require a local runtime data directory")?;
    PrincipalRootView::read(data_dir)
        .and_then(|view| view.stored_root(principal_id))
        .map_err(|err| err.to_string())?
        .map(|(root, _)| root)
        .ok_or_else(|| {
            format!("principal '{principal_id}' has no stored record; its root cannot be chosen")
        })
}

impl ResolvedPrincipalRoot {
    /// Stored records take their stored kind and root. Without a record, only
    /// this Runtime's own device DID takes the device arm.
    pub(crate) fn resolve(
        data_dir: &Path,
        auth_data_dir: &Path,
        principal_id: &str,
    ) -> anyhow::Result<Self> {
        let view = PrincipalRootView::read_from(data_dir, auth_data_dir)?;
        Self::from_view(&view, principal_id)
    }

    fn from_view(view: &PrincipalRootView<'_>, principal_id: &str) -> anyhow::Result<Self> {
        if let Some((root, kind)) = view.stored_root(principal_id)? {
            return Ok(Self {
                principal_id: principal_id.to_string(),
                arm: RootArm::Local(root),
                kind: Some(kind),
                record_store: Some(view.auth_data_dir.to_path_buf()),
            });
        }
        let device =
            crate::collaboration_profile_authority::load_existing_device_did(view.data_dir)?;
        if let Some(did) =
            device.filter(|did| PrincipalId::device_did(did).as_str() == principal_id)
        {
            return Ok(Self {
                principal_id: principal_id.to_string(),
                arm: RootArm::Local(verified_device_localhost_root(&did)),
                kind: None,
                record_store: None,
            });
        }
        anyhow::bail!("principal '{principal_id}' has no stored record; its root cannot be chosen")
    }

    pub(super) fn refuse_if_quarantined(&self, data_dir: &Path) -> anyhow::Result<()> {
        PrincipalRootView::read(data_dir)?.refuse_quarantine(&self.principal_id)
    }
}

/// The stored record for `principal_id`, or None when none is stored.
pub(crate) fn stored_principal_record(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Option<PrincipalRecord>> {
    let view = PrincipalRootView::read(data_dir)?;
    Ok(view.record(principal_id).cloned())
}

#[cfg(all(test, unix))]
/// The kind the stored record for `principal_id` was minted with.
pub(super) fn stored_principal_kind(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<PrincipalKind> {
    stored_principal_record(data_dir, principal_id)?
        .map(|principal| principal.kind)
        .ok_or_else(|| anyhow!("principal has no stored record; its kind cannot be chosen"))
}

/// Binds an object URI to its stored kind and root, or this Runtime's device.
pub(super) fn validate_principal_root_object_binding_in_state(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
) -> anyhow::Result<()> {
    PrincipalRootView::read(data_dir)?.validate_object_binding(
        principal_id,
        localhost_root,
        object_uri,
    )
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

#[cfg(unix)]
pub(crate) struct ArchiveKeyState {
    pub(crate) wrapped_path: Option<PathBuf>,
    legacy_path: Option<PathBuf>,
    pub(crate) locked: bool,
}

#[cfg(unix)]
pub(crate) fn archive_key_state(data_dir: &Path) -> anyhow::Result<ArchiveKeyState> {
    let plain = recovery_archive_key_path(data_dir)?;
    let wrapped = plain.with_extension("key.enc");
    let wrapped_path =
        observe_optional_regular_file_identity(&wrapped, "wrapped recovery key")?.map(|_| wrapped);
    // A restored plaintext key stays visible beside a first-run envelope.
    // It is a legacy key: locked, and a passphrase is required to migrate it.
    let legacy_path =
        observe_optional_regular_file_identity(&plain, "recovery archive key")?.map(|_| plain);
    let first_run = match &wrapped_path {
        Some(path) => {
            crate::home_key_custody::WrappedHomeKeyEnvelopeV1::read(path, "recovery-archive")?
                .is_first_run()
        }
        None => false,
    };
    let passphrase_wrapped = wrapped_path.is_some() && !first_run;
    Ok(ArchiveKeyState {
        locked: legacy_path.is_some()
            || (passphrase_wrapped && !crate::HomeKeyVault::is_unlocked(data_dir)),
        wrapped_path,
        legacy_path,
    })
}

#[cfg(unix)]
pub(crate) fn archive_requires_passphrase(data_dir: &Path) -> anyhow::Result<bool> {
    let state = archive_key_state(data_dir)?;
    if state.legacy_path.is_some() {
        return Ok(true);
    }
    let Some(path) = state.wrapped_path else {
        return Ok(false);
    };
    Ok(
        !crate::home_key_custody::WrappedHomeKeyEnvelopeV1::read(&path, "recovery-archive")?
            .is_first_run(),
    )
}

/// Validate the Home key once per snapshot, including Homes with no objects.
/// Only startup readiness can defer opening a root's recovery archive.
fn readiness_scan_mode(data_dir: &Path) -> anyhow::Result<PrincipalRootScanMode> {
    #[cfg(not(unix))]
    let _ = data_dir;
    #[cfg(unix)]
    {
        let key = archive_key_state(data_dir)?;
        if key.wrapped_path.is_some() || key.legacy_path.is_some() {
            if key.locked {
                anyhow::ensure!(
                    cfg!(feature = "passphrase-unlock"),
                    crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED
                );
            }
            if let Some(path) = &key.wrapped_path {
                use crate::home_key_custody::WrappedHomeKeyEnvelopeV1;

                ensure_regular_auth_parent(
                    data_dir,
                    path.parent().context("missing Auth directory")?,
                )?;
                let envelope = WrappedHomeKeyEnvelopeV1::read(path, "recovery-archive").context(
                    "Home cannot read the wrapped recovery key. Check its format and permissions.",
                )?;
                envelope.validate_structure()?;
            }
            if let Some(path) = &key.legacy_path {
                ensure_regular_auth_parent(
                    data_dir,
                    path.parent().context("missing Auth directory")?,
                )?;
                validate_legacy_archive_metadata(path)?;
            }
            if key.locked {
                return Ok(PrincipalRootScanMode::LockedReadiness);
            }
        }
    }
    Ok(PrincipalRootScanMode::Readiness)
}

/// A legacy plaintext key stays on disk. Startup checks its metadata and does
/// not read, repair, or delete it.
#[cfg(unix)]
fn validate_legacy_archive_metadata(path: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    let uid = nix::unistd::Uid::effective().as_raw();
    let mode = crate::auth_state_files::check_secret_key_metadata(&metadata, uid)?;
    anyhow::ensure!(
        matches!(mode, 0o600 | 0o644),
        "Check ownership of {} and set permissions to 0600",
        path.display()
    );
    anyhow::ensure!(metadata.len() == 32, "invalid recovery archive key");
    Ok(())
}

fn readiness_from_snapshot(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    verified: &VerifiedAuth,
) -> anyhow::Result<Vec<String>> {
    let preflight = preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        declarations,
        readiness_scan_mode(data_dir)?,
        verified.state(),
    )?;
    if let Some(unencrypted) = preflight.unencrypted {
        return Err(unencrypted.into());
    }
    Ok(preflight.notices.iter().map(ToString::to_string).collect())
}

pub(super) fn recovery_kit_archive(
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<&PrincipalRootRecoveryArchiveV1> {
    protection
        .protectors
        .iter()
        .find(|protector| protector.kind == PrincipalRootProtectorKind::RecoveryKit)
        .and_then(|protector| protector.archive.as_ref())
        .ok_or_else(|| anyhow!("principal-root protection has no recoverable data key archive"))
}

pub(super) fn scan_principal_root_with_protection(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
    protection: Option<&PrincipalRootProtectionV1>,
    mode: PrincipalRootScanMode,
) -> anyhow::Result<PrincipalRootScan> {
    let declared_kind = match protection {
        Some(stored) if stored_principal_record(data_dir, principal_id)?.is_none() => {
            if stored.principal_id != principal_id
                || stored.localhost_root != localhost_root
                || !stored.localhost_root.starts_with("localhost://Users/")
            {
                anyhow::bail!(
                    "record-less stored protection requires its own localhost://Users/ root"
                );
            }
            Some(PrincipalKind::Human)
        }
        _ => None,
    };
    let scan = scan_declared_principal_root_objects(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        protection.map(|protection| protection.data_key_id.as_str()),
        mode,
        declared_kind,
    )?;
    if let Some(protection) = protection.filter(|_| scan.encrypted > 0) {
        #[cfg(unix)]
        if mode == PrincipalRootScanMode::LockedReadiness {
            anyhow::ensure!(
                protection.crypto.cipher == DEFAULT_PRINCIPAL_ROOT_CIPHER,
                "unsupported principal-root cipher"
            );
            let archive = recovery_kit_archive(protection)?;
            anyhow::ensure!(
                archive.cipher == DEFAULT_PRINCIPAL_ROOT_CIPHER,
                "unsupported recovery kit archive cipher"
            );
            anyhow::ensure!(
                b64_url_decode(&archive.nonce)?.len() == 12
                    && b64_url_decode(&archive.encrypted_recovery_kit)?.len() > 16,
                "invalid recovery kit archive"
            );
            return Ok(scan);
        }
        principal_root_data_key_from_protection(data_dir, protection)?;
    }
    Ok(scan)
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
        let scan = scan_principal_root_with_protection(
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
            .filter(|_| mode != PrincipalRootScanMode::Plan);
        }
    }
    Ok(preflight)
}

#[cfg(all(test, unix))]
#[test]
fn device_object_binding_uses_one_verified_auth_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let data_dir = home.path();
    set_guest_registration_enabled(data_dir, true, 20).unwrap();
    let did = crate::collaboration_profile_authority::load_existing_device_did(data_dir)
        .unwrap()
        .unwrap();
    let device_id = format!("device:{did}");
    let root = verified_device_localhost_root(&did);
    let uri = format!("{root}/Documents/a.txt");

    invalidate_verified_auth_state_cache(data_dir);
    let (hit, resume) = install_verified_auth_state_cache_hit_hook(data_dir);
    let result = std::thread::scope(|scope| {
        let binding = scope.spawn(|| {
            validate_principal_root_object_binding_in_state(data_dir, &device_id, &root, &uri)
        });
        // The first read fills the cache. Only a second read can reach the hook.
        if hit
            .recv_timeout(std::time::Duration::from_millis(500))
            .is_ok()
        {
            std::fs::write(auth_state_path(data_dir).unwrap(), b"invalid Auth").unwrap();
            resume.send(()).unwrap();
        }
        binding.join().unwrap()
    });
    VERIFIED_AUTH_STATE_CACHE_HIT_HOOKS
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .remove(&auth_state_cache_key(data_dir));
    assert!(result.is_ok(), "{result:?}");
}

#[cfg(all(test, unix))]
#[test]
fn legacy_locked_home_rejects_a_symlink_archive_key() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    elastos_identity::load_or_create_did(dir).unwrap();
    crate::gateway_cmd::verify_ready_after_prepare(dir).unwrap();
    let plain = recovery_archive_key_path(dir).unwrap();
    std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
    let other = dir.join("other-key");
    std::fs::write(&other, [1u8; 32]).unwrap();
    std::os::unix::fs::symlink(&other, &plain).unwrap();
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir).unwrap_err();
    assert!(error.to_string().contains("regular non-symlink"), "{error}");
}

#[cfg(all(test, unix))]
#[test]
fn first_run_envelope_beside_plaintext_archive_key_stays_locked() -> anyhow::Result<()> {
    use std::io::Write;

    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    crate::home_key_custody::HomeKeyVault::ensure_first_run(dir)?;
    crate::home_key_custody::HomeKeyVault::lock(dir);
    let plain = recovery_archive_key_path(dir)?;
    crate::auth_state_files::open_new_secret_file(&plain)?.write_all(&[9; 32])?;
    let state = archive_key_state(dir)?;
    assert!(state.wrapped_path.is_some());
    assert!(
        state.legacy_path.is_some(),
        "plaintext archive key was ignored beside the first-run envelope"
    );
    assert!(
        state.locked,
        "status would report unlocked while the plaintext key remains"
    );
    assert!(archive_requires_passphrase(dir)?);
    let startup = crate::gateway_cmd::verify_ready_after_prepare(dir);
    #[cfg(feature = "passphrase-unlock")]
    {
        assert!(startup.is_ok(), "{startup:?}");
    }
    #[cfg(not(feature = "passphrase-unlock"))]
    {
        use crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED;
        assert_eq!(startup.unwrap_err().to_string(), PASSPHRASE_UNLOCK_DISABLED);
    }
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(dir));
    assert!(plain.is_file());
    Ok(())
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
#[test]
fn legacy_archive_key_requires_passphrase_support() -> anyhow::Result<()> {
    use crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED;
    use std::io::Write;

    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(plain.parent().unwrap())?;
    crate::auth_state_files::open_new_secret_file(&plain)?.write_all(&[7; 32])?;
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir)
        .expect_err("a legacy archive key requires passphrase unlock");
    assert_eq!(error.to_string(), PASSPHRASE_UNLOCK_DISABLED);
    Ok(())
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
#[test]
fn locked_startup_requires_passphrase_support() -> anyhow::Result<()> {
    use crate::home_key_custody::{Key, WrappedHomeKeyEnvelopeV1, PASSPHRASE_UNLOCK_DISABLED};

    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let key = Key::new([7; 32]);
    std::fs::create_dir_all(recovery_archive_key_path(dir)?.parent().unwrap())?;
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    let envelope = WrappedHomeKeyEnvelopeV1::wrap(
        ("recovery-archive", &did),
        [5; 16],
        &Key::new([9; 32]),
        &key,
    )?;
    crate::auth_state_files::write_secret_json_atomic(
        &recovery_archive_key_path(dir)?.with_extension("key.enc"),
        &envelope,
    )?;
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir)
        .expect_err("a wrapped Home requires passphrase unlock");
    assert_eq!(error.to_string(), PASSPHRASE_UNLOCK_DISABLED);
    Ok(())
}

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
mod locked_startup {
    use super::*;
    use crate::gateway_cmd::verify_ready_after_prepare;
    use crate::home_key_custody::HomeKeyVault;

    fn locked_root(dir: &Path) -> anyhow::Result<(PrincipalRootUpgradeDeclarationV1, PathBuf)> {
        let id = "person:local:locked-startup";
        let root = store_test_principal_root_protection(dir, id).localhost_root;
        let uri = format!("{root}/Documents/secret.md");
        let path = rooted_localhost_fs_path(dir, &uri).unwrap();
        write_principal_root_object(dir, id, &root, &uri, &path, b"protected")?;
        HomeKeyVault::unlock_for_test(dir)?;
        HomeKeyVault::lock(dir);
        let declaration = PrincipalRootUpgradeDeclarationV1 {
            inventory: crate::api::auth_gateway::principal_root_protected_object_inventory(
                dir, &root,
            ),
            principal_id: id.into(),
            localhost_root: root,
        };
        Ok((declaration, path))
    }

    fn legacy_protected_home() -> anyhow::Result<(tempfile::TempDir, String, String)> {
        use std::io::Write;

        let home = tempfile::tempdir()?;
        let dir = home.path();
        let id = "person:local:legacy-locked";
        let root = store_test_principal_root_protection(dir, id).localhost_root;
        let uri = format!("{root}/Documents/secret.md");
        let path = rooted_localhost_fs_path(dir, &uri).unwrap();
        write_principal_root_object(dir, id, &root, &uri, &path, b"protected")?;
        HomeKeyVault::lock(dir);
        let plain = recovery_archive_key_path(dir)?;
        std::fs::remove_file(plain.with_extension("key.enc"))?;
        crate::auth_state_files::open_new_secret_file(&plain)?.write_all(&[9; 32])?;
        Ok((home, id.to_string(), root))
    }

    #[test]
    fn first_run_envelope_beside_plaintext_archive_key_starts_locked() -> anyhow::Result<()> {
        use std::io::Write;

        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, _) = locked_root(dir)?;
        HomeKeyVault::unlock_for_test(dir)?;
        let archive = HomeKeyVault::archive_key(dir)?;
        let device = elastos_identity::load_existing_device_key(dir)?;
        let (_, did) = elastos_identity::derive_did(&device);
        let kek = crate::home_key_custody::first_run_archive_kek(&device);
        let plain = recovery_archive_key_path(dir)?;
        let envelope = crate::home_key_custody::WrappedHomeKeyEnvelopeV1::wrap_first_run(
            ("recovery-archive", &did),
            rand::random(),
            &kek,
            &archive,
        )?;
        crate::auth_state_files::write_secret_json_atomic(
            &plain.with_extension("key.enc"),
            &envelope,
        )?;
        HomeKeyVault::lock(dir);
        crate::auth_state_files::open_new_secret_file(&plain)?.write_all(&[9; 32])?;

        let state = archive_key_state(dir)?;
        assert!(state.wrapped_path.is_some() && state.legacy_path.is_some());
        assert!(state.locked);
        assert!(archive_requires_passphrase(dir)?);
        let startup = verify_ready_after_prepare(dir);
        assert!(startup.is_ok(), "{startup:?}");
        assert!(!HomeKeyVault::is_unlocked(dir));
        let ready = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]))?;
        assert!(ready.is_empty());
        let saved: Value =
            serde_json::from_slice(&std::fs::read(plain.with_extension("key.enc"))?)?;
        assert_eq!(saved["kek_backend"], "first-run");
        assert!(plain.is_file());
        Ok(())
    }

    #[test]
    fn legacy_locked_home_starts_without_opening_the_archive_key() -> anyhow::Result<()> {
        let (home, id, root) = legacy_protected_home()?;
        let dir = home.path();
        let plain = recovery_archive_key_path(dir)?;
        let startup = verify_ready_after_prepare(dir);
        assert!(startup.is_ok(), "{startup:?}");
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert!(plain.is_file());
        assert!(!plain.with_extension("key.enc").exists());
        assert!(load_or_create_recovery_archive_key(dir)
            .unwrap_err()
            .is::<crate::home_key_custody::HomeLockedError>());
        let listed = crate::library::test_object_request(
            dir,
            &serde_json::json!({"op": "list", "principal_id": id, "uri": root}),
        );
        assert_ne!(listed["code"], "home_locked", "{listed}");
        Ok(())
    }

    #[test]
    fn legacy_startup_rejects_a_linked_auth_directory() -> anyhow::Result<()> {
        let (home, _, _) = legacy_protected_home()?;
        let key = recovery_archive_key_path(home.path())?;
        let auth = key.parent().unwrap();
        let moved = home.path().join("other");
        std::fs::rename(auth, &moved)?;
        std::os::unix::fs::symlink(&moved, auth)?;
        assert!(readiness_scan_mode(home.path()).is_err());
        Ok(())
    }

    #[test]
    fn legacy_startup_defers_mode_repair_until_unlock() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (home, _, _) = legacy_protected_home()?;
        let dir = home.path();
        let key = recovery_archive_key_path(dir)?;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644))?;
        verify_ready_after_prepare(dir)?;
        assert_eq!(key.metadata()?.permissions().mode() & 0o777, 0o644);
        assert!(!HomeKeyVault::is_unlocked(dir));
        HomeKeyVault::unlock_for_test(dir)?;
        assert!(!key.exists() && key.with_extension("key.enc").is_file());
        HomeKeyVault::lock(dir);
        Ok(())
    }

    #[test]
    fn legacy_locked_home_rejects_a_loose_archive_key() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let (home, _, _) = legacy_protected_home()?;
        let dir = home.path();
        let plain = recovery_archive_key_path(dir)?;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o666))?;
        let error = verify_ready_after_prepare(dir).expect_err("loose legacy key");
        assert!(error.to_string().contains("0600"), "{error}");
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert!(plain.is_file());
        Ok(())
    }

    #[test]
    fn locked_home_passes_configured_and_gateway_readiness() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, _) = locked_root(dir)?;
        let ready = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]));
        let startup = verify_ready_after_prepare(dir);
        assert!(
            startup.is_ok() && ready.is_ok(),
            "gateway {startup:?}, roots {ready:?}"
        );
        assert!(ready?.is_empty());
        assert!(!HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[test]
    fn gateway_reports_locked_start_without_paths() -> anyhow::Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "auth::reads::locked_startup::locked_home_passes_configured_and_gateway_readiness",
                "--nocapture",
            ])
            .output()?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.trim(),
            "[gateway] Home is locked. Run `elastos security unlock` to open protected files."
        );
        Ok(())
    }

    fn assert_locked_start_rejected(
        change: impl FnOnce(&mut PrincipalRootProtectionV1),
        expected: &str,
    ) -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        locked_root(dir)?;
        verify_ready_after_prepare(dir)?;
        mutate_auth_state(dir, |state| {
            change(&mut state.principal_root_protections[0]);
            Ok(())
        })?;
        let error = verify_ready_after_prepare(dir).expect_err(expected);
        assert_eq!(error.to_string(), expected);
        assert!(!HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[test]
    fn locked_start_rejects_missing_archive() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive = None,
            "principal-root protection has no recoverable data key archive",
        )
    }

    #[test]
    fn locked_start_rejects_bad_archive_nonce() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive.as_mut().unwrap().nonce = b64_url(&[1; 11]),
            "invalid recovery kit archive",
        )
    }

    #[test]
    fn locked_start_rejects_tag_only_archive() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| {
                let archive = root.protectors[0].archive.as_mut().unwrap();
                archive.encrypted_recovery_kit = b64_url(&[1; 16]);
            },
            "invalid recovery kit archive",
        )
    }

    #[test]
    fn locked_start_rejects_unsupported_root_cipher() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.crypto.cipher = "chacha20-poly1305".into(),
            "unsupported principal-root cipher",
        )
    }

    #[test]
    fn locked_start_rejects_unsupported_archive_cipher() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive.as_mut().unwrap().cipher = "chacha20-poly1305".into(),
            "unsupported recovery kit archive cipher",
        )
    }

    #[test]
    fn locked_startup_checks_object_key_and_plaintext() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, path) = locked_root(dir)?;
        let mut object: PrincipalRootObjectEnvelopeV1 =
            serde_json::from_slice(&std::fs::read(&path)?)?;
        object.data_key_id = principal_data_key_id(&[7; 32]);
        std::fs::write(&path, serde_json::to_vec_pretty(&object)?)?;
        let notices = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]))?;
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains(&object.data_key_id));
        std::fs::write(&path, b"plaintext")?;
        assert!(verify_ready_after_prepare(dir).is_err());
        Ok(())
    }

    #[test]
    fn locked_start_rejects_invalid_ciphertext_encoding() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        locked_root(dir)?;
        let path = archive_key_state(dir)?.wrapped_path.unwrap();
        let mut envelope: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        envelope["ciphertext"] = "!".into();
        std::fs::write(path, serde_json::to_vec(&envelope)?)?;
        let error = verify_ready_after_prepare(dir).unwrap_err();
        assert_eq!(
            error.root_cause().to_string(),
            "invalid wrapped key encoding"
        );
        Ok(())
    }

    #[test]
    fn corrupt_or_world_readable_wrapped_key_is_not_treated_as_locked() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir()?;
        let dir = home.path();
        HomeKeyVault::ensure_first_run(dir)?;
        HomeKeyVault::lock(dir);
        let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let good = std::fs::read(&enc)?;
        assert!(!archive_key_state(dir)?.locked);
        assert!(!archive_requires_passphrase(dir)?);

        std::fs::write(&enc, b"{")?;
        assert!(archive_key_state(dir).is_err());
        assert!(archive_requires_passphrase(dir).is_err());
        std::fs::write(&enc, &good)?;

        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644))?;
        assert!(archive_key_state(dir).is_err());
        assert!(archive_requires_passphrase(dir).is_err());
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        assert!(!archive_key_state(dir)?.locked);
        Ok(())
    }

    #[test]
    fn startup_rejects_invalid_wrapped_key_even_without_objects() -> anyhow::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (_, path) = locked_root(dir)?;
        std::fs::remove_file(path)?;
        verify_ready_after_prepare(dir)?;
        let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let mut bytes = std::fs::read(&enc)?;
        for (field, bad) in [
            ("schema", "elastos.home.wrapped-key/v2"),
            ("key_purpose", "different"),
            ("ciphertext", "broken"),
            ("key_fingerprint", "broken"),
        ] {
            let mut value: Value = serde_json::from_slice(&bytes)?;
            value[field] = bad.into();
            std::fs::write(&enc, serde_json::to_vec(&value)?)?;
            assert!(verify_ready_after_prepare(dir).is_err(), "{field}");
        }
        std::fs::write(&enc, b"{")?;
        assert!(verify_ready_after_prepare(dir).is_err());
        let len = bytes.len();
        bytes.resize(8193, b' ');
        std::fs::write(&enc, &bytes)?;
        let error = verify_ready_after_prepare(dir).unwrap_err();
        assert_eq!(
            error.root_cause().to_string(),
            "the wrapped key file is too large"
        );
        std::fs::write(&enc, &bytes[..len])?;
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o640))?;
        assert!(verify_ready_after_prepare(dir).is_err());
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        let target = dir.join("wrapped");
        std::fs::rename(&enc, &target)?;
        symlink(target, &enc)?;
        assert!(verify_ready_after_prepare(dir).is_err());
        Ok(())
    }

    #[test]
    fn upgrade_and_unlocked_readiness_open_the_archive() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, _) = locked_root(dir)?;
        let plan = preflight_declared_principal_root_upgrade(
            dir,
            &[declaration],
            PrincipalRootScanMode::Plan,
        );
        assert!(plan
            .unwrap_err()
            .is::<crate::home_key_custody::HomeLockedError>());
        mutate_auth_state(dir, |state| {
            let protector = &mut state.principal_root_protections[0].protectors[0];
            protector.archive.as_mut().unwrap().encrypted_recovery_kit = b64_url(&[1; 64]);
            Ok(())
        })?;
        verify_ready_after_prepare(dir)?;
        HomeKeyVault::unlock_for_test(dir)?;
        let ready = verify_ready_after_prepare(dir);
        HomeKeyVault::lock(dir);
        assert!(ready.is_err());
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn object_write_keeps_activation_out_until_pipe_reply() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let id = super::r4_fixture::ID;
    super::r4_fixture::store(dir, PrincipalKind::Human);
    let root = ResolvedPrincipalRoot::resolve(dir, dir, id).unwrap();
    let request = serde_json::json!({"op":"write", "principal_id":id,
        "uri":format!("{}/Documents/new.txt", root.localhost_root()), "data":"bmV3"});
    let (client, helper) = tokio::io::duplex(4096);
    let (reader, writer) = tokio::io::split(client);
    let bridge = elastos_runtime::provider::ProviderBridge::from_io(BufReader::new(reader), writer);
    crate::library::bind_object_bridge(&bridge, dir).unwrap();
    let caller = tokio::spawn(async move { bridge.send_raw(&request).await });
    let mut helper = BufReader::new(helper);
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        helper.read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(line.contains("stored_unprotected"), "{line}");
    caller.abort();
    let _ = caller.await;
    let lock = super::principal_root_object_mutation_lock(dir);
    let held = matches!(lock.try_lock(), Err(std::sync::TryLockError::WouldBlock));
    helper.write_all(b"{}\n").await.unwrap();
    assert!(held, "the helper has a plaintext write in flight");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while lock.try_lock().is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
