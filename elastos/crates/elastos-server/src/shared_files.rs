//! The files a person shared with a running app through Home's file picker.
//!
//! Such a right to read ends when it is revoked, when the app stops, when Home
//! locks, and when the person who shared the file signs out. Apps run in a
//! second process that never hears of a sign-out, so each use asks the sign-in
//! record itself: an app's read before it starts, and Home's read of the screen
//! before a picture goes out. A sign-in that cannot be read counts as ended. An app holds 32
//! files at most, and the right to the one that makes room ends with it. So
//! this list is never longer than what running apps hold.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use elastos_common::CapsuleId;
use elastos_compute::providers::{ComponentProvider, HostState};

use crate::api::handlers::capability::tell_v2_grant_revoked;
use crate::runtime::FrameFileGrant;

const SIGNED_OUT: &str = "the person who shared this file signed out";
const LOCKED: &str = "Home was locked";
const LET_GO: &str = "the app holds newer files or has stopped";

/// Whether this Home is locked, so that no app may start, be prepared or read.
pub(crate) fn home_is_locked(home: &Path) -> bool {
    #[cfg(unix)]
    {
        crate::home_key_custody::apps_locked(home)
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        false
    }
}

/// The sign-in that shared one file.
#[derive(Clone)]
pub(crate) struct Sharer {
    pub(crate) auth_dir: PathBuf,
    pub(crate) person: String,
    pub(crate) session: String,
}

impl Sharer {
    fn is_signed_in(&self) -> bool {
        crate::auth::load_active_session_grant(&self.auth_dir, &self.session, crate::auth::now_ts())
            .is_ok_and(|grant| grant.principal_id == self.person)
    }

    /// The person can still open this file: they are signed in, and Home is
    /// not locked.
    pub(crate) fn shares(&self) -> bool {
        !home_is_locked(&self.auth_dir) && self.is_signed_in()
    }
}

#[derive(Clone)]
struct SharedFile {
    app: String,
    encoded: String,
    sharer: Sharer,
    grant: Arc<FrameFileGrant>,
}

#[derive(Default)]
pub(crate) struct SharedFiles {
    list: Mutex<Vec<SharedFile>>,
    ending: tokio::sync::Mutex<()>,
}

impl SharedFiles {
    fn files(&self) -> MutexGuard<'_, Vec<SharedFile>> {
        self.list.lock().unwrap_or_else(|error| error.into_inner())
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
        let let_go =
            |file: &SharedFile| !host.guest_holds_grant(&CapsuleId::new(&file.app), &file.encoded);
        self.end(let_go, LET_GO, Some(host), guests).await;
    }

    /// Revokes what this app still holds from a person who signed out, or from
    /// a Home that was locked. When it
    /// returns, no read and no screen of the app has any of it.
    pub(crate) async fn end_signed_out(
        &self,
        app: &str,
        host: Option<&HostState>,
        guests: Option<&ComponentProvider>,
    ) {
        let locked = |file: &SharedFile| file.app == app && home_is_locked(&file.sharer.auth_dir);
        self.end(locked, LOCKED, host, guests).await;
        let signed_out = |file: &SharedFile| file.app == app && !file.sharer.is_signed_in();
        self.end(signed_out, SIGNED_OUT, host, guests).await;
    }

    /// Home was locked: every such right ends, also that of an app which did
    /// not stop.
    #[cfg(unix)]
    pub(crate) async fn end_all(&self, host: &HostState, guests: Option<&ComponentProvider>) {
        self.end(|_| true, LOCKED, Some(host), guests).await;
    }

    /// The one place where such rights end. A file stays on the list until its
    /// right is gone everywhere. So a second request, which comes while the
    /// first still ends them, finds it here and waits. A request that is broken
    /// off leaves the rest to the next one.
    async fn end(
        &self,
        ends: impl Fn(&SharedFile) -> bool,
        reason: &str,
        host: Option<&HostState>,
        guests: Option<&ComponentProvider>,
    ) {
        let ending = || {
            let files = self.files().clone();
            files.into_iter().filter(&ends).collect::<Vec<_>>()
        };
        if ending().is_empty() {
            return;
        }
        let _one_at_a_time = self.ending.lock().await;
        let files = ending();
        // Every picture leaves the screens before anything here waits.
        for file in &files {
            if let Some(host) = host {
                host.revoke_grant(&CapsuleId::new(&file.app), &file.encoded);
            }
        }
        for file in files {
            // Saving can wait for the disk, and other requests come in between.
            #[cfg(test)]
            tokio::task::yield_now().await;
            file.grant.revoke(reason).await;
            // Nobody is left to tell when the app has stopped.
            if host.is_none_or(|host| host.has_guest(&CapsuleId::new(&file.app))) {
                tell_v2_grant_revoked(host, guests, &file.app, file.grant.token()).await;
            }
            self.files()
                .retain(|kept| !Arc::ptr_eq(&kept.grant, &file.grant));
        }
    }

    /// The app ended, and its settlement revoked every right it had.
    pub(crate) fn forget(&self, app: &str) {
        self.files().retain(|file| file.app != app);
    }
}
