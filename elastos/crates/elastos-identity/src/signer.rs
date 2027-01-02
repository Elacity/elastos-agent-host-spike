//! Who signs for a Home, and where the key is.
//!
//! A command that a person types opens `identity/device.key` itself. The
//! process that serves a person's Home does not: another process keeps the key
//! and signs what this one asks for. A [`DidSigner`] hides which of the two it
//! is, and every signature it gives names the person it is for and what is
//! signed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Whom an effect is for: a person by principal id or by Profile, or Home itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Person {
    Home,
    Named(String),
}

impl Person {
    /// The person whom a record names, or Home when it names nobody. An empty
    /// name is nobody's: Home's own changes to its list of agents carry one.
    pub fn named(principal_id: Option<&str>) -> Self {
        let named = principal_id.filter(|id| !id.is_empty());
        named.map_or(Self::Home, |id| Self::Named(id.to_string()))
    }
}

/// Which key signs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyRef {
    /// The key of this Home, behind its public name.
    Home,
    /// A key of a person. The text means something only to the holder.
    Kept(String),
}

/// What a signature covers. Each kind says for itself what it is, so nobody can
/// pass one off as another.
#[derive(Debug, Clone, Copy)]
pub enum Signable<'a> {
    /// SHA-256 of the domain, one zero byte, and the payload.
    Domain { domain: &'a str, payload: &'a [u8] },
    /// The payload of a versioned envelope: see [`envelope_digest`].
    Envelope { domain: &'a str, payload: &'a [u8] },
    /// Canonical bytes, which begin with their own domain and a zero byte.
    Statement(&'a [u8]),
    /// Another peer's handshake, a relay's key material or an address record.
    Carrier(&'a [u8]),
    /// A relay's challenge. The holder derives the bytes to sign.
    RelayChallenge(&'a [u8; 16]),
}

/// SHA-256("elastos.sig.v1" || NUL || domain || NUL || u32be(len) || bytes).
pub fn envelope_digest(domain: &str, payload: &[u8]) -> anyhow::Result<[u8; 32]> {
    anyhow::ensure!(
        !domain.is_empty() && domain.len() <= 64 && domain.is_ascii() && !domain.contains('\0'),
        "invalid signature domain"
    );
    let length = u32::try_from(payload.len())?;
    let mut hash = Sha256::new();
    hash.update(b"elastos.sig.v1\0");
    hash.update(domain.as_bytes());
    hash.update([0]);
    hash.update(length.to_be_bytes());
    hash.update(payload);
    Ok(hash.finalize().into())
}

impl Signable<'_> {
    /// Signs with a key that is here. A relay's challenge needs the relay's own
    /// derivation, so its caller passes the derived bytes as [`Self::Carrier`].
    pub fn sign_with(&self, key: &SigningKey) -> anyhow::Result<[u8; 64]> {
        let signature = match self {
            Self::Domain { domain, payload } => {
                let mut hash = Sha256::new();
                hash.update(domain.as_bytes());
                hash.update([0]);
                hash.update(payload);
                key.sign(&hash.finalize())
            }
            Self::Envelope { domain, payload } => key.sign(&envelope_digest(domain, payload)?),
            Self::Statement(bytes) | Self::Carrier(bytes) => key.sign(bytes),
            Self::RelayChallenge(_) => anyhow::bail!("a relay's challenge is not signed as it is"),
        };
        Ok(signature.to_bytes())
    }
}

/// One seal between two keys, as the end that asks for it sees it. The holder
/// answers with the keys of that one stream or letter, 32 bytes each, and never
/// with what they were made from: two Homes share the same secret every time.
#[derive(Debug, Clone, Copy)]
pub enum Sealing<'a> {
    /// This Home calls `other`: the key of what the caller says.
    Call {
        other: &'a [u8; 32],
        /// The public half of the caller's key for this stream alone.
        once: &'a [u8; 32],
        /// What that key and `other` share.
        shared: &'a [u8; 32],
    },
    /// `other` answered that call: the key of what the answerer says.
    Answered {
        other: &'a [u8; 32],
        once: &'a [u8; 32],
        shared: &'a [u8; 32],
        /// The public half of the answerer's key for this stream alone.
        answer: &'a [u8; 32],
        /// What the two keys for this stream share.
        both: &'a [u8; 32],
    },
    /// `other` calls this Home: the keys of what the caller and the answerer say.
    Called {
        other: &'a [u8; 32],
        once: &'a [u8; 32],
        answer: &'a [u8; 32],
        both: &'a [u8; 32],
    },
    /// A letter for the person of this key: the keys of its words and its answer.
    Letter {
        purpose: &'a str,
        once: &'a [u8; 32],
    },
}

/// The process that keeps the keys of a Home, as the one that serves it sees it.
pub trait KeyHolder: Send + Sync {
    /// The public name of this Home.
    fn did(&self) -> anyhow::Result<String>;
    fn sign(&self, who: &Person, key: &KeyRef, what: Signable<'_>) -> anyhow::Result<[u8; 64]>;
    /// The keys of one seal, in the order that [`Sealing`] names them. `None`: the
    /// other end's key can agree with nobody. An error says nothing about the seal.
    fn seal_keys(
        &self,
        who: &Person,
        key: &KeyRef,
        what: Sealing<'_>,
    ) -> anyhow::Result<Option<Zeroizing<Vec<u8>>>>;
    /// Opens the stored sign-in keys, which are encrypted under the Home's key.
    fn open_credentials(&self, sealed: &[u8]) -> anyhow::Result<Zeroizing<Vec<u8>>>;
    fn seal_credentials(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>>;
    fn nickname(&self) -> anyhow::Result<Option<String>>;
    /// The secret that hides from a page which account the market asked about.
    fn market_subject_key(&self) -> anyhow::Result<[u8; 32]>;
}

/// The secret that hides from a page which account the market asked about. It is
/// derived from the Home's key, and nothing leads back from it.
pub fn market_subject_key(key: &SigningKey) -> anyhow::Result<[u8; 32]> {
    let secret = Zeroizing::new(key.to_bytes());
    let mut derived = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(None, secret.as_slice())
        .expand(b"elastos.marketplace.access-subject-key/v1", &mut derived)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(derived)
}

type Holders = Vec<(PathBuf, Arc<dyn KeyHolder>)>;
static HOLDERS: OnceLock<RwLock<Holders>> = OnceLock::new();
static WITHOUT_KEYS: AtomicBool = AtomicBool::new(false);
const NO_KEYS_HERE: &str = "this process does not open the key of a Home";

/// From now on this process opens no key of any Home. There is no way back.
pub fn hold_no_keys() {
    WITHOUT_KEYS.store(true, Ordering::SeqCst);
}

/// `holder` keeps the keys of the Home in this folder. `None` ends that.
pub fn set_key_holder(data_dir: &Path, holder: Option<Arc<dyn KeyHolder>>) {
    let folder = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    let mut holders = HOLDERS
        .get_or_init(RwLock::default)
        .write()
        .unwrap_or_else(|error| error.into_inner());
    holders.retain(|(known, _)| *known != folder);
    if let Some(holder) = holder {
        holders.push((folder, holder));
    }
}

/// Who keeps the keys of the Home in this folder, when this process does not.
pub fn key_holder(data_dir: &Path) -> Option<Arc<dyn KeyHolder>> {
    let holders = HOLDERS
        .get()?
        .read()
        .unwrap_or_else(|error| error.into_inner());
    let find = |folder: &Path| {
        holders
            .iter()
            .find(|(known, _)| known == folder)
            .map(|(_, holder)| Arc::clone(holder))
    };
    if holders.is_empty() {
        return None;
    }
    find(data_dir).or_else(|| find(&data_dir.canonicalize().ok()?))
}

/// Every reader of a key file asks this first.
pub fn may_open_keys(data_dir: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        !WITHOUT_KEYS.load(Ordering::SeqCst) && key_holder(data_dir).is_none(),
        NO_KEYS_HERE
    );
    Ok(())
}

#[derive(Clone)]
enum Key {
    Here(SigningKey),
    Kept(Arc<dyn KeyHolder>, KeyRef),
}

/// Signs under one public name, for one person.
#[derive(Clone)]
pub struct DidSigner {
    did: String,
    public: VerifyingKey,
    who: Person,
    key: Key,
}

impl std::fmt::Debug for DidSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DidSigner")
            .field("did", &self.did)
            .field("who", &self.who)
            .finish_non_exhaustive()
    }
}

impl From<SigningKey> for DidSigner {
    fn from(key: SigningKey) -> Self {
        Self {
            did: crate::encode_signing_key_did(&key),
            public: key.verifying_key(),
            who: Person::Home,
            key: Key::Here(key),
        }
    }
}

impl From<&SigningKey> for DidSigner {
    fn from(key: &SigningKey) -> Self {
        Self::from(key.clone())
    }
}

impl DidSigner {
    /// A key that `holder` keeps, behind the public name `did`.
    pub fn kept(did: String, key: KeyRef, holder: Arc<dyn KeyHolder>) -> anyhow::Result<Self> {
        Ok(Self {
            public: crate::decode_did_key(&did)?,
            did,
            who: Person::Home,
            key: Key::Kept(holder, key),
        })
    }

    /// The same key. What it signs from here on is for this person.
    pub fn for_person(&self, principal_id: &str) -> Self {
        self.for_whom(Person::Named(principal_id.to_string()))
    }

    pub fn for_whom(&self, who: Person) -> Self {
        Self {
            who,
            ..self.clone()
        }
    }

    pub fn did(&self) -> &str {
        &self.did
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.public
    }

    /// The key, when this process holds it. Only what cannot take a signer asks.
    pub fn key_here(&self) -> Option<&SigningKey> {
        match &self.key {
            Key::Here(key) => Some(key),
            Key::Kept(..) => None,
        }
    }

    pub fn holder(&self) -> Option<(&Arc<dyn KeyHolder>, &KeyRef)> {
        match &self.key {
            Key::Here(_) => None,
            Key::Kept(holder, key) => Some((holder, key)),
        }
    }

    pub fn sign(&self, what: Signable<'_>) -> anyhow::Result<[u8; 64]> {
        match &self.key {
            Key::Here(key) => what.sign_with(key),
            Key::Kept(holder, key) => holder.sign(&self.who, key, what),
        }
    }

    /// Canonical bytes that begin with their own domain.
    pub fn sign_statement(&self, bytes: &[u8]) -> anyhow::Result<[u8; 64]> {
        self.sign(Signable::Statement(bytes))
    }
}

fn from_holder(data_dir: &Path) -> anyhow::Result<Option<DidSigner>> {
    key_holder(data_dir)
        .map(|holder| DidSigner::kept(holder.did()?, KeyRef::Home, holder))
        .transpose()
}

/// Signs as this Home. A new Home gets its key here.
pub fn runtime_signer(data_dir: &Path) -> anyhow::Result<DidSigner> {
    if let Some(signer) = from_holder(data_dir)? {
        return Ok(signer);
    }
    signer_named(crate::load_or_create_did(data_dir)?)
}

/// Signs as this Home, which must have its key already.
pub fn existing_runtime_signer(data_dir: &Path) -> anyhow::Result<DidSigner> {
    if let Some(signer) = from_holder(data_dir)? {
        return Ok(signer);
    }
    signer_named(crate::load_existing_did(data_dir)?)
}

/// Like [`existing_runtime_signer`]. Inside the object helper the public name is
/// Home's, and what it signs verifies nowhere.
pub fn authority_signer(data_dir: &Path) -> anyhow::Result<DidSigner> {
    if let Some(signer) = from_holder(data_dir)? {
        return Ok(signer);
    }
    signer_named(crate::load_authority_did(data_dir)?)
}

fn signer_named((key, did): (SigningKey, String)) -> anyhow::Result<DidSigner> {
    let mut signer = DidSigner::from(key);
    signer.did = did;
    Ok(signer)
}

/// The public name of this Home. A new Home gets its key here.
pub fn runtime_did(data_dir: &Path) -> anyhow::Result<String> {
    match key_holder(data_dir) {
        Some(holder) => holder.did(),
        None => Ok(crate::load_or_create_did(data_dir)?.1),
    }
}

/// The public name of a Home that has its key already.
pub fn existing_runtime_did(data_dir: &Path) -> anyhow::Result<String> {
    match key_holder(data_dir) {
        Some(holder) => holder.did(),
        None => Ok(crate::load_existing_did(data_dir)?.1),
    }
}

/// The public name that authority checks go by, also inside the object helper.
pub fn authority_did(data_dir: &Path) -> anyhow::Result<String> {
    match key_holder(data_dir) {
        Some(holder) => holder.did(),
        None => Ok(crate::load_authority_did(data_dir)?.1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Holder(SigningKey);

    impl KeyHolder for Holder {
        fn did(&self) -> anyhow::Result<String> {
            Ok(crate::encode_signing_key_did(&self.0))
        }
        fn sign(&self, who: &Person, _: &KeyRef, what: Signable<'_>) -> anyhow::Result<[u8; 64]> {
            anyhow::ensure!(*who == Person::Named("person:local:ada".into()));
            what.sign_with(&self.0)
        }
        fn seal_keys(
            &self,
            _: &Person,
            _: &KeyRef,
            _: Sealing<'_>,
        ) -> anyhow::Result<Option<Zeroizing<Vec<u8>>>> {
            anyhow::bail!("this holder only signs")
        }
        fn open_credentials(&self, sealed: &[u8]) -> anyhow::Result<Zeroizing<Vec<u8>>> {
            Ok(Zeroizing::new(sealed.iter().rev().copied().collect()))
        }
        fn seal_credentials(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>> {
            Ok(plain.iter().rev().copied().collect())
        }
        fn nickname(&self) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn market_subject_key(&self) -> anyhow::Result<[u8; 32]> {
            market_subject_key(&self.0)
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_home_with_a_key_holder_opens_no_key_here() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        crate::load_or_create_did(home.path()).unwrap();
        let here = runtime_signer(home.path()).unwrap();
        assert!(here.key_here().is_some());
        let key = SigningKey::from_bytes(&[3; 32]);
        set_key_holder(home.path(), Some(Arc::new(Holder(key.clone()))));

        // The folder counts, however it is written.
        let beside = home
            .path()
            .join("../")
            .join(home.path().file_name().unwrap());
        for folder in [home.path(), beside.as_path()] {
            let did = crate::encode_signing_key_did(&key);
            assert_eq!(runtime_did(folder).unwrap(), did);
            assert_eq!(existing_runtime_did(folder).unwrap(), did);
            assert_eq!(authority_did(folder).unwrap(), did);
            for refused in [
                crate::load_or_create_did(folder).map(drop),
                crate::load_existing_did(folder).map(drop),
                crate::load_authority_did(folder).map(drop),
                crate::load_or_create_device_key(folder).map(drop),
                crate::load_existing_device_key(folder).map(drop),
                crate::save_nickname(folder, "ada"),
            ] {
                assert_eq!(refused.unwrap_err().to_string(), NO_KEYS_HERE);
            }
        }
        let kept = runtime_signer(home.path()).unwrap();
        assert!(kept.key_here().is_none());
        let what = Signable::Domain {
            domain: "a.b",
            payload: b"c",
        };
        assert!(kept.sign(what).is_err(), "the holder hears whom it is for");
        assert_eq!(
            kept.for_person("person:local:ada").sign(what).unwrap(),
            DidSigner::from(&key).sign(what).unwrap()
        );
        // Another Home of this process is as before.
        assert!(crate::load_or_create_did(other.path()).is_ok());
        set_key_holder(home.path(), None);
        assert_eq!(runtime_did(home.path()).unwrap(), here.did());
    }

    #[test]
    fn every_kind_of_signature_is_its_own() {
        let signer = DidSigner::from(SigningKey::from_bytes(&[5; 32]));
        let (domain, payload) = ("a.b", b"c".as_slice());
        let kinds = [
            Signable::Domain { domain, payload },
            Signable::Envelope { domain, payload },
            Signable::Statement(b"a.b\0c"),
        ];
        let mut seen: Vec<[u8; 64]> = Vec::new();
        for kind in kinds {
            let signature = signer.sign(kind).unwrap();
            assert!(!seen.contains(&signature));
            seen.push(signature);
        }
        assert!(signer.sign(Signable::RelayChallenge(&[0; 16])).is_err());
    }
}
