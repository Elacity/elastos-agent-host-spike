//! Publisher-signed withdrawals. Each admission keeps one verified snapshot.
use crate::bundle_admission::BundleRefusal;
use crate::signature_envelope::{sign_envelope, verify_envelope, EnvelopeV1, SignaturePolicy};
use anyhow::{ensure, Result};
use ed25519_dalek::SigningKey;
use elastos_bundle_identity::LabCid;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{collections::BTreeMap, fs, io, time::SystemTime};

const REVOCATION_SCHEMA: &str = "elastos.capsule.revocation/v1";
const REVOCATION_STORE_SCHEMA: &str = "elastos.capsule.revocation-store/v1";
const REVOCATION_DOMAIN: &str = "elastos.capsule.revocation.v1";
pub(crate) const MAX_REVOCATIONS: usize = 1024;
const MAX_STORE_BYTES: usize = 256 * 1024;
const MAX_REASON_BYTES: usize = 256;
pub(crate) const FILE: &str = "ElastOS/System/Auth/bundle-revocations.json";
pub(crate) const PARENTS: [&str; 3] = ["ElastOS", "System", "Auth"];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevocationPayload {
    pub schema: String,
    pub publisher_did: String,
    pub revoked_cid: String,
    pub sequence: u64,
    pub revoked_at: u64,
    pub reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevocationStore {
    schema: String,
    revocations: Vec<EnvelopeV1>,
}

pub fn sign_revocation(key: &SigningKey, payload: &RevocationPayload) -> Result<EnvelopeV1> {
    let bytes = sign_envelope(key, &serde_json::to_vec(payload)?, REVOCATION_DOMAIN)?;
    let envelope = serde_json::from_slice(&bytes)?;
    verify_revocation_envelope(&envelope)?;
    Ok(envelope)
}

pub(crate) fn verify_revocation_envelope(envelope: &EnvelopeV1) -> Result<RevocationPayload> {
    // The general verifier skips unknown algorithms. Store only the signature it verifies.
    ensure!(
        envelope.signatures.len() == 1,
        "expected one revocation signature"
    );
    let policy = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let (bytes, signer) =
        verify_envelope(&serde_json::to_vec(envelope)?, REVOCATION_DOMAIN, &policy)?;
    let p: RevocationPayload = serde_json::from_slice(&bytes)?;
    ensure!(p.schema == REVOCATION_SCHEMA && p.publisher_did == signer && p.sequence > 0);
    // A release above the walk limit uses a UnixFS or raw archive CID.
    if p.revoked_cid.parse::<LabCid>().is_err() {
        let cid = cid::Cid::try_from(p.revoked_cid.as_str())?;
        ensure!(
            matches!(
                (cid.version(), cid.codec()),
                (cid::Version::V0, 0x70) | (cid::Version::V1, 0x55)
            ) && cid.hash().code() == 0x12
                && cid.hash().digest().len() == 32
                && cid.to_string() == p.revoked_cid
        );
    }
    ensure!(p.reason.len() <= MAX_REASON_BYTES && !p.reason.chars().any(char::is_control));
    Ok(p)
}

pub(crate) type RevocationSet = BTreeMap<(String, String), (RevocationPayload, EnvelopeV1)>;

#[cfg(unix)]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    fs::symlink_metadata(path)?;
    Err(io::ErrorKind::Unsupported.into())
}

fn read_store(dir: &Path) -> Result<RevocationSet> {
    let mut set = RevocationSet::new();
    let read = || {
        let mut parent = dir.to_owned();
        for part in PARENTS {
            parent.push(part);
            if !fs::symlink_metadata(&parent)?.is_dir() {
                return Err(io::Error::other("invalid revocation directory"));
            }
        }
        read_file(&dir.join(FILE))
    };
    let bytes = match read() {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(set),
        Err(e) => return Err(e.into()),
    };
    ensure!(bytes.len() <= MAX_STORE_BYTES, "revocation store too large");
    let store: RevocationStore = serde_json::from_slice(&bytes)?;
    ensure!(store.schema == REVOCATION_STORE_SCHEMA);
    ensure!(store.revocations.len() <= MAX_REVOCATIONS);
    for envelope in store.revocations {
        let p = verify_revocation_envelope(&envelope)?;
        let key = (p.publisher_did.clone(), p.revoked_cid.clone());
        ensure!(
            set.insert(key, (p, envelope)).is_none(),
            "duplicate revocation"
        );
    }
    Ok(set)
}

pub(crate) fn load_revocations(dir: &Path) -> Result<RevocationSet, BundleRefusal> {
    read_store(dir).map_err(|error| {
        tracing::warn!(%error, "Cannot verify the bundle revocation store");
        BundleRefusal::Store("Cannot verify the bundle revocation store".into())
    })
}

/// The same list for whoever asks many times a minute. It is read and checked
/// again when its file is another one than before: each change writes a new file.
pub(crate) fn current_revocations(dir: &Path) -> Result<Arc<RevocationSet>, BundleRefusal> {
    type Read = BTreeMap<PathBuf, (FileMark, Arc<RevocationSet>)>;
    static READ: Mutex<Read> = Mutex::new(BTreeMap::new());
    // The mark comes first. A file that is replaced meanwhile has another one next time.
    let mark = file_mark(&dir.join(FILE));
    let key = crate::auth_state_files::home_key(dir);
    let known = || READ.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((before, set)) = known().get(&key) {
        if mark.is_some() && *before == mark {
            return Ok(set.clone());
        }
    }
    let set = Arc::new(load_revocations(dir)?);
    if mark.is_some() {
        known().insert(key, (mark, set.clone()));
    }
    Ok(set)
}

type FileMark = Option<(u64, u64, SystemTime)>;

fn file_mark(path: &Path) -> FileMark {
    let is = fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let file = std::os::unix::fs::MetadataExt::ino(&is);
    #[cfg(not(unix))]
    let file = 0;
    Some((file, is.len(), is.modified().ok()?))
}

/// Callers that ingest remote notices must first select publishers trusted
/// or approved by this Home. A valid signature alone does not grant store space.
#[cfg(unix)]
pub fn record_revocations(dir: &Path, envelopes: &[EnvelopeV1]) -> Result<()> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    static LOCKS: custody::HomeMutexes = std::sync::OnceLock::new();
    // Admission reads the shared trust directory, including when `dir` is a
    // managed child's own data directory.
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(dir);
    ensure!(envelopes.len() <= MAX_REVOCATIONS, "too many revocations");
    let verified = envelopes
        .iter()
        .map(verify_revocation_envelope)
        .collect::<Result<Vec<_>>>()?;
    let _guard = custody::home_mutex(&LOCKS, &dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("revocation lock failed"))?;
    let path = dir.join(FILE);
    let lock_path = path.with_extension("json.lock");
    // Check the merged size before creating anything. Another process can
    // write in the meantime, so always merge again under the file lock.
    merged_store(&dir, &verified, envelopes)?;
    fs::create_dir_all(&dir)?;
    custody::ensure_regular_auth_parent(&dir, path.parent().unwrap())?;
    let lock = custody::open_regular_lock_file(&lock_path, "revocations")?;
    let _lock = FileLock::exclusive(lock)?;
    custody::write_secret_json_atomic(&path, &merged_store(&dir, &verified, envelopes)?)
}

/// What one publisher takes of the list.
#[cfg(unix)]
#[derive(Default)]
struct Share {
    rows: usize,
    bytes: usize,
}

#[cfg(unix)]
fn shares(set: &RevocationSet) -> Result<BTreeMap<String, Share>> {
    let mut shares = BTreeMap::<String, Share>::new();
    for ((did, _), (_, envelope)) in set {
        let share = shares.entry(did.clone()).or_default();
        share.rows += 1;
        share.bytes += serde_json::to_vec_pretty(envelope)?.len();
    }
    Ok(shares)
}

#[cfg(unix)]
fn merged_store(
    dir: &Path,
    verified: &[RevocationPayload],
    envelopes: &[EnvelopeV1],
) -> Result<RevocationStore> {
    let mut set = read_store(dir)?;
    let before = shares(&set)?;
    for (p, envelope) in verified.iter().zip(envelopes) {
        let key = (p.publisher_did.clone(), p.revoked_cid.clone());
        let previous = set.get(&key).map_or(0, |(old, _)| old.sequence);
        if p.sequence > previous {
            set.insert(key, (p.clone(), envelope.clone()));
        }
    }
    ensure!(set.len() <= MAX_REVOCATIONS, "too many revocations");
    // The list is one for the whole Home. A publisher who adds to it leaves at
    // least as much room free as he takes himself, so whatever one of them
    // sends, the next one can still withdraw an app.
    let after = shares(&set)?;
    let taken = |at: fn(&Share) -> usize| after.values().map(at).sum::<usize>();
    let rows_free = MAX_REVOCATIONS.saturating_sub(taken(|share| share.rows));
    let bytes_free = MAX_STORE_BYTES.saturating_sub(taken(|share| share.bytes));
    for (did, share) in &after {
        let grows = |old: &Share| old.bytes < share.bytes || old.rows < share.rows;
        let grows = before.get(did).is_none_or(grows);
        ensure!(
            !grows || (share.rows <= rows_free && share.bytes <= bytes_free),
            "this publisher's share of the revocations is full"
        );
    }
    let store = RevocationStore {
        schema: REVOCATION_STORE_SCHEMA.into(),
        revocations: set.into_values().map(|(_, envelope)| envelope).collect(),
    };
    let size = serde_json::to_vec_pretty(&store)?.len();
    ensure!(size <= MAX_STORE_BYTES, "revocation store too large");
    Ok(store)
}

#[cfg(not(unix))]
pub fn record_revocations(_: &Path, _: &[EnvelopeV1]) -> Result<()> {
    anyhow::bail!("revocation storage unsupported")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::bundle_admission::tests::{did, key, CID_A, CID_B};
    use std::{os::unix::fs::symlink, process::Command};

    fn notice(seed: u8, cid: &str, sequence: u64, reason: &str) -> RevocationPayload {
        RevocationPayload {
            schema: REVOCATION_SCHEMA.into(),
            publisher_did: did(&key(seed).verifying_key()),
            revoked_cid: cid.into(),
            sequence,
            revoked_at: 1,
            reason: reason.into(),
        }
    }

    #[test]
    fn monotonic_writers_and_limits() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let path = dir.join(FILE);
        let sign = |cid, n, why| sign_revocation(&key(1), &notice(1, cid, n, why));
        std::thread::scope(|scope| {
            for cid in [CID_A, CID_B] {
                scope.spawn(move || {
                    record_revocations(dir, &[sign(cid, 2, "old").unwrap()]).unwrap()
                });
            }
        });
        let original = fs::read(&path)?;
        record_revocations(dir, &[sign(CID_A, 2, "conflict")?, sign(CID_A, 1, "late")?])?;
        assert!(fs::read(&path)? == original, "replaced a current notice");
        record_revocations(dir, &[sign(CID_A, 3, "new")?])?;
        let set = load_revocations(dir)?;
        assert_eq!(set.len(), 2);
        let id = (did(&key(1).verifying_key()), CID_A.into());
        assert_eq!(set[&id].0.reason, "new");
        let original = fs::read(&path)?;
        let many = (1..=255)
            .map(|i| sign_revocation(&key(i), &notice(i, CID_A, 3, &"é".repeat(128))))
            .collect::<Result<Vec<_>>>()?;
        assert!(record_revocations(dir, &many).is_err());
        let fresh = dir.join("new-home");
        assert!(record_revocations(&fresh, &many).is_err());
        assert!(!fresh.try_exists()?);
        assert!(record_revocations(dir, &vec![many[0].clone(); MAX_REVOCATIONS + 1]).is_err());
        assert_eq!(fs::read(path)?, original);
        Ok(())
    }

    /// Whatever one publisher sends, the next one can still withdraw an app.
    #[test]
    fn one_publisher_leaves_room_for_the_others() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let batch = |seed: u8, from: u16| -> Result<Vec<EnvelopeV1>> {
            (from..from + 64)
                .map(|n| {
                    let digest = [n.to_be_bytes(), [seed, 0]].concat().repeat(8);
                    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &digest)?;
                    let cid = cid::Cid::new_v1(0x55, hash).to_string();
                    sign_revocation(&key(seed), &notice(seed, &cid, 1, "Withdrawn"))
                })
                .collect()
        };
        let sent = (0..16)
            .take_while(|round| record_revocations(dir, &batch(1, round * 64).unwrap()).is_ok())
            .count();
        assert!((1..16).contains(&sent), "{sent}");
        let kept = load_revocations(dir)?.len();
        assert_eq!(kept, sent * 64);
        for seed in 2..5 {
            record_revocations(dir, &batch(seed, 0)?[..16])?;
        }
        assert_eq!(load_revocations(dir)?.len(), kept + 48);
        // What is on the list stays on it, and is no reason to refuse.
        record_revocations(dir, &batch(1, 0)?)?;
        assert_eq!(load_revocations(dir)?.len(), kept + 48);
        Ok(())
    }

    #[test]
    fn refused_batches_leave_home_untouched() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let fresh = temp.path().join("new-home");
        let existing = temp.path().join("existing");
        let valid = sign_revocation(&key(1), &notice(1, CID_A, 1, ""))?;
        let mut unsigned = valid.clone();
        unsigned.signatures.clear();
        let mut padded = valid.clone();
        padded
            .signatures
            .push(crate::signature_envelope::EnvelopeSignature {
                alg: "future".into(),
                kid: "other".into(),
                sig: "x".repeat(60 * 1024),
            });
        let wrong = sign_envelope(
            &key(2),
            &serde_json::to_vec(&notice(1, CID_A, 1, ""))?,
            REVOCATION_DOMAIN,
        )?;
        let mut forged = valid.clone();
        forged.signatures = sign_revocation(&key(2), &notice(2, CID_B, 1, ""))?.signatures;
        record_revocations(
            &existing,
            &[sign_revocation(&key(1), &notice(1, CID_B, 1, ""))?],
        )?;
        let original = fs::read(existing.join(FILE))?;
        for batch in [
            vec![valid.clone(), unsigned],
            vec![valid.clone(), serde_json::from_slice(&wrong)?],
            vec![valid.clone(), forged],
            vec![padded],
            vec![valid; MAX_REVOCATIONS + 1],
        ] {
            assert!(record_revocations(&fresh, &batch).is_err());
            assert!(!fresh.try_exists()?);
            assert!(record_revocations(&existing, &batch).is_err());
            assert_eq!(fs::read(existing.join(FILE))?, original);
        }
        Ok(())
    }

    #[test]
    fn revocation_requires_a_canonical_bundle_or_archive_cid() -> Result<()> {
        let hash =
            |code, size| cid::multihash::Multihash::<64>::wrap(code, &vec![1; size]).unwrap();
        let raw = cid::Cid::new_v1(0x55, hash(0x12, 32)).to_string();
        let sign = |cid: &str| sign_revocation(&key(1), &notice(1, cid, 1, ""));
        sign(&raw)?;
        let unixfs = cid::Cid::new_v0(hash(0x12, 32))?.to_string();
        let home = tempfile::tempdir()?;
        record_revocations(home.path(), &[sign(&unixfs)?])?;
        let set = load_revocations(home.path())?;
        assert!(set.contains_key(&(did(&key(1).verifying_key()), unixfs.clone())));
        for invalid in [
            raw.to_uppercase(),
            format!("/ipfs/{unixfs}"),
            cid::Cid::new_v1(0x71, hash(0x12, 32)).to_string(),
            cid::Cid::new_v1(0x55, hash(0x13, 32)).to_string(),
            cid::Cid::new_v1(0x55, hash(0x12, 31)).to_string(),
        ] {
            assert!(sign(&invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn only_signed_valid_payloads() -> Result<()> {
        let signer = key(1);
        for p in [
            notice(2, CID_A, 1, ""),
            notice(1, CID_A, 0, ""),
            notice(1, "bad", 1, ""),
            notice(1, CID_A, 1, "\n"),
            notice(1, CID_A, 1, &"é".repeat(129)),
        ] {
            assert!(sign_revocation(&signer, &p).is_err());
        }
        let payload = serde_json::to_vec(&notice(1, CID_A, 1, "ok"))?;
        let wrong = sign_envelope(&signer, &payload, "other")?;
        assert!(verify_revocation_envelope(&serde_json::from_slice(&wrong)?).is_err());
        Ok(())
    }

    #[test]
    fn invalid_store_is_neither_trusted_nor_replaced() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let path = dir.join(FILE);
        let refused = || {
            let read = load_revocations(dir);
            assert!(matches!(read, Err(BundleRefusal::Store(_))));
            assert!(record_revocations(dir, &[]).is_err());
        };
        let entry = sign_revocation(&key(1), &notice(1, CID_A, 1, "ok"))?;
        record_revocations(dir, std::slice::from_ref(&entry))?;
        let mut store: RevocationStore = serde_json::from_slice(&fs::read(&path)?)?;
        let mut padded = fs::read(&path)?;
        padded.resize(MAX_STORE_BYTES + 1, b' ');
        fs::write(&path, padded)?;
        refused();
        store.revocations.push(entry);
        fs::write(&path, serde_json::to_vec(&store)?)?;
        refused();
        store.revocations.pop();
        store.revocations[0].signatures[0].sig.clear();
        fs::write(&path, serde_json::to_vec(&store)?)?;
        refused();
        fs::remove_file(&path)?;
        symlink("missing", &path)?;
        refused();
        fs::remove_file(&path)?;
        assert!(Command::new("mkfifo").arg(&path).status()?.success());
        refused();
        let parent = path.parent().unwrap();
        fs::rename(parent, dir.join("old"))?;
        symlink(dir, parent)?;
        refused();
        Ok(())
    }
}
