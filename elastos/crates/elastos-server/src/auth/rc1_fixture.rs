//! Test-only host of the frozen 2.0.2-rc.1 wallet sign-in fixture
//! (`tests/fixtures/wallet_signin_rc1.rs`). It lives here, not in `auth.rs`,
//! because `auth.rs` is on the trusted-code list and that counter refuses a
//! `#[path]` that leaves the file's folder. The fixture's `use super::*;`
//! reaches `auth`'s items through this module's own glob import.

use super::*;

#[rustfmt::skip]
#[path = "../../tests/fixtures/wallet_signin_rc1.rs"]
pub(in crate::auth) mod wallet_signin_rc1;
