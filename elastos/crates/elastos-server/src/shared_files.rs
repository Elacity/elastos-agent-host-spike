//! The files a person shared with a running app through Home's file picker.
//!
//! Such a right to read ends when it is revoked, when the app stops, and when
//! the person who shared the file signs out. Apps run in a second process that
//! never hears of a sign-out, so each use asks the sign-in record itself: an
//! app's read before it starts, and Home's read of the screen before a picture
//! goes out. A sign-in that cannot be read counts as ended.

use std::path::PathBuf;
use std::sync::Mutex;

use elastos_common::CapsuleId;
use elastos_compute::providers::{ComponentProvider, HostState};

use crate::api::handlers::capability::tell_v2_grant_revoked;
use crate::runtime::FrameFileGrant;

const SIGNED_OUT: &str = "the person who shared this file signed out";

/// The sign-in that shared one file.
pub(crate) struct Sharer {
    pub(crate) auth_dir: PathBuf,
    pub(crate) person: String,
    pub(crate) session: String,
}

impl Sharer {
    pub(crate) fn is_signed_in(&self) -> bool {
        crate::auth::load_active_session_grant(&self.auth_dir, &self.session, crate::auth::now_ts())
            .is_ok_and(|grant| grant.principal_id == self.person)
    }
}

struct SharedFile {
    app: String,
    encoded: String,
    sharer: Sharer,
    grant: FrameFileGrant,
}

#[derive(Default)]
pub(crate) struct SharedFiles(Mutex<Vec<SharedFile>>);

impl SharedFiles {
    /// Keeps a delivered choice, and forgets those no running app holds.
    pub(crate) fn keep(&self, host: &HostState, app: &str, sharer: Sharer, grant: FrameFileGrant) {
        let Ok((encoded, _)) = grant.encode() else {
            return;
        };
        let mut files = self.0.lock().unwrap_or_else(|error| error.into_inner());
        files.retain(|file| host.guest_holds_grant(&CapsuleId::new(&file.app), &file.encoded));
        files.push(SharedFile {
            app: app.to_owned(),
            encoded,
            sharer,
            grant,
        });
    }

    /// Revokes what this app still holds from a person who signed out.
    pub(crate) async fn end_signed_out(
        &self,
        app: &str,
        host: Option<&HostState>,
        guests: Option<&ComponentProvider>,
    ) {
        let ended: Vec<SharedFile> = {
            let mut files = self.0.lock().unwrap_or_else(|error| error.into_inner());
            files
                .extract_if(.., |file| file.app == app && !file.sharer.is_signed_in())
                .collect()
        };
        for file in ended {
            let id = CapsuleId::new(app);
            if host.is_none_or(|host| host.guest_holds_grant(&id, &file.encoded)) {
                tell_v2_grant_revoked(host, guests, app, file.grant.token()).await;
            }
            file.grant.revoke(SIGNED_OUT).await;
        }
    }
}
