//! The disk with a person's website sign-ins and the lock of Home, for a page
//! that opens and for a reset.
use super::*;

/// The key travels to the machine with its one-time password and nowhere else.
#[cfg(unix)]
pub(super) type DiskKey = crate::api::browser_profile_reset::sealed_disk::DiskKey;
#[cfg(not(unix))]
pub(super) type DiskKey = String;

/// Puts this person's disk under the lock when it is not yet, and says so in the
/// descriptor. None while this Home has no passphrase.
pub(super) async fn profile_under_lock(
    data_dir: &FsPath,
    profile: &mut serde_json::Value,
) -> anyhow::Result<Option<DiskKey>> {
    #[cfg(unix)]
    {
        use crate::api::browser_profile_reset::sealed_disk;
        let text = |name: &str| profile[name].as_str().unwrap_or_default().to_owned();
        let (dir, disk) = (data_dir.to_owned(), PathBuf::from(text("disk_path")));
        let profile_key = text("profile_key");
        let line = browser_vz_transport_configured(data_dir);
        let key = tokio::task::spawn_blocking(move || {
            // Only an engine with a private line can be given a key.
            anyhow::ensure!(
                line || !crate::home_key_custody::has_passphrase(&home_launch_auth_data_dir(&dir)),
                sealed_disk::NEEDS_UPDATE
            );
            sealed_disk::key_for_launch(&dir, &disk, &profile_key)
        })
        .await??;
        profile["encrypted"] = key.is_some().into();
        Ok(key)
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, profile);
        Ok(None)
    }
}

impl BrowserVzTransportLaunch {
    pub(super) fn with_disk_key(mut self, key: Option<DiskKey>) -> Self {
        if let Some(key) = key {
            self.secret["profile_disk_key"] = key.as_str().into();
        }
        self
    }
}

impl BrowserOpenFailure {
    /// Nothing was started for the page yet. What the person can do stands there.
    pub(super) fn profile_lock(error: anyhow::Error) -> Self {
        #[cfg(unix)]
        {
            use crate::api::browser_profile_reset::sealed_disk::*;
            if let Some(NoRoom(refusal)) = error.downcast_ref::<NoRoom>() {
                let body = BrowserOpenFailureBody::Refused(*refusal);
                return Self::new(StatusCode::SERVICE_UNAVAILABLE, body, error);
            }
            let told = error.to_string();
            let known = [NEEDS_UPDATE, OTHER_LOCK, STILL_OPEN];
            if let Some(message) = known.into_iter().find(|known| told == *known) {
                let body = BrowserOpenFailureBody::HostSetupRequired {
                    message: message.into(),
                };
                return Self::new(StatusCode::CONFLICT, body, error);
            }
        }
        Self::provider("browser", error)
    }
}

pub(super) fn browser_profile_reset_error_response(
    error: crate::api::browser_profile_reset::ProfileResetError,
) -> Response {
    use crate::api::browser_profile_reset::ProfileResetError;
    match error {
        #[cfg(unix)]
        ProfileResetError::Busy | ProfileResetError::Unsafe(_) => {
            (StatusCode::CONFLICT, error.to_string()).into_response()
        }
        ProfileResetError::UnsupportedHost => {
            (StatusCode::CONFLICT, error.to_string()).into_response()
        }
        error => gateway_provider_error_response("browser", anyhow::anyhow!(error)),
    }
}
