//! The key keeper: the one process of a person's Home that has its keys.
//!
//! `elastos home --browser` starts it before anything else. Home runs the code of
//! every page and opens no key itself. It asks the keeper, over sockets that no
//! other process has, and the keeper answers a closed list of questions
//! ([`What`]). Each question names the person it is for ([`Person`]) and what it
//! is for; [`allowed`] says what may be signed for whom.
//!
//! What the keeper hands out instead of a key is a [`token`]: text that only the
//! same keeper can use, and only while the Home it belongs to is open.
//!
//! Neither side can hurt the other. The keeper answers a fixed number of
//! questions at a time, on lanes of their own, and takes in only as much as fits
//! ([`Room`]); a Home that asks without end waits for itself. When the keeper
//! ends, Home starts another one. A Home with a passphrase is locked then, as
//! after any other lock, and its pages go on.
//!
//! The commands that a person types (`elastos gateway`, `elastos serve`,
//! `elastos identity` and others) open the keys themselves, as before.

use elastos_identity::{KeyRef, Person};
use elastos_runtime::auth::{
    PrincipalRootProtectionV1, PrincipalRootRecoveryArchiveV1, RecoveryKitV1,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) mod allowed;
mod helpers;
mod home;
mod keep;
mod secrets;
pub(crate) mod token;
mod wire;

pub use helpers::{Helper, HelperStarts};
pub use home::permissions;
pub use home::{helper_of, start, stop, LocalApps, Program};
pub(crate) use home::{
    keeper_of_kit, keeper_of_pool_key, kept, signer_of_token, Keeper, KeptVault, WalletAnswer,
};
#[cfg(test)]
pub(crate) use keep::be_a_keeper_in_this_test_process;
pub(crate) use keep::keeping;
pub use keep::{be_the_keeper, run_if_keeper};

/// The hidden first argument of the keeper. It is no command: `main` looks for it
/// before it reads the command line or starts a thread.
pub const KEEPER: &str = "__key-keeper";

/// One question. Together with the bytes that travel beside it, it says who, what
/// for, and on what.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    person: Person,
    what: What,
}

/// What opens a Home beside its passphrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// The key store of this computer (`home_key_slot`).
    Store,
    /// The two halves of a Home that opens by itself (`home_opens_itself`).
    Halves,
}

/// The closed list. The bytes beside a question are named in its own line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum What {
    /// The public name of this Home.
    Name,
    /// The nickname that the owner gave this Home.
    Nickname,
    /// The secret behind the market's account marks.
    MarketSubject,
    /// A signature over the bytes, by the rules of [`allowed`].
    Sign {
        key: KeyRef,
        how: How,
    },
    /// The keys of one sealed stream or letter, which come back as bytes. The
    /// bytes beside the question are what the one-time keys in it share.
    Seal {
        key: KeyRef,
        how: Seals,
    },
    /// The stored sign-in keys: the bytes are sealed, and come back open.
    OpenSignIns,
    /// The bytes are the stored sign-in keys, and come back sealed.
    SealSignIns,

    /// Which key files this Home has, and whether it is open.
    KeyFiles {
        vault: Option<u64>,
    },
    /// The bytes are the passphrase. The keeper asks back before it changes a
    /// file, and Home answers whether the person still waits and may do this.
    Unlock {
        set: bool,
        protections: bool,
        had_passphrase: bool,
    },
    /// The same with a key that the keeper gets itself.
    UnlockBy {
        way: Way,
        protections: bool,
        had_passphrase: bool,
    },
    /// The key store that can open this Home beside the passphrase.
    KeyStore {
        step: KeyStoreStep,
    },
    /// The bytes are a [`NewPassphrase`]. The keeper asks back before it changes a
    /// file.
    ChangePassphrase,
    /// Makes the two halves with which this open Home opens by itself after a restart.
    MakeHalves,
    /// Makes them fit the passphrase of today.
    RenewHalves,
    /// Everybody may use this opened Home from now on.
    Publish {
        vault: u64,
    },
    /// Nobody will use this opened Home.
    Drop {
        vault: u64,
    },
    Lock,

    /// The key of a person's files, from the record that protects them.
    FilesKey {
        protection: Box<PrincipalRootProtectionV1>,
        vault: Option<u64>,
    },
    /// The bytes are one protected file, and come back open.
    /// `moving`: it is being put under protection or taken back.
    OpenFile {
        key: String,
        file: FileName,
        moving: bool,
    },
    /// The bytes are the content of one file, and come back protected.
    SealFile {
        key: String,
        file: FileName,
    },

    /// A Recovery Kit that a person brought. Its phrase stays here from now on.
    TakeKit {
        kit: Box<RecoveryKitV1>,
    },
    /// The key of a person's files, from their Recovery Kit.
    KitKey {
        kit: Box<RecoveryKitV1>,
    },
    /// A new Recovery Kit with a new key for this person's files.
    NewKit {
        principal_id: String,
        localhost_root: String,
        created_at: u64,
    },
    /// The stored copy of a Kit, for this Home only.
    StoreKit {
        kit: Box<RecoveryKitV1>,
    },
    StoredKit {
        archive: Box<PrincipalRootRecoveryArchiveV1>,
        vault: Option<u64>,
    },
    /// The person has just proved who they are and takes their Kit with them. The
    /// bytes are a [`HandedOver`]; the record comes back with its secrets in place,
    /// under the person's password when there is one.
    HandOver,
    /// The bytes are a [`BroughtBack`]. The secrets in it stay here.
    TakeBack,

    /// What this person's published keys are wrapped for, from the key of their
    /// files.
    CreatorKey {
        key: String,
        localhost_root: String,
    },
    /// The bytes are a published key, wrapped for this person. Does their key open
    /// it, and is it the one of this commitment?
    OpensCreatorWrap {
        key: String,
        localhost_root: String,
        commitment: [u8; 32],
    },
    /// The mark that ties such a wrap to what was published with it.
    CreatorWrapMark {
        key: String,
        localhost_root: String,
        mint_id: [u8; 32],
    },

    /// A key for the files of an agent of this person, wrapped under the
    /// person's own.
    AgentKey {
        owner: Box<PrincipalRootProtectionV1>,
        agent: Box<PrincipalRootProtectionV1>,
    },
    /// The key of an agent's files, from the wrap in its record.
    OpenAgentKey {
        owner: Box<PrincipalRootProtectionV1>,
        agent: Box<PrincipalRootProtectionV1>,
        nonce: Vec<u8>,
        wrapped: Vec<u8>,
    },
    /// A new signing key for a Profile or an agent.
    NewSeed {
        of: crate::auth::SeedOf,
    },

    /// The apps in this Runtime of Home may open files too. It gets its key from
    /// the keeper.
    OpenRuntime {
        coords: Box<crate::runtime_control::RuntimeCoords>,
    },

    /// The Wallet's key as the files hold it.
    WalletKey {
        from: WalletFrom,
    },
    /// The Wallet has taken this key, so its old file may go.
    WalletTook {
        key: String,
    },

    /// The key that signs what apps may do. It never leaves the keeper: the answer
    /// is its public half. Only the start of Home makes one where there is none.
    PermissionKey {
        make: bool,
    },
    /// The bytes are one permission, and its signature comes back.
    SignPermission,

    /// The key that signs the lists of the owner's custody pool.
    PoolKey {
        create: bool,
    },

    /// The key that signs the apps this Home offers.
    PublisherKey,

    /// A key for online AI, for the file or the field of this name: the bytes come back
    /// sealed, or open.
    SealAiKey {
        name: String,
    },
    OpenAiKey {
        name: String,
    },
    /// The key of the one Browser disk that has this salt, and its check value.
    DiskKey {
        salt: [u8; 32],
    },
    /// Puts a signing key that an older version left readable under the lock, or
    /// seals it again for the passphrase of today.
    SealKeyFile {
        of: KeyFile,
    },
    /// The bytes are what a command in a terminal asks about a signing key, and the
    /// answer comes back.
    SigningKeyForCommand,

    /// Local app files: move them to their own key, look at their marker, or make
    /// them ready for the helper that serves them.
    LocalApps {
        step: LocalAppsStep,
    },
    /// Start a helper that works with a key, on the lane that waits for it.
    Start {
        helper: Helper,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum How {
    Domain { domain: String },
    Envelope { domain: String },
    Statement,
    Carrier,
    RelayChallenge,
}

/// Which seal ([`elastos_identity::Sealing`]), by its public halves.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Seals {
    Call {
        other: [u8; 32],
        once: [u8; 32],
    },
    Answered {
        other: [u8; 32],
        once: [u8; 32],
        answer: [u8; 32],
    },
    Called {
        other: [u8; 32],
        once: [u8; 32],
        answer: [u8; 32],
    },
    Letter {
        purpose: String,
        once: [u8; 32],
    },
}

/// Which file, by the names inside its envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileName {
    pub(crate) principal_id: String,
    pub(crate) localhost_root: String,
    pub(crate) object_uri: String,
    pub(crate) data_key_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum WalletFrom {
    /// A Home without a passphrase.
    Existing,
    /// An open Home, or one that is being opened.
    Vault { vault: Option<u64> },
}

/// The files with a maker's signing keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyFile {
    Apps,
    Links,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LocalAppsStep {
    Prepare,
    OtherMarker,
    BringUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum KeyStoreStep {
    /// How it is. The store is asked nothing.
    State,
    /// The bytes are a passphrase. Is it the one of this Home?
    Check,
    /// The bytes are the passphrase. The keeper asks back before it changes
    /// something.
    TurnOn,
    TurnOff,
    /// The passphrase has just opened this Home, or has just changed.
    Renew,
}

/// Which key files a Home has. No answer carries a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyFiles {
    /// None yet.
    None,
    /// The key as an older version wrote it. The Home works with it.
    Plain,
    /// Under the passphrase, and nobody has opened it.
    Locked,
    /// Under the passphrase, and open.
    Open,
}

/// What an answer says. Its bytes travel beside it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Done,
    Name(String),
    Nickname(Option<String>),
    KeyFiles(KeyFiles),
    KeyStore(crate::home_key_slot::State),
    /// The other end of a seal has a key that agrees with nobody.
    NoSeal,
    /// The key store still has an entry that opens nothing any more.
    LeftBehind(bool),
    Vault(u64),
    /// A token, and the public name of the key behind it.
    Key {
        token: String,
        name: String,
    },
    Kit(Box<RecoveryKitV1>),
    Stored(Box<PrincipalRootRecoveryArchiveV1>),
    Wrapped {
        nonce: Vec<u8>,
        wrapped: String,
        token: String,
        name: String,
    },
    Wallet {
        token: Option<String>,
        pending: bool,
    },
    Local {
        yes: bool,
        refusal: Option<String>,
    },
    /// Whether the key opens it.
    Opens(bool),
    /// The public half is in the bytes. Whether the key was made just now.
    Permission {
        made: bool,
    },
    /// Not an answer yet: does the person still wait?
    StillWanted,
    /// Not an answer yet: may this person do it?
    Allowed,
    Refused(wire::Refusal),
}

/// The passphrase that the owner gives this Home, and the one it has. Without that
/// one Home has checked the owner in another way.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPassphrase {
    current: Option<String>,
    next: String,
}

impl Drop for NewPassphrase {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.current.zeroize();
        self.next.zeroize();
    }
}

/// What a person takes with them, and the password that they put on it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HandedOver {
    record: serde_json::Value,
    password: Option<String>,
}

/// What a person brought back: the open record, or the one under their password.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BroughtBack {
    pub(crate) bundle: Option<serde_json::Value>,
    pub(crate) package: Option<serde_json::Value>,
    pub(crate) password: Option<String>,
}

/// The record that a person brought back, and the digest of what they brought.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Opened {
    pub(crate) bundle: elastos_wallet_contract::WipingJson,
    pub(crate) sha256: String,
}

/// The first word that Home sends: which Home this is.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    data_dir: PathBuf,
}

#[cfg(test)]
pub(crate) mod tests;
