//! Whose sign-ins opened a running app, and when that ends the app.
//!
//! A sign-out is a goodbye in one window. The person's apps go on while they
//! are signed in elsewhere, and end when they are signed in nowhere. Taking a
//! sign-in back, by removing the session or its passkey, says that it should
//! not have been there. What it opened ends then, unless another window of the
//! person opened the same app too.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::auth::reads::{sign_ins, SignIn};

pub(crate) const SIGNED_OUT: &str = "the person who opened it is no longer signed in";
pub(crate) const TAKEN_BACK: &str = "the sign-in that opened it was removed";

/// What the person of an app reads where its screen was: that it ended with an
/// error, or that it was opened again, as from another window.
pub(crate) fn why_it_ended(info: &crate::runtime::RunningCapsuleInfo) -> Option<String> {
    let replaced = info.ended_at.is_some() && info.cause.as_deref() == Some("stopped: replaced");
    let again = || "Home runs this app once. It was opened again, so it ended here.".into();
    info.error_for_its_person().or_else(|| replaced.then(again))
}

pub(crate) struct Openers {
    auth: PathBuf,
    person: String,
    windows: Mutex<Vec<Window>>,
}

struct Window {
    /// The session and the grant.
    sign_in: (String, String),
    /// When it runs out, as last seen.
    until: Option<u64>,
    /// It ended without being taken back.
    left: bool,
}

impl Openers {
    pub(crate) fn new(auth: PathBuf, person: String, sign_in: (String, String)) -> Self {
        let openers = Self {
            auth,
            person,
            windows: Mutex::default(),
        };
        openers.join(sign_in);
        #[cfg(test)]
        openers.know_the_sign_in();
        openers
    }

    /// A person's start was just let in by this sign-in. A test whose Runtime
    /// looks for it in another folder loses the app a second later, or not, as
    /// fast as the machine is. It fails here instead, each time.
    #[cfg(test)]
    fn know_the_sign_in(&self) {
        let asked: Vec<_> = self.windows().iter().map(|w| w.sign_in.clone()).collect();
        let found = sign_ins(&self.auth, &self.person, &asked, crate::auth::now_ts());
        let known = |found: &SignIn| *found != SignIn::Gone;
        assert!(
            found.is_ok_and(|(_, found)| found.iter().all(known)),
            "the sign-in that opens this app is not in {}: name the person's Home \
             with set_test_home_launch_auth_data_dir",
            self.auth.display()
        );
    }

    /// Another window of the same person opened the running app.
    pub(crate) fn join(&self, sign_in: (String, String)) {
        let mut windows = self.windows();
        if !windows.iter().any(|window| window.sign_in == sign_in) {
            windows.push(Window {
                sign_in,
                until: None,
                left: false,
            });
        }
    }

    fn windows(&self) -> std::sync::MutexGuard<'_, Vec<Window>> {
        self.windows
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Why the app has to end, if it has to.
    fn look(&self, now: u64) -> Option<&'static str> {
        // One look sees one record, and no window joins during it.
        let mut windows = self.windows();
        let asked: Vec<_> = windows.iter().map(|w| w.sign_in.clone()).collect();
        let Ok((signed_in, found)) = sign_ins(&self.auth, &self.person, &asked, now) else {
            return Some(SIGNED_OUT);
        };
        let mut taken_back = true;
        for (window, found) in windows.iter_mut().zip(found) {
            match found {
                SignIn::ActiveUntil(until) => window.until = Some(until),
                SignIn::Over => window.left = true,
                SignIn::Gone => window.left |= window.until.is_some_and(|until| until <= now),
            }
            taken_back &= found == SignIn::Gone && !window.left;
        }
        match (signed_in, taken_back) {
            (_, true) => Some(TAKEN_BACK),
            (false, _) => Some(SIGNED_OUT),
            (true, false) => None,
        }
    }

    /// Returns with the reason when the app has to end. One look can meet a
    /// record that is being written, so it takes two in a row.
    pub(crate) async fn gone(self: std::sync::Arc<Self>) -> &'static str {
        let mut before = false;
        let mut wait = Duration::ZERO;
        loop {
            // The first look is at once: it learns when the sign-in runs out.
            tokio::time::sleep(wait).await;
            wait = Duration::from_secs(1);
            let openers = self.clone();
            let look = move || openers.look(crate::auth::now_ts());
            let now = tokio::task::spawn_blocking(look).await;
            match now.unwrap_or(Some(SIGNED_OUT)) {
                Some(why) if before => return why,
                why => before = why.is_some(),
            }
        }
    }
}
