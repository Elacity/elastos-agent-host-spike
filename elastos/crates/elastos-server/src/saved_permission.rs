//! A permission that a person gave stays theirs when the form of its saved token changes.
//!
//! Home uses tokens of the current version only. Browser, WalletConnect and Community presence
//! save one for as long as the permission lasts. When they read one of version 1, Home checks it
//! as it checks every token and saves a current token for the same person, action and resource.
//! A token that fails a check is not renewed.

use std::path::Path;

use elastos_runtime::capability::{Action, CapabilityManager, CapabilityToken, ResourceId};

/// The permission is valid. Home renews it when the update can no longer go back by itself,
/// because the version before the update reads version 1 only.
#[derive(Debug)]
pub(crate) struct UpdateFinishing;
impl std::fmt::Display for UpdateFinishing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This permission goes on when the update finishes.")
    }
}
impl std::error::Error for UpdateFinishing {}

/// The current token for a valid version 1 token; the caller saves it. `None` means there is
/// nothing to renew, and the caller's own check decides about the token it has.
pub(crate) async fn renew(
    data_dir: &Path,
    manager: &CapabilityManager,
    token: &CapabilityToken,
    holder: &str,
    action: Action,
    resource: &ResourceId,
) -> Result<Option<CapabilityToken>, UpdateFinishing> {
    if !is_valid_version_one(manager, token, holder, action, resource).await {
        return Ok(None);
    }
    if crate::update_controller::update_can_roll_back(data_dir) {
        return Err(UpdateFinishing);
    }
    Ok(Some(manager.grant(
        holder,
        resource.clone(),
        action,
        token.constraints().clone(),
        token.expiry().copied(),
    )))
}

/// What the words say about a saved permission. It makes the checks that its use makes, saves
/// nothing and records nothing; the use itself decides about access.
pub(crate) async fn check_for_words(
    data_dir: &Path,
    manager: &CapabilityManager,
    token: &CapabilityToken,
    holder: &str,
    action: Action,
    resource: &ResourceId,
) -> anyhow::Result<()> {
    if is_valid_version_one(manager, token, holder, action, resource).await {
        if crate::update_controller::update_can_roll_back(data_dir) {
            return Err(UpdateFinishing.into());
        }
        return Ok(());
    }
    anyhow::ensure!(
        token.action() == action
            && resource.matches(token.resource())
            && manager
                .can_still_validate_for_principal(token, holder, None)
                .await,
        "This permission cannot be used"
    );
    Ok(())
}

/// The checks of `CapabilityManager::validate` for a version 1 token.
pub(crate) async fn is_valid_version_one(
    manager: &CapabilityManager,
    token: &CapabilityToken,
    holder: &str,
    action: Action,
    resource: &ResourceId,
) -> bool {
    if token.version() != 1 {
        return false;
    }
    // Runtime answers for the epoch, the revocation list and the end time of a current token
    // only. This copy asks for the same id and epoch. It is never saved and cannot be used:
    // the signature is of version 1.
    let same_id = serde_json::to_value(token).ok().and_then(|mut fields| {
        fields["version"] = CapabilityToken::CURRENT_VERSION.into();
        serde_json::from_value::<CapabilityToken>(fields).ok()
    });
    let Some(same_id) = same_id else {
        return false;
    };
    token.verify_signature(manager.public_key())
        && token.issuer() == &manager.public_key_bytes()
        && token.capsule() == holder
        && token.action() == action
        && resource.matches(token.resource())
        && !token.issued_at().is_future()
        && token.constraints().max_classification().is_none()
        && token.constraints().max_uses().is_none()
        && manager.can_still_validate(&same_id).await
}

/// Tokens that version 2.0.2 issued, and a Home that holds the key they were issued with.
#[cfg(all(test, unix))]
pub(crate) mod fixture {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore, CapabilityToken};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    use std::path::Path;
    use std::sync::Arc;

    fn value(name: &str) -> serde_json::Value {
        let file = include_str!("../fixtures/saved-permissions-2.0.2.json");
        serde_json::from_str::<serde_json::Value>(file).unwrap()[name].clone()
    }

    /// The saved text of one permission.
    pub(crate) fn saved(name: &str) -> String {
        value(name).as_str().unwrap().to_owned()
    }

    pub(crate) fn token(name: &str) -> CapabilityToken {
        let token = CapabilityToken::from_base64(&saved(name)).unwrap();
        assert_eq!(token.version(), 1);
        token
    }

    /// Gives the Home in `data` the key that signed the saved permissions.
    pub(crate) fn write_signing_key(data: &Path) {
        let byte = u8::try_from(value("signing_key_byte").as_u64().unwrap()).unwrap();
        std::fs::write(data.join("signing_key"), [byte; 32]).unwrap();
    }

    pub(crate) fn manager(data: &Path) -> Arc<CapabilityManager> {
        write_signing_key(data);
        Arc::new(
            CapabilityManager::load_or_generate(
                data,
                Arc::new(CapabilityStore::new()),
                Arc::new(AuditLog::new()),
                Arc::new(MetricsManager::new()),
            )
            .unwrap(),
        )
    }

    /// An update that can still go back, until the returned lock is dropped.
    pub(crate) fn update_in_progress(data: &Path) -> crate::host_lock::FileLock {
        let controller = data.join("update-controller");
        std::fs::create_dir_all(&controller).unwrap();
        std::fs::write(controller.join("active-request.json"), b"{}").unwrap();
        let lock = std::fs::File::create(controller.join("controller.lock")).unwrap();
        let lock = crate::host_lock::FileLock::exclusive(lock).unwrap();
        assert!(crate::update_controller::update_can_roll_back(data));
        lock
    }
}
