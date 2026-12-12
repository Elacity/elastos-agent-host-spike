//! Test-only host of the frozen 2.0.2-rc.1 wallet sign-in fixture
//! (`tests/fixtures/wallet_signin_rc1.rs`). It lives here, not in `auth.rs`,
//! because `auth.rs` is on the trusted-code list and that counter refuses a
//! `#[path]` that leaves the file's folder. The fixture's `use super::*;`
//! reaches `auth`'s items through this module's own glob import.

use super::*;

/// rc.1 took one process-wide auth mutation lock; the fork keys it per Home
/// (`auth_state_files::auth_state_mutation_lock`). The pinned fixture keeps its
/// verbatim zero-argument call, so this test-only host gives it a process-wide
/// lock of its own; the auth file lock it takes next still serialises it with
/// every other writer of that Home.
fn auth_state_mutation_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    &LOCK
}

#[rustfmt::skip]
#[path = "../../tests/fixtures/wallet_signin_rc1.rs"]
pub(in crate::auth) mod wallet_signin_rc1;
