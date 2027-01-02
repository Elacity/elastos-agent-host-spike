//! The pass of a connection module.
//!
//! A module can come with a pass: an item on a chain that its owner holds. The
//! module's signed `capsule.json` names it in the same field as a paid app
//! (`access`). Home asks the chain for it with the approval in Inbox, and signs
//! and keeps what the chain said. Without a clear yes nothing is approved.
//!
//! At a start Home is locked, and the module may be its only way out, so nobody
//! can be asked then. The kept answer counts. Later Home asks again and again.
//! A clear no stops the module and keeps later starts from loading it. When
//! nobody could be asked, nothing changes: that is not a no.
//!
//! In this version only passes on a test chain count.
use crate::access_gate::{AccessDenial, AccessGrant, AccessQuery, InstalledGate};
use anyhow::{ensure, Context};
use elastos_common::AccessPolicy;
use elastos_runtime::auth::RuntimeAuditEventV1;
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Weak};
use std::time::Duration;

const SCHEMA: &str = "elastos.connection-passes/v1";
const EVENT: &str = "connection.pass.checked";
/// Elastos Smart Chain Testnet, Base Sepolia, Sepolia, and a chain on this
/// computer. Their coins are worth nothing.
const TEST_CHAINS: [u64; 4] = [21, 84_532, 11_155_111, 31_337];
const MAX_BYTES: usize = 256 * 1024;
/// How soon Home asks again after a clear answer, and when nobody could be asked.
const AGAIN: Duration = Duration::from_secs(600);
const SOON: Duration = Duration::from_secs(60);

/// Why a module is not used for its pass. The owner reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassRefusal {
    NotHeld,
    /// Nobody could be asked, so nothing is known.
    Unchecked,
    /// The owner has not allowed the address that has to be asked.
    WebAccess,
    NotATestChain,
}

impl std::fmt::Display for PassRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotHeld => say!("server.this_module_needs_a_pass_and_no_wallet_of"),
            Self::Unchecked => say!("server.home_could_not_find_out_whether_you_hold_the"),
            Self::WebAccess => say!("server.home_may_not_ask_yet_whether_you_hold_the"),
            Self::NotATestChain => say!("server.the_pass_of_this_module_is_not_on_a_test"),
        })
    }
}
impl std::error::Error for PassRefusal {}

/// What the chain said about one module and its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Seen {
    pub held: bool,
    /// The item, as the module's signed manifest named it.
    pass: String,
    /// The newest block in which the pass was seen in the owner's wallet.
    pub block: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    schema: String,
    /// By the module's CID: what Home signed about it last.
    passes: BTreeMap<String, RuntimeAuditEventV1>,
}

/// Guards the file, and knows for each module which question the kept answer
/// belongs to. Several can be asked at the same time, and the first one asked
/// can be the last one answered.
static STORE: Mutex<BTreeMap<(PathBuf, String), u64>> = Mutex::new(BTreeMap::new());
static QUESTIONS: AtomicU64 = AtomicU64::new(0);

/// One answer is kept and acted on before the next one. Without this a module
/// could still stop for an older no after a newer yes was kept.
static ACTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The number of a question that is asked now.
fn question() -> u64 {
    QUESTIONS.fetch_add(1, Ordering::SeqCst) + 1
}

fn path(data: &Path) -> PathBuf {
    data.join("ElastOS/System/Auth/connection-passes.json")
}

fn read(data: &Path) -> anyhow::Result<Store> {
    let path = path(data);
    let empty = || Store {
        schema: SCHEMA.into(),
        passes: BTreeMap::new(),
    };
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(empty()),
        found => {
            let found = found?;
            ensure!(
                found.is_file() && found.len() <= MAX_BYTES as u64,
                "the kept answers about passes are not a small regular file"
            );
        }
    }
    let store: Store = serde_json::from_slice(&std::fs::read(&path)?)?;
    ensure!(store.schema == SCHEMA, "the kept answers have another form");
    Ok(store)
}

/// Where these answers go, when they may go there.
fn place_for(data: &Path, store: &Store) -> anyhow::Result<PathBuf> {
    let path = path(data);
    let parent = path.parent().context("the kept answers have no folder")?;
    crate::auth_state_files::ensure_regular_auth_parent(data, parent)?;
    ensure!(
        serde_json::to_vec_pretty(store)?.len() <= MAX_BYTES,
        "there are too many kept answers about passes"
    );
    Ok(path)
}

fn write(data: &Path, store: &Store) -> anyhow::Result<()> {
    crate::auth_state_files::write_secret_json_atomic(&place_for(data, store)?, store)
}

/// Writes into the file that is there, for a folder that takes no new file. It
/// makes no file and follows no link. When it breaks off halfway, a start
/// accepts nothing of what is left.
#[cfg(unix)]
fn overwrite(data: &Path, store: &Store) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(place_for(data, store)?)?;
    ensure!(
        file.metadata()?.is_file(),
        "the kept answers about passes are not a regular file"
    );
    file.set_len(0)?;
    file.write_all(&serde_json::to_vec_pretty(store)?)?;
    Ok(file.sync_all()?)
}

#[cfg(not(unix))]
fn overwrite(_: &Path, _: &Store) -> anyhow::Result<()> {
    anyhow::bail!("unsupported on this platform")
}

/// What Home knows about the pass of this module. `None`: nobody has asked yet.
pub(crate) fn kept(data: &Path, cid: &str, pass: &AccessPolicy) -> anyhow::Result<Option<Seen>> {
    let store = read(data)?;
    let Some(event) = store.passes.get(cid) else {
        return Ok(None);
    };
    crate::provider_install::verify_decision(data, event)?;
    let seen: Seen = serde_json::from_str(&event.reason)?;
    ensure!(
        event.event_type == EVENT && event.challenge_id.as_deref() == Some(cid),
        "the kept answer is about something else"
    );
    // Another item under the same module cannot be: the CID covers its name.
    ensure!(seen.pass == pass.canonical_item_id(), "another pass");
    Ok(Some(seen))
}

/// The signed answer kept for this module, if Home can still use it.
fn stored_seen(data: &Path, store: &Store, cid: &str) -> Option<Seen> {
    let event = store.passes.get(cid)?;
    crate::provider_install::verify_decision(data, event).ok()?;
    if event.event_type != EVENT || event.challenge_id.as_deref() != Some(cid) {
        return None;
    }
    serde_json::from_str(&event.reason).ok()
}

fn signed_answer(
    data: &Path,
    cid: &str,
    person: &str,
    seen: &Seen,
) -> anyhow::Result<RuntimeAuditEventV1> {
    let event = RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.into(),
        event_id: format!("audit:{:032x}", rand::random::<u128>()),
        event_type: EVENT.into(),
        principal_id: Some(person.into()),
        proof_binding_id: None,
        session_id: None,
        challenge_id: Some(cid.into()),
        capsule_id: None,
        result: if seen.held { "held" } else { "not_held" }.into(),
        reason: serde_json::to_string(seen)?,
        occurred_at: crate::auth::now_ts(),
        signer_did: None,
        signature: None,
    };
    crate::provider_install::sign_decision(data, event)
}

/// Keeps what the chain said to this question. `false`: a later question has its
/// answer already, the block is behind what is kept, or the module was removed
/// meanwhile, so the held flag did not change. The kept block never goes down.
///
/// An error means that a yes is not kept. A no always counts: a start trusts the
/// file, so no older yes may stay in it. All of that happens before the next
/// answer can be kept.
fn keep(data: &Path, cid: &str, person: &str, seen: &Seen, asked: u64) -> anyhow::Result<bool> {
    let mut answered = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let newest = answered.entry((data.into(), cid.into())).or_default();
    // A file that cannot be read holds nothing that a start would accept.
    let mut store = read(data).unwrap_or_else(|error| {
        tracing::warn!("the kept answers about passes are made anew: {error:#}");
        Store {
            schema: SCHEMA.into(),
            passes: BTreeMap::new(),
        }
    });
    let stored = stored_seen(data, &store, cid);
    let stored_block = stored.as_ref().map_or(0, |seen| seen.block);
    if seen.held && seen.block < stored_block {
        return Ok(false);
    }
    let mut seen = seen.clone();
    if !seen.held {
        seen.block = seen.block.max(stored_block);
    }
    if asked < *newest {
        // A later question already wrote. An older look may still raise the block.
        if let Some(mut before) = stored {
            if seen.block > before.block {
                before.block = seen.block;
                store
                    .passes
                    .insert(cid.into(), signed_answer(data, cid, person, &before)?);
                write(data, &store)?;
            }
        }
        return Ok(false);
    }
    // Also an answer that cannot be written is newer than the ones before it.
    *newest = asked;
    let written = signed_answer(data, cid, person, &seen).and_then(|event| {
        let before = store.passes.insert(cid.into(), event.clone());
        write(data, &store).or_else(|error| match seen.held {
            true => Err(error),
            false => overwrite(data, &store),
        })?;
        Ok((before, event))
    });
    let (before, event) = match written {
        Ok(written) => written,
        Err(error) if seen.held => return Err(error),
        Err(error) => {
            tracing::warn!("a no about a pass cannot be kept, so the older answer goes: {error:#}");
            store.passes.remove(cid);
            if let Err(error) = write(data, &store).or_else(|_| overwrite(data, &store)) {
                tracing::warn!("cannot drop the kept yes of a pass: {error:#}");
            }
            return Ok(true);
        }
    };
    // The owner's record gets each change, not each look.
    if before.is_none_or(|before| before.result != event.result) {
        if let Err(error) = crate::auth::append_audit_event(data, event) {
            tracing::warn!("a look at a pass is kept, but not in the record: {error:#}");
        }
    }
    Ok(true)
}

/// The owner removed these modules.
pub(crate) fn forget(data: &Path, cids: &[String]) {
    let mut answered = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let now = question();
    for cid in cids {
        answered.insert((data.into(), cid.clone()), now);
    }
    let Ok(mut store) = read(data) else { return };
    let before = store.passes.len();
    store.passes.retain(|cid, _| !cids.contains(cid));
    if store.passes.len() != before {
        if let Err(error) = write(data, &store) {
            tracing::warn!("cannot forget the pass of a removed module: {error:#}");
        }
    }
}

/// Whether a start may load this module, from what Home knows. `pass` is what
/// the checked manifest names.
pub(crate) fn admit(
    data: &Path,
    cid: &str,
    pass: Option<&AccessPolicy>,
) -> Result<(), PassRefusal> {
    let Some(pass) = pass else { return Ok(()) };
    match kept(data, cid, pass) {
        Ok(Some(seen)) if seen.held => Ok(()),
        Ok(Some(_)) => Err(PassRefusal::NotHeld),
        Ok(None) => Err(PassRefusal::Unchecked),
        Err(error) => {
            tracing::warn!("the kept answer about a pass cannot be used: {error:#}");
            Err(PassRefusal::Unchecked)
        }
    }
}

/// Who can say whether a person holds a pass.
#[async_trait::async_trait]
pub(crate) trait Ask: Send + Sync {
    async fn holds(&self, person: &str, pass: &AccessPolicy) -> Result<AccessGrant, PassRefusal>;
}

/// This Home's own chain settings and wallets, as for a paid app.
pub(crate) struct HomeChains {
    pub registry: Option<Weak<ProviderRegistry>>,
    pub data: PathBuf,
}

#[async_trait::async_trait]
impl Ask for HomeChains {
    async fn holds(&self, person: &str, pass: &AccessPolicy) -> Result<AccessGrant, PassRefusal> {
        #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
        if let Some(answer) = said_for_test(&self.data, pass) {
            return answer;
        }
        let registry = self.registry.as_ref().and_then(Weak::upgrade);
        let registry = registry.ok_or(PassRefusal::Unchecked)?;
        let chains = registry
            .send_raw("chain", &serde_json::json!({"op": "networks"}))
            .await
            .map_err(|_| PassRefusal::Unchecked)?;
        let rows = chains["data"]["networks"].as_array();
        let mut named = rows.into_iter().flatten().filter(|r| r["id"] == pass.chain);
        let number = named.next().and_then(|row| row["chain_id"].as_u64());
        match number {
            Some(number) if TEST_CHAINS.contains(&number) && named.next().is_none() => {}
            Some(_) => return Err(PassRefusal::NotATestChain),
            None => return Err(PassRefusal::Unchecked),
        }
        let gate = InstalledGate::default();
        gate.set(
            crate::elacity_access_gate::provider_access_gate(registry, self.data.clone()).await,
        )
        .await;
        let query = AccessQuery {
            principal_id: person.into(),
            policy: pass.clone(),
            session: None,
        };
        gate.check(&query).await.map_err(|why| match why {
            // Both are clear answers: the wallets were read, and the chain was asked.
            AccessDenial::OwnershipDenied
            | AccessDenial::NoVerifiedWallet
            | AccessDenial::NoCopy => PassRefusal::NotHeld,
            AccessDenial::WebAccess(_) => PassRefusal::WebAccess,
            other => {
                tracing::info!("nobody could say who holds the pass of a module: {other}");
                PassRefusal::Unchecked
            }
        })
    }
}

/// What a test lets the chain say to the Home at this place, block or refusal.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
static SAID: Mutex<BTreeMap<PathBuf, Result<u64, PassRefusal>>> = Mutex::new(BTreeMap::new());

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) fn say_for_test(data: &Path, answer: Result<u64, PassRefusal>) {
    SAID.lock().unwrap().insert(data.into(), answer);
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
fn said_for_test(data: &Path, pass: &AccessPolicy) -> Option<Result<AccessGrant, PassRefusal>> {
    let answer = *SAID.lock().unwrap().get(data)?;
    assert_eq!(pass.item_id, "7", "asked about another pass");
    Some(answer.map(|block| AccessGrant {
        holder_did: "did:key:holder".into(),
        block,
        checked_at: 1,
        copy: None,
    }))
}

/// Before an approval in Inbox: the person who approves holds the pass now.
/// Nothing is used up here, so after a refusal they can simply try again.
pub(crate) async fn for_approval(
    ask: &dyn Ask,
    data: &Path,
    person: &str,
    cid: &str,
) -> anyhow::Result<()> {
    let Some(pass) = crate::provider_install::stored_pass(data, cid)? else {
        return Ok(());
    };
    let asked = question();
    let grant = ask.holds(person, &pass).await?;
    let seen = Seen {
        held: true,
        pass: pass.canonical_item_id(),
        block: grant.block,
    };
    if keep(data, cid, person, &seen, asked)? {
        return Ok(());
    }
    // A later question was answered first. That answer counts.
    Ok(admit(data, cid, Some(&pass))?)
}

/// What one more look at an approved module found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    NoPass,
    Held,
    NotHeld,
    /// Nobody could be asked. What was known before still counts.
    Unknown,
}

/// Ask again for an approved module. A clear no stops it at once.
pub(crate) async fn look_again(ask: &dyn Ask, data: &Path, cid: &str) -> Look {
    let known = (|| {
        let Some(pass) = crate::provider_install::stored_pass(data, cid)? else {
            return Ok(None);
        };
        let person = crate::provider_install::approver_of(data, cid)?;
        anyhow::Ok(Some((pass, person)))
    })();
    let (pass, person) = match known {
        Ok(Some(known)) => known,
        Ok(None) => return Look::NoPass,
        Err(error) => {
            tracing::warn!("the pass of a connection module cannot be read: {error:#}");
            return Look::Unknown;
        }
    };
    let asked = question();
    let answer = ask.holds(&person, &pass).await;
    let _one = ACTING.lock().await;
    let before = kept(data, cid, &pass).unwrap_or_default();
    let last = before.map_or(0, |seen| seen.block);
    let (held, block) = match answer {
        // A chain that is behind tells of a time before what is known.
        Ok(grant) if grant.block < last => return Look::Unknown,
        Ok(grant) => (true, grant.block),
        Err(PassRefusal::NotHeld) => (false, last),
        Err(_) => return Look::Unknown,
    };
    let seen = Seen {
        held,
        pass: pass.canonical_item_id(),
        block,
    };
    match keep(data, cid, &person, &seen, asked) {
        Ok(true) => {}
        // The answer comes late, and what is known is newer.
        Ok(false) => return Look::Unknown,
        Err(error) => {
            // A yes that is not kept would tell the owner to restart, and the
            // restart would still refuse the module.
            tracing::warn!("what the chain said about a pass cannot be kept: {error:#}");
            return Look::Unknown;
        }
    }
    if held {
        crate::connection_module::pass_is_there(data, cid);
        return Look::Held;
    }
    crate::connection_module::stop_without_pass(data, cid).await;
    Look::NotHeld
}

/// Looks at the passes of all approved modules for as long as Home runs. While
/// Home is locked nobody can say whose wallet it is, so it asks again soon.
pub(crate) async fn watch(ask: impl Ask, data: PathBuf) {
    loop {
        let modules = crate::provider_install::carrier_library_grants(&data);
        let mut wait = AGAIN;
        for (cid, _) in modules.unwrap_or_default() {
            if look_again(&ask, &data, &cid).await == Look::Unknown {
                wait = SOON;
            }
        }
        tokio::time::sleep(wait).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    use serde_json::{json, Value};
    use std::sync::Arc;

    struct Chains(Value);

    #[async_trait::async_trait]
    impl Provider for Chains {
        fn name(&self) -> &'static str {
            "test-chains"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec![]
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            assert_eq!(request["op"], "networks", "a wallet was asked about on it");
            Ok(json!({"status": "ok", "data": {"networks": self.0}}))
        }
    }

    /// Falsifier: drop the match on `TEST_CHAINS`, and a pass on a chain with
    /// real money gets as far as the wallets.
    #[tokio::test]
    async fn only_a_pass_on_a_test_chain_is_looked_for() {
        let home = tempfile::tempdir().unwrap();
        let pass = AccessPolicy {
            chain: "here".into(),
            contract: format!("0x{}", "ab".repeat(20)),
            item_id: "7".into(),
            witnesses: Vec::new(),
        };
        let ask = async |rows: Value| {
            let registry = Arc::new(ProviderRegistry::new());
            registry
                .register_sub_provider("chain", Arc::new(Chains(rows)))
                .await
                .unwrap();
            let chains = HomeChains {
                registry: Some(Arc::downgrade(&registry)),
                data: home.path().into(),
            };
            chains.holds("person:local:a", &pass).await.unwrap_err()
        };
        for real in [1, 20, 8453] {
            let rows = json!([{"id": "here", "chain_id": real}]);
            assert_eq!(ask(rows).await, PassRefusal::NotATestChain, "{real}");
        }
        // Two chains of one name: nobody knows which one is meant.
        let two = json!([{"id": "here", "chain_id": 21}, {"id": "here", "chain_id": 1}]);
        assert_eq!(ask(two).await, PassRefusal::NotATestChain);
        // A test chain goes on to the wallets, and this Home has none to ask.
        for test in TEST_CHAINS {
            let rows = json!([{"id": "here", "chain_id": test}]);
            assert_eq!(ask(rows).await, PassRefusal::Unchecked, "{test}");
        }
        for unknown in [
            json!([]),
            json!(null),
            json!([{"id": "other", "chain_id": 21}]),
        ] {
            assert_eq!(ask(unknown).await, PassRefusal::Unchecked);
        }
        // A Home that is going down, or has no programs for this, says no to nobody.
        let none = HomeChains {
            registry: None,
            data: home.path().into(),
        };
        let answer = none.holds("person:local:a", &pass).await;
        assert_eq!(answer.unwrap_err(), PassRefusal::Unchecked);
    }

    /// `keep` holds the file from the first look to the last write, so when it is
    /// done, nothing of its question is left to do that could meet a newer one.
    /// Falsifiers: give back an error for the no, and the old yes stays; move
    /// `*newest = asked` behind the write, and the older no counts.
    #[test]
    fn an_answer_that_cannot_be_written_is_settled_before_the_next_one() {
        use std::fs::{set_permissions, Permissions};
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        elastos_identity::load_or_create_did(data).unwrap();
        let pass = AccessPolicy {
            chain: "here".into(),
            contract: format!("0x{}", "ab".repeat(20)),
            item_id: "7".into(),
            witnesses: Vec::new(),
        };
        let answer = |held, block, asked| {
            let seen = Seen {
                held,
                pass: pass.canonical_item_id(),
                block,
            };
            keep(data, "module", "person:local:a", &seen, asked)
        };
        let now = || {
            let seen = kept(data, "module", &pass).unwrap().unwrap();
            (seen.held, seen.block)
        };
        let auth = data.join("ElastOS/System/Auth");
        let writable = |yes| {
            let mode = if yes { 0o700 } else { 0o555 };
            set_permissions(&auth, Permissions::from_mode(mode)).unwrap();
        };
        assert!(answer(true, 50, question()).unwrap());

        // A newer yes that cannot be kept is still the newer answer.
        let (older, newer) = (question(), question());
        writable(false);
        let yes = answer(true, 60, newer);
        let no = answer(false, 50, older);
        writable(true);
        assert!(yes.is_err());
        assert!(!no.unwrap());
        assert_eq!(now(), (true, 50));

        writable(false);
        let no = answer(false, 50, question());
        let left = now();
        writable(true);
        assert_eq!(left, (false, 50), "the kept yes outlived the no: {no:?}");
        assert!(no.unwrap());
        assert!(answer(true, 70, question()).unwrap());
        assert_eq!(now(), (true, 70));
    }
}
