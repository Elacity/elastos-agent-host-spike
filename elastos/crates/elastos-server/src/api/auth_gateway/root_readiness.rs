//! Whether the roots of the people on this Home are ready.

use super::*;

pub(super) async fn recovery_status_inner(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<PrincipalRootRecoveryStatusV1> {
    let context = require_auth_home_or_system_context(state, headers)?;
    principal_root_recovery_status_for_context(state, &context)
}

pub(in crate::api) fn principal_root_recovery_status_for_context(
    state: &GatewayState,
    context: &super::super::gateway::HomeLaunchTokenContext,
) -> anyhow::Result<PrincipalRootRecoveryStatusV1> {
    let principal = require_active_principal_for_context(state, context)?;
    principal_root_recovery_status_for_verified_principal(
        &state.data_dir,
        &principal.principal_id,
        &principal.localhost_root,
    )
}

pub(in crate::api) fn principal_root_recovery_status_for_verified_principal(
    data_dir: &std::path::Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<PrincipalRootRecoveryStatusV1> {
    let protected_object_inventory =
        principal_root_protected_object_inventory(data_dir, localhost_root);
    let inspection = crate::auth::inspect_declarative_principal_root_protection(
        data_dir,
        principal_id,
        localhost_root,
        &protected_object_inventory,
    )?;
    let objects_needing_attention_count = inspection.notices.len();
    let objects_needing_attention = inspection
        .notices
        .iter()
        .take(MAX_RECOVERY_STATUS_ATTENTION_OBJECTS)
        .map(
            |notice| elastos_runtime::auth::PrincipalRootObjectAttentionV1 {
                path: notice.path.clone(),
                problem: notice.damage.code().to_string(),
                action: notice.sentence(),
            },
        )
        .collect::<Vec<_>>();
    let Some(protection) = inspection.protection else {
        let mut status = PrincipalRootRecoveryStatusV1::unprotected(
            principal_id.to_string(),
            localhost_root.to_string(),
        );
        if !inspection.plaintext.is_empty() {
            status
                .required_actions
                .insert(0, "migrate_declared_plaintext_objects".to_string());
        }
        if inspection.pending_journal {
            status
                .required_actions
                .insert(0, "finish_interrupted_principal_root_migration".to_string());
        }
        status.objects_needing_attention = objects_needing_attention;
        status.objects_needing_attention_count = objects_needing_attention_count;
        status.agents_built = crate::agents::build_allows();
        return Ok(status);
    };
    // Header-level only: contents are authenticated when each file is opened.
    let root_encrypted = inspection.plaintext.is_empty()
        && inspection.notices.is_empty()
        && !inspection.pending_journal
        && inspection.encrypted_object_count == inspection.declared_object_count;
    let protection_configured = !protection.protectors.is_empty();
    let recovery_configured = protection
        .protectors
        .iter()
        .any(|protector| protector.verified_at.is_some());
    let recovery_download_available = recovery_archive_from_protection(&protection).is_some();
    let mut required_actions = Vec::new();
    if inspection.pending_journal {
        required_actions.push("finish_interrupted_principal_root_migration".to_string());
    }
    if !inspection.plaintext.is_empty() {
        required_actions.push("migrate_declared_plaintext_objects".to_string());
    }
    if !recovery_configured {
        required_actions.push("verify_recovery_before_public_guest_hosting".to_string());
    }
    // Until an import is finished only its kit has everything, so nothing here
    // asks for a new one.
    let note = super::super::recovery_note::read(data_dir, principal_id);
    let unfinished = note.unfinished();
    if unfinished {
        required_actions.push("finish_recovery_import".to_string());
    } else if note.lacks_a_part() {
        required_actions.push("download_complete_recovery_kit".to_string());
    }
    // A new Profile would be another person to everybody who knows this one.
    if note.lost_its_profile()
        && matches!(
            crate::collaboration_profile_authority::load_profile_authority(
                data_dir,
                principal_id,
                localhost_root,
            ),
            Ok(None)
        )
    {
        required_actions.push("recover_profile_from_kit".to_string());
    }
    // A Profile that cannot be read asks for no new Kit: this status is what the
    // person needs to bring the Profile back.
    let covered =
        protection_covers_current_profile(data_dir, principal_id, localhost_root, &protection);
    if !covered.unwrap_or_else(|error| {
        tracing::warn!("Recovery status without the Profile: {error:#}");
        true
    }) && !unfinished
    {
        required_actions.push("download_recovery_kit_with_profile".to_string());
    }
    match protection_covers_wallet_keys(data_dir, principal_id, &protection) {
        Ok(true) => {}
        Ok(false) if unfinished => {}
        Ok(false) => {
            required_actions.push("download_recovery_kit_with_wallet_keys".to_string());
            // The same button helps. The person reads why Home asks.
            if recovery_configured && !note.knows_a_kit() {
                required_actions.push("name_wallet_keys_of_recovery_kit".to_string());
            }
        }
        Err(error) => {
            tracing::warn!("Recovery status without the Wallet keys: {error:#}");
            required_actions.push("check_wallet_keys".to_string());
        }
    }
    Ok(PrincipalRootRecoveryStatusV1 {
        schema: elastos_runtime::auth::PRINCIPAL_ROOT_RECOVERY_STATUS_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        root_encrypted,
        recovery_configured,
        recovery_download_available,
        protection_configured,
        agents_built: crate::agents::build_allows(),
        required_actions,
        crypto: protection.crypto,
        objects_needing_attention,
        objects_needing_attention_count,
    })
}

/// Whether a protector's Recovery Kit covers the root's current Profile. A
/// root without a Profile has nothing left to cover. A Kit covers the identity
/// key it holds, so after an exchange Home asks for a new one.
pub(super) fn protection_covers_current_profile(
    data_dir: &std::path::Path,
    principal_id: &str,
    localhost_root: &str,
    protection: &elastos_runtime::auth::PrincipalRootProtectionV1,
) -> anyhow::Result<bool> {
    let Some(profile) = crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        principal_id,
        localhost_root,
    )?
    else {
        return Ok(true);
    };
    Ok(protection.protectors.iter().any(|protector| {
        protector
            .profile_coverage
            .as_ref()
            .is_some_and(|coverage| coverage.profile_did == profile.signed_envelope().signer_did())
    }))
}

/// Whether one Recovery Kit of the person has every Wallet key in use: the last one that
/// was imported, or the last whole one. The note about them names the accounts in each.
/// An earlier Home noted no names, only when the kit left it, and the clock can have been
/// put back since. So after such a note Home asks for one new kit.
pub(super) fn protection_covers_wallet_keys(
    data_dir: &std::path::Path,
    principal_id: &str,
    protection: &elastos_runtime::auth::PrincipalRootProtectionV1,
) -> anyhow::Result<bool> {
    // Wallet opens only on Unix, so elsewhere it has no keys.
    #[cfg(not(unix))]
    let (covered, _) = (true, (data_dir, principal_id, protection));
    #[cfg(unix)]
    let covered = {
        let note = super::super::recovery_note::read(data_dir, principal_id);
        let every = |in_a_kit: &dyn Fn(&str, u64) -> bool| {
            crate::wallet_key_custody::every_wallet_key(data_dir, principal_id, in_a_kit)
        };
        let holds = |account: &str, _| note.holds(principal_id, account);
        // Wallet names the account of each key. For one without a name only the time is left.
        let left_after = |made_at: u64| {
            (protection.protectors.iter())
                .filter_map(|protector| protector.profile_coverage.as_ref())
                .any(|kit| kit.exported_at > made_at)
        };
        let saved = |account: &str, made_at| {
            (note.saved_kit_has(principal_id, account)).unwrap_or_else(|| left_after(made_at))
        };
        every(&holds)? || every(&saved)?
    };
    Ok(covered)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::api) enum PrincipalRootRecoveryReadiness {
    Ready,
    KitOutdated,
    KitMissing,
    /// An import has not brought every Wallet account of its kit back yet.
    Unfinished,
}

/// The periodic Home stream and the identity summary project Recovery
/// readiness without a walk. They read the protection record and, once a
/// kit is verified, the times of the Wallet keys and, if a Profile exists, its
/// authority file (`profile-authority.json`, a protected object decrypted under
/// the root key); they open no other protected object. The explicit Recovery status
/// scans the folders.
pub(in crate::api) fn principal_root_recovery_readiness_for_verified_principal(
    data_dir: &std::path::Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<PrincipalRootRecoveryReadiness> {
    let Some(protection) =
        crate::auth::load_principal_root_protection(data_dir, principal_id, localhost_root)?
    else {
        return Ok(PrincipalRootRecoveryReadiness::KitMissing);
    };
    let recovery_configured = protection
        .protectors
        .iter()
        .any(|protector| protector.verified_at.is_some());
    if !recovery_configured {
        return Ok(PrincipalRootRecoveryReadiness::KitMissing);
    }
    let note = super::super::recovery_note::read(data_dir, principal_id);
    if note.unfinished() {
        return Ok(PrincipalRootRecoveryReadiness::Unfinished);
    }
    if note.lacks_a_part() {
        return Ok(PrincipalRootRecoveryReadiness::KitOutdated);
    }
    if protection_covers_current_profile(data_dir, principal_id, localhost_root, &protection)?
        && protection_covers_wallet_keys(data_dir, principal_id, &protection)?
    {
        Ok(PrincipalRootRecoveryReadiness::Ready)
    } else {
        Ok(PrincipalRootRecoveryReadiness::KitOutdated)
    }
}

/// Start and update readiness. Returns the notices for damaged files, which
/// do not stop Home; callers print them with
/// [`principal_root_notice_lines`].
pub fn verify_configured_principal_roots_ready(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<String>> {
    if crate::local_apps::refusal_leaves_elastos_unmade(data_dir) {
        return Ok(Vec::new());
    }
    crate::auth::reads::configured_principal_roots_ready(data_dir, |protections| {
        configured_principal_root_upgrade_declarations_from_view(data_dir, protections)
    })
}

/// With the key that is just being opened: see
/// [`crate::auth::reads::finish_stopped_protection`].
#[cfg(unix)]
pub(crate) fn finish_stopped_protection(
    data_dir: &std::path::Path,
    go_on: &dyn Fn() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    crate::auth::reads::finish_stopped_protection(data_dir, go_on, |protections| {
        configured_principal_root_upgrade_declarations_from_view(data_dir, protections)
    })
}

/// Files that somebody put into a folder of a locked Home: see
/// [`crate::auth::reads::plain_files_wait_for_unlock`].
#[cfg(unix)]
pub(crate) fn plain_files_wait_for_unlock(data_dir: &std::path::Path) -> anyhow::Result<()> {
    crate::auth::reads::plain_files_wait_for_unlock(data_dir, |protections| {
        configured_principal_root_upgrade_declarations_from_view(data_dir, protections)
    })
}

/// The same check before an update, which writes nothing: see
/// [`crate::auth::reads::configured_principal_roots_allow_update`].
pub(crate) fn verify_configured_principal_roots_for_update(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<String>> {
    if crate::local_apps::refusal_leaves_elastos_unmade(data_dir) {
        return Ok(Vec::new());
    }
    crate::auth::reads::configured_principal_roots_allow_update(data_dir, |protections| {
        configured_principal_root_upgrade_declarations_from_view(data_dir, protections)
    })
}

pub(super) const MAX_RECOVERY_STATUS_ATTENTION_OBJECTS: usize = 20;
pub(super) const MAX_PRINTED_PRINCIPAL_ROOT_NOTICES: usize = 20;

/// At most 20 notices, then one "and N more" line.
pub fn principal_root_notice_lines(notices: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = notices
        .iter()
        .take(MAX_PRINTED_PRINCIPAL_ROOT_NOTICES)
        .cloned()
        .collect();
    if notices.len() > MAX_PRINTED_PRINCIPAL_ROOT_NOTICES {
        lines.push(format!(
            "and {} more",
            notices.len() - MAX_PRINTED_PRINCIPAL_ROOT_NOTICES
        ));
    }
    lines
}

/// Caller first proves the exact installed Home generation is ready and holds
/// the installation writer throughout that proof and cleanup.
pub(crate) fn finalize_configured_principal_root_migrations_with_writer(
    data_dir: &std::path::Path,
    binary: &std::path::Path,
    writer: &crate::install_transaction::InstallationGuard,
) -> anyhow::Result<usize> {
    let declarations = configured_principal_root_upgrade_declarations(data_dir)?;
    crate::auth::finalize_declared_principal_root_migrations(
        data_dir,
        &declarations,
        binary,
        writer,
    )
}

pub fn migrate_configured_principal_roots_offline(
    data_dir: &std::path::Path,
    backup_dir: &std::path::Path,
) -> anyhow::Result<crate::auth::PrincipalRootUpgradeReceiptV1> {
    crate::auth::migrate_declared_principal_roots_offline(data_dir, backup_dir, || {
        configured_principal_root_upgrade_declarations(data_dir)
    })
}

/// Before a terminal update or Undo activates anything. It has no passphrase, so
/// a locked Home must pass Home's own start check, which needs no key then. An
/// unlocked Home protects its remaining files later, once no other process can
/// write them.
#[cfg(unix)]
pub(crate) fn verify_locked_home_ready(data_dir: &std::path::Path) -> anyhow::Result<()> {
    if crate::auth::reads::locked_for_an_update(data_dir)? {
        verify_configured_principal_roots_for_update(data_dir)
            .map_err(crate::auth::reads::explain_locked_home)?;
    }
    Ok(())
}

/// Before the installer replaces Runtime. It protects older files only after
/// that, so what would stop it then has to stop it here, while the installed
/// release still starts.
#[cfg(unix)]
pub(crate) fn verify_roots_can_be_protected(data_dir: &std::path::Path) -> anyhow::Result<()> {
    crate::auth::reads::protection_can_finish(data_dir, |protections| {
        configured_principal_root_upgrade_declarations_from_view(data_dir, protections)
    })
}

pub(crate) fn migrate_configured_principal_roots_for_update(
    data_dir: &std::path::Path,
    backup_dir: &std::path::Path,
    activation: &crate::install_transaction::SupportActivation<'_>,
) -> anyhow::Result<crate::auth::PrincipalRootUpgradeReceiptV1> {
    crate::auth::migrate_declared_principal_roots_for_update(
        data_dir,
        backup_dir,
        || configured_principal_root_upgrade_declarations(data_dir),
        activation,
    )
}

pub(super) fn configured_principal_root_upgrade_declarations(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<crate::auth::PrincipalRootUpgradeDeclarationV1>> {
    let protections = crate::auth::load_auth_state(data_dir)?.principal_root_protections;
    configured_principal_root_upgrade_declarations_from_view(data_dir, &protections)
}

pub(super) fn configured_principal_root_upgrade_declarations_from_view(
    data_dir: &std::path::Path,
    protections: &[PrincipalRootProtectionV1],
) -> anyhow::Result<Vec<crate::auth::PrincipalRootUpgradeDeclarationV1>> {
    let mut protections = protections.to_vec();
    protections.sort_by(|left, right| {
        (&left.principal_id, &left.localhost_root)
            .cmp(&(&right.principal_id, &right.localhost_root))
    });
    Ok(protections
        .into_iter()
        .map(
            |protection| crate::auth::PrincipalRootUpgradeDeclarationV1 {
                inventory: principal_root_protected_object_inventory(
                    data_dir,
                    &protection.localhost_root,
                ),
                principal_id: protection.principal_id,
                localhost_root: protection.localhost_root,
            },
        )
        .collect())
}
