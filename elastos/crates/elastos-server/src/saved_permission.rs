//! A permission that a person gave stays theirs when the form of its saved token changes, or when
//! the clock is put back.
//!
//! Home uses tokens of the current version only, and none from ahead of its clock. Browser,
//! WalletConnect and Community presence save one for as long as the permission lasts. When they
//! read one of version 1, or one that Home gave while its clock was ahead, Home checks it as it
//! checks every token and saves a current token for the same person, action and resource.
//! A token that fails another check is not renewed.

use std::path::Path;

use elastos_runtime::capability::{Action, CapabilityManager, CapabilityToken, ResourceId};

/// The permission is valid. Home renews it when the update can no longer go back by itself,
/// because the version before the update reads version 1 only.
#[derive(Debug)]
pub(crate) struct UpdateFinishing;
impl std::fmt::Display for UpdateFinishing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.this_permission_goes_on_when_the_update"))
    }
}
impl std::error::Error for UpdateFinishing {}

/// The current token in the place of `token`; the caller saves it and then calls `retire`. `None`
/// means there is nothing to renew, and the caller's own check decides about the token it has. An
/// error leaves that token as it is: [`UpdateFinishing`], or nobody could sign the new one now.
pub(crate) async fn renew(
    data_dir: &Path,
    manager: &CapabilityManager,
    token: &CapabilityToken,
    holder: &str,
    action: Action,
    resource: &ResourceId,
) -> anyhow::Result<Option<CapabilityToken>> {
    if !is_renewable(manager, token, holder, action, resource).await {
        return Ok(None);
    }
    if waits_for_update(data_dir, token) {
        return Err(UpdateFinishing.into());
    }
    let renewed = manager.issue(
        holder,
        resource.clone(),
        action,
        token.constraints().clone(),
        token.expiry().copied(),
    )?;
    Ok(Some(renewed))
}

/// The version before the update reads version 1 only.
pub(crate) fn waits_for_update(data_dir: &Path, token: &CapabilityToken) -> bool {
    token.version() == 1 && crate::update_controller::update_can_roll_back(data_dir)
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
    if is_renewable(manager, token, holder, action, resource).await {
        if waits_for_update(data_dir, token) {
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

/// Ends a token whose renewed one is saved: a permission has one token, and Turn Off ends it.
/// Version 1 has ended by its form.
pub(crate) async fn retire(manager: &CapabilityManager, replaced: &CapabilityToken) {
    if replaced.version() == 1 {
        return;
    }
    if let Err(error) = manager.revoke(*replaced.id(), "permission renewed").await {
        tracing::warn!("could not record the end of a renewed permission token: {error}");
    }
}

/// Whether only the form of `token` or the clock is in the way. These are the checks of
/// `CapabilityManager::validate`. A token from ahead of the clock renews only when it has no end
/// time, so putting the clock back makes no permission longer.
pub(crate) async fn is_renewable(
    manager: &CapabilityManager,
    token: &CapabilityToken,
    holder: &str,
    action: Action,
    resource: &ResourceId,
) -> bool {
    let ahead = token.issued_at().is_future();
    if (token.version() != 1 && !ahead) || (ahead && token.expiry().is_some()) {
        return false;
    }
    // Runtime answers for the epoch, the revocation list and the end time of a current token
    // only. This copy asks for the same id and epoch. It is never saved and cannot be used:
    // its signature is of version 1, or its time is ahead.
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
        && token.principal_did().is_none()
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

    /// The same permission as this Home gives it now, with the clock an hour ahead.
    pub(crate) fn from_an_hour_ahead(name: &str) -> CapabilityToken {
        let hour_ahead = elastos_common::SecureTimestamp::after_hours(1);
        reissued(name, CapabilityToken::CURRENT_VERSION, |fields| {
            fields["issued_at"]["unix_secs"] = hour_ahead.unix_secs.into();
        })
    }

    /// The permission `name` with other `fields`, signed by the same Home.
    pub(crate) fn reissued(
        name: &str,
        version: u8,
        change: impl FnOnce(&mut serde_json::Value),
    ) -> CapabilityToken {
        let mut fields = serde_json::to_value(token(name)).unwrap();
        fields["version"] = version.into();
        change(&mut fields);
        let mut token: CapabilityToken = serde_json::from_value(fields).unwrap();
        token.sign(&elastos_runtime::signature::SigningKey::from_bytes(
            &signing_key(),
        ));
        token
    }

    /// Gives the Home in `data` the key that signed the saved permissions.
    pub(crate) fn write_signing_key(data: &Path) {
        std::fs::write(data.join("signing_key"), signing_key()).unwrap();
    }

    fn signing_key() -> [u8; 32] {
        [u8::try_from(value("signing_key_byte").as_u64().unwrap()).unwrap(); 32]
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use elastos_common::SecureTimestamp;

    /// A permission from ahead of the clock goes on. Only the clock may be in the way: every
    /// other check still ends it, and one with an end time does not get a new one.
    #[tokio::test]
    async fn only_the_clock_or_the_form_of_a_permission_is_renewed() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let manager = fixture::manager(data);
        let ahead = fixture::from_an_hour_ahead("browser");
        let (holder, resource) = (ahead.capsule().to_string(), ahead.resource().clone());
        let renews = |token: CapabilityToken, holder: &str, action: Action| {
            let (manager, holder, resource) = (manager.clone(), holder.to_string(), &resource);
            async move {
                renew(data, &manager, &token, &holder, action, resource)
                    .await
                    .unwrap()
            }
        };
        let hour = SecureTimestamp::after_hours(1).unix_secs;
        let current = CapabilityToken::CURRENT_VERSION;
        for version in [1, current] {
            let token = fixture::reissued("browser", version, |fields| {
                fields["issued_at"]["unix_secs"] = hour.into();
            });
            let renewed = renews(token, &holder, Action::Execute).await.unwrap();
            assert_eq!(renewed.version(), current);
            assert!(!renewed.issued_at().is_future());
            manager
                .validate(&renewed, &holder, Action::Execute, &resource, None)
                .await
                .unwrap();
        }
        // The present form with the present time is not renewed, and neither is one that ends.
        let present = fixture::reissued("browser", current, |_| ());
        assert!(renews(present, &holder, Action::Execute).await.is_none());
        let ends = fixture::reissued("browser", current, |fields| {
            fields["issued_at"]["unix_secs"] = hour.into();
            fields["expiry"] = serde_json::to_value(SecureTimestamp::after_hours(2)).unwrap();
        });
        assert!(renews(ends, &holder, Action::Execute).await.is_none());
        // Another person, another action, a changed token and an ended one.
        assert!(renews(ahead.clone(), "person:local:other", Action::Execute)
            .await
            .is_none());
        assert!(renews(ahead.clone(), &holder, Action::Read).await.is_none());
        let mut changed = serde_json::to_value(&ahead).unwrap();
        changed["issued_at"]["unix_secs"] = (hour + 60).into();
        let changed = serde_json::from_value(changed).unwrap();
        assert!(renews(changed, &holder, Action::Execute).await.is_none());
        retire(&manager, &ahead).await;
        assert!(renews(ahead, &holder, Action::Execute).await.is_none());
    }
}

/// Signs as the key keeper does, and a test can send it away.
#[cfg(all(test, unix))]
pub(crate) struct SignerThatLeaves {
    pub(crate) key: ed25519_dalek::SigningKey,
    pub(crate) away: std::sync::atomic::AtomicBool,
    pub(crate) leaves_after_a_look: std::sync::atomic::AtomicBool,
}

#[cfg(all(test, unix))]
impl SignerThatLeaves {
    /// A manager whose permissions this one signs.
    pub(crate) fn manager(self: &std::sync::Arc<Self>) -> CapabilityManager {
        let (key, signer) = (self.key.verifying_key(), std::sync::Arc::clone(self));
        CapabilityManager::with_signer(
            key,
            signer,
            Default::default(),
            Default::default(),
            Default::default(),
        )
    }

    pub(crate) fn here(key: [u8; 32]) -> std::sync::Arc<Self> {
        let key = ed25519_dalek::SigningKey::from_bytes(&key);
        std::sync::Arc::new(Self {
            key,
            away: Default::default(),
            leaves_after_a_look: Default::default(),
        })
    }

    pub(crate) fn leaves(&self, away: bool) {
        self.away.store(away, std::sync::atomic::Ordering::SeqCst);
    }

    /// It answers once more that it can sign, and is away when it has to.
    pub(crate) fn leaves_after_a_look(&self) {
        self.leaves(false);
        let after = &self.leaves_after_a_look;
        after.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn key(&self) -> std::io::Result<&ed25519_dalek::SigningKey> {
        match self.away.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err(std::io::Error::other("the key keeper is away")),
            false => Ok(&self.key),
        }
    }
}

#[cfg(all(test, unix))]
impl elastos_runtime::capability::manager::TokenSigner for SignerThatLeaves {
    fn sign_token(&self, token: &CapabilityToken) -> std::io::Result<[u8; 64]> {
        let mut token = token.clone();
        token.sign(self.key()?);
        Ok(*token.signature())
    }

    fn public_key(&self) -> std::io::Result<[u8; 32]> {
        let key = self.key()?.verifying_key().to_bytes();
        let after = &self.leaves_after_a_look;
        if after.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.leaves(true);
        }
        Ok(key)
    }
}
