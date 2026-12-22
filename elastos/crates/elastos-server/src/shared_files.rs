//! The files a person shared with a running app through Home's file picker.
//!
//! Such a right to read ends when it is revoked, when the app stops, and when
//! the person who shared the file signs out. Apps run in a second process that
//! never hears of a sign-out, so each use asks the sign-in record itself: an
//! app's read before it starts, and Home's read of the screen before a picture
//! goes out. A sign-in that cannot be read counts as ended. An app holds 32
//! files at most, and the right to the one that makes room ends with it. So
//! this list is never longer than what running apps hold.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use elastos_common::CapsuleId;
use elastos_compute::providers::{ComponentProvider, HostState};

use crate::api::handlers::capability::tell_v2_grant_revoked;
use crate::runtime::FrameFileGrant;

const SIGNED_OUT: &str = "the person who shared this file signed out";
const LET_GO: &str = "the app holds newer files or has stopped";

/// The sign-in that shared one file.
#[derive(Clone)]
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
    grant: Arc<FrameFileGrant>,
}

#[derive(Default)]
pub(crate) struct SharedFiles(Mutex<Vec<SharedFile>>);

impl SharedFiles {
    fn files(&self) -> MutexGuard<'_, Vec<SharedFile>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Notes a choice before the app hears of it, so its first read is asked
    /// about already. This takes no other lock: the caller holds the app's.
    pub(crate) fn note(&self, app: &str, sharer: Sharer, grant: Arc<FrameFileGrant>) {
        let Ok((encoded, _)) = grant.encode() else {
            return;
        };
        self.files().push(SharedFile {
            app: app.to_owned(),
            encoded,
            sharer,
            grant,
        });
    }

    /// The app never heard of this choice.
    pub(crate) async fn undo(&self, grant: &Arc<FrameFileGrant>, reason: &str) {
        self.files().retain(|file| !Arc::ptr_eq(&file.grant, grant));
        grant.revoke(reason).await;
    }

    /// An app holds a bounded number of files, and the oldest makes room. Its
    /// right ends here too, as does that of an app that has stopped.
    pub(crate) async fn end_let_go(&self, host: &HostState, guests: Option<&ComponentProvider>) {
        // Ask the books without holding this list: a delivery takes them in
        // the other order.
        let seen: Vec<(String, String)> = self
            .files()
            .iter()
            .map(|file| (file.app.clone(), file.encoded.clone()))
            .collect();
        let gone: Vec<(String, String)> = seen
            .into_iter()
            .filter(|(app, encoded)| !host.guest_holds_grant(&CapsuleId::new(app), encoded))
            .collect();
        let ended = self.take(|file| {
            gone.iter()
                .any(|(app, encoded)| *app == file.app && *encoded == file.encoded)
        });
        end(ended, LET_GO, Some(host), guests).await;
    }

    /// Revokes what this app still holds from a person who signed out.
    pub(crate) async fn end_signed_out(
        &self,
        app: &str,
        host: Option<&HostState>,
        guests: Option<&ComponentProvider>,
    ) {
        let ended = self.take(|file| file.app == app && !file.sharer.is_signed_in());
        end(ended, SIGNED_OUT, host, guests).await;
    }

    /// The app ended, and its settlement revoked every right it had.
    pub(crate) fn forget(&self, app: &str) {
        self.files().retain(|file| file.app != app);
    }

    fn take(&self, ends: impl Fn(&SharedFile) -> bool) -> Vec<SharedFile> {
        self.files().extract_if(.., |file| ends(file)).collect()
    }
}

async fn end(
    files: Vec<SharedFile>,
    reason: &str,
    host: Option<&HostState>,
    guests: Option<&ComponentProvider>,
) {
    for file in files {
        // Nobody is left to tell when the app has stopped.
        let running = host.is_none_or(|host| host.has_guest(&CapsuleId::new(&file.app)));
        if running {
            tell_v2_grant_revoked(host, guests, &file.app, file.grant.token()).await;
        }
        file.grant.revoke(reason).await;
    }
}
