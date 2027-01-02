//! A connection module checks the Home that loads it.
//!
//! Home checks a module before it loads it (`connection_module`). A module that
//! wants to know its Home too exports one more function. It gives 32 fresh
//! bytes, and Home answers with its signed release, as it was signed, and a
//! statement over these bytes, this module and that release, signed with its
//! own key. A module that says no is not started, and System says why. A module
//! without the function starts as before.
//!
//! This is no proof against a Home that sets out to cheat, because the module
//! runs in that Home's memory. The page is `docs/CONNECTION_MODULE.md`.
use anyhow::{ensure, Context};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::carrier::module_link::PeerKey;

const ENTRY: &str = "elastos_carrier_home_v1";
const VERSION: u32 = 1;
const DOMAIN: &str = "elastos.connection-module.home.v1";
const SCHEMA: &str = "elastos.connection-module.home/v1";

/// What Home gives to `check`. It is valid during that call.
#[repr(C)]
struct HomeV1 {
    size: u32,
    version: u32,
    own_key: *const u8,
    head: *const u8,
    head_length: usize,
    release: *const u8,
    release_length: usize,
    statement: *const u8,
    statement_length: usize,
    signature: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CheckV1 {
    size: u32,
    version: u32,
    challenge: Option<unsafe extern "C" fn(*mut u8) -> i32>,
    check: Option<unsafe extern "C" fn(*const HomeV1) -> i32>,
}

type Entry = unsafe extern "C" fn() -> *const CheckV1;

/// Which Home loads which module.
pub(crate) struct Introduction {
    pub data: PathBuf,
    /// The key that signed the module, and its name in the signed bundle.
    pub publisher_did: String,
    pub module: String,
}

/// Lets the module check this Home, when it wants to. Call it before the
/// module's `start`. An error is a no, or a Home that could not answer.
pub(super) fn introduce(
    library: &dlopen2::raw::Library,
    own: &PeerKey,
    who: &Introduction,
    not_this: &'static str,
) -> anyhow::Result<()> {
    // SAFETY: the contract fixes the type of this symbol.
    let Ok(entry) = (unsafe { library.symbol::<Entry>(ENTRY) }) else {
        return Ok(());
    };
    // SAFETY: as above; the table is only read when it says it is this one.
    let table = unsafe {
        let table = entry();
        ensure!(!table.is_null() && table.is_aligned(), not_this);
        let head = table.cast::<[u32; 2]>().read();
        let size = std::mem::size_of::<CheckV1>() as u32;
        // This module wants to check Home in a way that this Home does not know.
        ensure!(head == [size, VERSION], not_this);
        table.read()
    };
    let (Some(challenge), Some(check)) = (table.challenge, table.check) else {
        anyhow::bail!(not_this);
    };
    let mut fresh = [0u8; 32];
    // SAFETY: the contract writes 32 bytes, and there is room for them.
    let status = unsafe { challenge(fresh.as_mut_ptr()) };
    // It has not seen this Home yet, so no number has a meaning of its own.
    if status != 0 {
        return refused_with(status);
    }
    let answer = Answer::to(&fresh, own, who)
        .context(say!("server.home_could_not_show_this_module_its_release"))?;
    let home = HomeV1 {
        size: std::mem::size_of::<HomeV1>() as u32,
        version: VERSION,
        own_key: own.as_ptr(),
        head: answer.head.as_ptr(),
        head_length: answer.head.len(),
        release: answer.release.as_ptr(),
        release_length: answer.release.len(),
        statement: answer.statement.as_ptr(),
        statement_length: answer.statement.len(),
        signature: answer.signature.as_ptr(),
    };
    // SAFETY: `home` and all it points to live through the call.
    accepted(unsafe { check(&home) })
}

fn refused_with(status: i32) -> anyhow::Result<()> {
    anyhow::bail!(
        say!("server.this_module_does_not_accept_this_home_and"),
        status = status
    )
}

/// What `check` answered. The first four numbers have their meaning in the contract.
fn accepted(status: i32) -> anyhow::Result<()> {
    match status {
        0 => Ok(()),
        1 => anyhow::bail!(say!(
            "server.this_module_works_only_with_a_released_elastos"
        )),
        2 => anyhow::bail!(say!("server.this_module_does_not_know_who_signed_this")),
        3 => anyhow::bail!(say!("server.this_module_did_not_accept_what_home_said")),
        4 => anyhow::bail!(say!("server.this_module_found_another_elastos_program")),
        status => refused_with(status),
    }
}

struct Answer {
    /// Both are empty in a Home that was built from its source.
    head: Vec<u8>,
    release: Vec<u8>,
    statement: Vec<u8>,
    signature: [u8; 64],
}

impl Answer {
    fn to(fresh: &[u8; 32], own: &PeerKey, who: &Introduction) -> anyhow::Result<Self> {
        let signer = elastos_identity::existing_runtime_signer(&who.data)?;
        ensure!(
            signer.verifying_key().to_bytes() == *own,
            "this connection does not have the key of this Home"
        );
        let (head, release) = signed_release(&who.data)?.unwrap_or_default();
        let digest = |file: &[u8]| (!file.is_empty()).then(|| hex::encode(Sha256::digest(file)));
        let statement = serde_json::to_vec(&serde_json::json!({
            "schema": SCHEMA,
            "challenge": hex::encode(fresh),
            "home": hex::encode(own),
            "publisher": who.publisher_did,
            "module": who.module,
            "release_head": digest(&head),
            "release": digest(&release),
        }))?;
        let (signature, _) = crate::crypto::sign_in_domain(&signer, DOMAIN, &statement)?;
        let mut bytes = [0u8; 64];
        hex::decode_to_slice(signature, &mut bytes)?;
        Ok(Self {
            head,
            release,
            statement,
            signature: bytes,
        })
    }
}

/// The two files of the release that this Home was installed from, checked just
/// now. `None`: it was built from its source. A release that cannot be read is
/// an error and not `None`.
fn signed_release(data: &Path) -> anyhow::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let Some(source) = crate::setup::installed_release_source(data)? else {
        return Ok(None);
    };
    let program = crate::binaries::installed_program(&source)?;
    crate::installed_release::read_signed_pair(data, &program, &source).map(Some)
}
