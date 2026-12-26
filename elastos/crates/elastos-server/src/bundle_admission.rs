//! Admitting a capsule bundle that is named by the CID of its files.
//!
//! A bundle's name is the CID that `elastos-bundle-identity` computes from
//! its folder. A publisher's signature over that name lives in a file beside
//! the bundle, never inside it. This module holds the checks that signature
//! must pass, the limits under which a bundle and the bundles it pins are
//! walked, which manifests a start by CID takes, and the fixed codes a
//! refusal is reported by. It starts nothing: `Runtime::run_by_bundle` calls
//! these checks in order, for the bundle it was asked for and then for every
//! bundle that one pins.

use crate::bundle_revocation::{load_revocations, RevocationSet};
pub use crate::bundle_revocation::{record_revocations, sign_revocation, RevocationPayload};
use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::LazyLock;

use ed25519_dalek::{Signature, VerifyingKey};

use elastos_bundle_identity::{
    checked_bundle_within_reported, Budget, CheckedBundle, LabCid, Refusal, WalkReport,
    MANIFEST_FILE,
};
use elastos_common::{
    localhost, CapsuleExecution, CapsuleManifest, CapsuleRole, CapsuleRuntimeAbi, CapsuleType,
    ManifestAsk, PinnedManifest, PinnedManifestError, ProviderAuthority, RequirementKind,
    ELASTOS_BUS_V1_CONTRACT, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_compute::providers::ModuleBundle;
use elastos_runtime::signature::SignatureVerifier;
use serde::de::Error as _;
use serde::Deserialize;

// The lab's own refusals (its test signatures, records and platform variants)
// are compiled into `elastos-bundle-identity` only under its `lab` feature.
// Cargo can turn a feature on for a whole build without anyone asking for it
// here, so this crate refuses to build if that has happened.
const _: () = assert!(
    !elastos_bundle_identity::LAB_REFUSALS,
    "elastos-server must not be built with elastos-bundle-identity's `lab` feature"
);

/// Domain of a bundle signature: it is made over the CID text under this.
pub const BUNDLE_SIGNATURE_DOMAIN: &str = "elastos.capsule.bundle.v1";

/// `schema` of the signature file beside a bundle.
pub const BUNDLE_SIGNATURE_SCHEMA: &str = "elastos.capsule.bundle-signature/v1";

/// What the Runtime tells the person about an approved publisher.
pub const TRUST_INPUT_LINE: &str = "Trust follows the fingerprint you approved.";

/// The most a walk of a bundle may take in, at staging and at every start.
///
/// - Depth 16: the deepest bundle in the tree today is two parts
///   (`images/01.png`); 16 leaves room and keeps the encoder's recursion to
///   16 frames.
/// - 1,024 bytes of path: the smaller of the whole-path limits of the two
///   systems the Runtime runs on, so no bundle that either can hold has a
///   longer one. It is a bound, not a promise: the store's own folder comes
///   before a bundle's path, so a path near the limit can still be too long
///   to write there, and that bundle is then not staged.
/// - 16,384 entries and 64 MiB of file bytes. The walk holds every file byte
///   it reads, and that is its largest holding, so 64 MiB bounds that part.
///   It is not a bound on all the memory a walk takes: the entries' paths
///   and the folder listings come on top (bounded by the entry and path
///   limits: 16,384 paths of at most 1,024 bytes), and so do the blocks the
///   encoder builds to name the files, which grow with the same entries.
pub const BUNDLE_WALK_BUDGET: Budget = Budget::RELEASE;

const _: () = assert!(
    BUNDLE_WALK_BUDGET.max_total_bytes
        <= elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES
);
/// The most bundles one start by CID takes in: the one asked for and every
/// bundle pinned below it, each counted once however many pins reach it.
pub const CLOSURE_MAX_MEMBERS: usize = 16;

/// How far below the bundle asked for a pin may reach. That bundle is at
/// depth 1 and the bundles it pins at depth 2.
pub const CLOSURE_MAX_DEPTH: usize = 4;

/// Why a part of an app is refused. The app's signed module record pins the
/// name and the SHA-256 of each part it may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartRefusal {
    Changed,
    Missing,
    NotPinned,
    OtherSigner,
    /// The part's own record is damaged or belongs to other bytes.
    BadRecord,
    /// The app started without a publisher this Home accepts.
    Unsigned,
    BadFile,
    TooLarge,
}

/// Why a bundle was not admitted. Each has one fixed code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleRefusal {
    /// There is no signature file beside the bundle.
    Unsigned,
    /// The Home trusts no key and no approved publisher, so no signature
    /// can be accepted.
    TrustSetEmpty,
    /// The signature file is not the one shape it may have.
    SignatureUnparsed(String),
    /// The signature file is for another bundle.
    SignatureNamesAnotherCid { file: String, computed: String },
    /// The signer is not a canonical key, or the signature does not verify,
    /// or the key that verified it is not trusted. One refusal for all
    /// three, with no detail, so that the answer does not say which.
    SignatureNotAccepted,
    /// The publisher withdrew this bundle.
    Revoked { cid: String, reason: String },
    /// The walk of the bundle's folder refused it.
    Walk { code: &'static str, detail: String },
    /// The walk stopped because the files' total bytes passed the budget.
    /// Other limits stay [`BundleRefusal::Walk`]. A sized archive may then be
    /// checked from the archive, and its record bundle CID must equal the
    /// archive CID. The marker files are still checked exactly.
    WalkOverTotalBytes { detail: String },
    /// The store's slot for this CID holds something that is not this bundle.
    SlotDiffers { cid: String, found: String },
    /// The store could not be read or written.
    Store(String),
    /// Home is being updated, and until that ends nothing is stored.
    HomeIsUpdating,
    /// The text given as a bundle's CID is not one.
    CidFormInvalid(String),
    /// The store has no slot for this CID. A start by CID fetches nothing.
    Missing(String),
    /// The slot's files do not recompute to the CID that was asked for.
    CidMismatch { asked: String, computed: String },
    /// The bundle's manifest has a key a start by CID does not take.
    ManifestFieldRefused(String),
    /// The Runtime's manifest type refuses the bundle's manifest, or its
    /// entrypoint is not one of the bundle's files.
    ManifestInvalid(String),
    /// The bundle is not an app component of the one contract this start runs.
    NotAComponent(String),
    /// The admitted component could not be compiled or started, or it ended
    /// in an error. Everything before this passed.
    StartFailed(String),
    /// Home could not try the app before its install: it had no time, no room
    /// or no program for that. It says nothing about the app.
    NotTried(String),
    /// The admitted resident name belongs to a first-party or installed component.
    ResidentNameReserved,
    /// This app is installed, and another of its versions is the active one.
    NotActiveVersion,
    /// A requirement's name has a character outside letters, digits, `.`,
    /// `_` and `-`, or is `.` or `..`.
    RequirementNameInvalid(String),
    /// A requirement carries no pin. A start by CID takes a manifest's
    /// requirements only when each names its bundle by CID.
    RequirementUnpinned(String),
    /// The bundle staged under a pin is called something else than the
    /// requirement that pins it. The text is the name the bundle carries.
    RequirementMismatch(String),
    /// The very same files are installed as another publisher's app.
    InstalledFromAnotherPublisher,
    /// The stored files of an app carry another publisher's signature. The text
    /// is the key of the publisher the app is from.
    PublisherChanged(String),
    /// Installing runs the app once, and a paid app runs only for a holder.
    PaidAppNotInstallable,
    /// An installed app has no storage that ends with a visit.
    ClosedToVisitors,
    /// An ask covers a whole scheme. The text is the ask's resource.
    AskTooWide(String),
    /// An app asks for the saved data of another app. The text is the ask.
    AsksForAnotherAppsData(String),
    /// A content manifest holds a field that passive content does not. The
    /// text is the field's key.
    ContentNotPassive(String),
    /// Content pins something other than exactly one bundle, its viewer.
    /// The number is how many it pins.
    ContentRequiresInvalid(usize),
    /// A content's viewer pins something other than exactly one bundle, or
    /// the one it pins is not a program. The text says which.
    ViewerCoreInvalid(String),
    /// A bundle of a kind this start knows sits where that kind may not.
    /// The text names the kind and the place.
    MemberKindRefused(String),
    /// The listing of a content's files would be longer than a launch
    /// serves. The number is its length in bytes.
    ContentListingTooLong(usize),
    /// The module record names other bytes than the unsigned entrypoint.
    RecordHashMismatch,
    /// The module creator differs from the bundle signer.
    RecordCreatorMismatch,
    /// A Carrier bundle has no `record.json`.
    RecordMissing,
    /// The module record failed verification.
    RecordUnparsed(String),
    /// A part of the app, a file `modules/<name>.wasm`, is refused by name.
    Part { name: String, why: PartRefusal },
    /// A pin sits deeper than [`CLOSURE_MAX_DEPTH`].
    ClosureTooDeep,
    /// A pin reaches one bundle more than [`CLOSURE_MAX_MEMBERS`].
    ClosureTooMany,
    /// A pinned bundle was refused: the name of the requirement that pins
    /// it, and the refusal, which keeps its own code.
    Requirement {
        name: String,
        refusal: Box<BundleRefusal>,
    },
    /// The holder does not pass the paid-item check. The text is the denial.
    AccessDenied(String),
    /// The paid-item check could not run. The text is the denial.
    AccessUnavailable(String),
}

impl BundleRefusal {
    /// What the owner can do, in one place for Home's window, for Inbox and for
    /// the terminal. `None` where only the code is known.
    pub(crate) fn advice(&self) -> Option<String> {
        match self {
            BundleRefusal::Requirement { refusal, .. } => refusal.advice(),
            BundleRefusal::MemberKindRefused(why) if why.starts_with(kind_word(BundleKind::Provider)) => Some(crate::app_install::NEEDS_HELPER.into()),
            BundleRefusal::InstalledFromAnotherPublisher => Some("These files are installed from another publisher. Remove that app first. Its saved data stays.".into()),
            // Removing the app would not help: the other publisher's app has a
            // folder of its own, and there the saved data looks lost.
            BundleRefusal::PublisherChanged(key) => Some(format!("The files of this app now carry another publisher's signature. Get the app again from the publisher with the key {key}. Your saved data is still there.")),
            BundleRefusal::PaidAppNotInstallable => Some("Home cannot install a paid app yet.".into()),
            BundleRefusal::AccessDenied(_) => Some("You need the pass for this app. Add the wallet that holds it to Home, then install the app.".into()),
            BundleRefusal::AccessUnavailable(why) => Some(match crate::access_gate::AccessDenial::from_text(why).code() {
                "access_not_supported" => "This Home cannot check the pass for this app. The app was not installed.",
                "access_web" => "Home may not ask for your pass yet. The app was not installed. An owner can allow it in System > Models > Web access.",
                _ => "Home could not check your pass right now. The app was not installed. Try again.",
            }.into()),
            BundleRefusal::ClosedToVisitors => Some("Visitors cannot open installed apps on this Home.".into()),
            BundleRefusal::HomeIsUpdating => Some("Home is being updated. Install the app afterwards.".into()),
            BundleRefusal::NotTried(_) => Some("Home could not check this app now. It was not installed. Try again.".into()),
            _ => None,
        }
    }

    /// The fixed code of this refusal.
    pub fn code(&self) -> &'static str {
        match self {
            BundleRefusal::Unsigned => "bundle_unsigned",
            BundleRefusal::TrustSetEmpty => "bundle_trust_set_empty",
            BundleRefusal::SignatureUnparsed(_) => "bundle_signature_unparsed",
            BundleRefusal::SignatureNamesAnotherCid { .. } => "bundle_signature_names_another_cid",
            BundleRefusal::SignatureNotAccepted => "bundle_signature_not_accepted",
            BundleRefusal::Walk { code, .. } => code,
            BundleRefusal::WalkOverTotalBytes { .. } => "bundle_walk_over_budget",
            BundleRefusal::SlotDiffers { .. } => "bundle_slot_differs",
            BundleRefusal::Revoked { .. } => "bundle_revoked",
            BundleRefusal::Store(_) => "bundle_store_io",
            BundleRefusal::HomeIsUpdating => "bundle_home_is_updating",
            BundleRefusal::CidFormInvalid(_) => "bundle_cid_form_invalid",
            BundleRefusal::Missing(_) => "bundle_missing",
            BundleRefusal::CidMismatch { .. } => "bundle_cid_mismatch",
            BundleRefusal::ManifestFieldRefused(_) => "bundle_manifest_field_refused",
            BundleRefusal::ManifestInvalid(_) => "bundle_manifest_invalid",
            BundleRefusal::NotAComponent(_) => "bundle_not_a_component",
            BundleRefusal::StartFailed(_) => "bundle_start_failed",
            BundleRefusal::NotTried(_) => "bundle_not_tried",
            BundleRefusal::ResidentNameReserved => "resident_name_reserved",
            BundleRefusal::NotActiveVersion => "bundle_not_active_version",
            BundleRefusal::RequirementNameInvalid(_) => "bundle_requirement_name_invalid",
            BundleRefusal::RequirementUnpinned(_) => "bundle_requirement_unpinned",
            BundleRefusal::RequirementMismatch(_) => "bundle_requirement_mismatch",
            BundleRefusal::AskTooWide(_) => "bundle_ask_too_wide",
            BundleRefusal::AsksForAnotherAppsData(_) => "bundle_asks_for_another_apps_data",
            BundleRefusal::InstalledFromAnotherPublisher => {
                "bundle_installed_from_another_publisher"
            }
            BundleRefusal::PublisherChanged(_) => "bundle_publisher_changed",
            BundleRefusal::PaidAppNotInstallable => "bundle_paid_app_not_installable",
            BundleRefusal::ClosedToVisitors => "bundle_closed_to_visitors",
            BundleRefusal::ContentNotPassive(_) => "bundle_content_not_passive",
            BundleRefusal::ContentRequiresInvalid(_) => "bundle_content_requires_invalid",
            BundleRefusal::ViewerCoreInvalid(_) => "bundle_viewer_core_invalid",
            BundleRefusal::MemberKindRefused(_) => "bundle_member_kind_refused",
            BundleRefusal::ContentListingTooLong(_) => "bundle_content_listing_too_long",
            BundleRefusal::RecordHashMismatch => "bundle_record_hash_mismatch",
            BundleRefusal::RecordCreatorMismatch => "bundle_record_creator_mismatch",
            BundleRefusal::RecordMissing => "bundle_record_missing",
            BundleRefusal::RecordUnparsed(_) => "bundle_record_unparsed",
            BundleRefusal::Part { why, .. } => match why {
                PartRefusal::Changed => "bundle_part_changed",
                PartRefusal::Missing => "bundle_part_missing",
                PartRefusal::NotPinned => "bundle_part_not_pinned",
                PartRefusal::OtherSigner => "bundle_part_other_signer",
                PartRefusal::BadRecord => "bundle_part_bad_record",
                PartRefusal::Unsigned => "bundle_part_unsigned",
                PartRefusal::BadFile => "bundle_part_bad_file",
                PartRefusal::TooLarge => "bundle_part_too_large",
            },
            BundleRefusal::ClosureTooDeep => "bundle_closure_too_deep",
            BundleRefusal::ClosureTooMany => "bundle_closure_too_many",
            BundleRefusal::Requirement { refusal, .. } => refusal.code(),
            BundleRefusal::AccessDenied(_) => "access_denied",
            BundleRefusal::AccessUnavailable(_) => "access_unavailable",
        }
    }
}

impl fmt::Display for BundleRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            BundleRefusal::Unsigned => write!(f, "{code}: no signature file beside the bundle"),
            BundleRefusal::TrustSetEmpty => write!(
                f,
                "{code}: this Home trusts no signing key and no approved publisher"
            ),
            BundleRefusal::SignatureUnparsed(why) => write!(f, "{code}: {why}"),
            BundleRefusal::SignatureNamesAnotherCid { file, computed } => write!(
                f,
                "{code}: the signature file names {file}, the bundle is {computed}"
            ),
            BundleRefusal::SignatureNotAccepted => {
                write!(f, "{code}: the bundle's signature is not accepted")
            }
            BundleRefusal::Walk { detail, .. } | BundleRefusal::WalkOverTotalBytes { detail } => {
                write!(f, "{code}: {detail}")
            }
            BundleRefusal::SlotDiffers { cid, found } => write!(
                f,
                "{code}: the store's slot for {cid} does not hold that bundle: {found}"
            ),
            BundleRefusal::Revoked { cid, reason } => {
                write!(f, "{code}: the publisher withdrew bundle {cid}. {reason}")
            }
            BundleRefusal::Store(why) => write!(f, "{code}: {why}"),
            BundleRefusal::CidFormInvalid(text) => {
                write!(f, "{code}: {text:?} is not a bundle's CID")
            }
            BundleRefusal::Missing(cid) => {
                write!(f, "{code}: this Home's store holds no bundle {cid}")
            }
            BundleRefusal::CidMismatch { asked, computed } => write!(
                f,
                "{code}: the store's slot for {asked} holds files that are {computed}"
            ),
            BundleRefusal::ManifestFieldRefused(key) => write!(f, "{code}: {key}"),
            BundleRefusal::ManifestInvalid(why) => write!(f, "{code}: {why}"),
            BundleRefusal::NotAComponent(why) => write!(f, "{code}: {why}"),
            BundleRefusal::StartFailed(why) | BundleRefusal::NotTried(why) => {
                write!(f, "{code}: {why}")
            }
            BundleRefusal::ResidentNameReserved => write!(f, "{code}"),
            BundleRefusal::NotActiveVersion => {
                write!(f, "{code}: Home has another version of this app installed")
            }
            BundleRefusal::RequirementNameInvalid(name) => write!(f, "{code}: {name:?}"),
            BundleRefusal::RequirementUnpinned(name) => write!(f, "{code}: {name}"),
            BundleRefusal::RequirementMismatch(found) => {
                write!(
                    f,
                    "{code}: the bundle staged under the pin is called {found:?}"
                )
            }
            BundleRefusal::InstalledFromAnotherPublisher
            | BundleRefusal::PublisherChanged(_)
            | BundleRefusal::PaidAppNotInstallable
            | BundleRefusal::HomeIsUpdating
            | BundleRefusal::ClosedToVisitors => {
                write!(f, "{code}: {}", self.advice().unwrap_or_default())
            }
            BundleRefusal::AsksForAnotherAppsData(resource) => {
                write!(f, "{code}: {resource:?} is not this app's own folder")
            }
            BundleRefusal::AskTooWide(resource) => {
                write!(f, "{code}: the ask for {resource:?} covers a whole scheme")
            }
            BundleRefusal::ContentNotPassive(field) => write!(f, "{code}: {field}"),
            BundleRefusal::ContentRequiresInvalid(pins) => {
                write!(f, "{code}: content pins its one viewer; this pins {pins}")
            }
            BundleRefusal::ViewerCoreInvalid(why) => write!(f, "{code}: {why}"),
            BundleRefusal::MemberKindRefused(why) => write!(f, "{code}: {why}"),
            BundleRefusal::ContentListingTooLong(bytes) => {
                write!(
                    f,
                    "{code}: the listing of the content's files is {bytes} bytes"
                )
            }
            BundleRefusal::RecordHashMismatch => {
                write!(
                    f,
                    "{code}: the module record names different entrypoint bytes"
                )
            }
            BundleRefusal::RecordCreatorMismatch => {
                write!(f, "{code}: creator_did is not the bundle signer")
            }
            BundleRefusal::RecordMissing => {
                write!(f, "{code}: a Carrier bundle has no record.json")
            }
            BundleRefusal::RecordUnparsed(why) => write!(f, "{code}: {why}"),
            BundleRefusal::Part { name, why } => {
                let said = match why {
                    PartRefusal::Changed => "was changed after the app was signed",
                    PartRefusal::Missing => "is missing",
                    PartRefusal::NotPinned => "is not one the app's signature names",
                    PartRefusal::OtherSigner => "was signed by someone else",
                    PartRefusal::BadRecord => {
                        "has a signature of its own that is damaged or does not fit it"
                    }
                    PartRefusal::Unsigned => "has no signature this Home accepts",
                    PartRefusal::BadFile => "is not a file an app can load",
                    PartRefusal::TooLarge => {
                        "is empty or too large; one part may have 2 MiB and all parts 8 MiB"
                    }
                };
                write!(f, "{code}: the app's part \"{name}\" {said}")
            }
            BundleRefusal::ClosureTooDeep => {
                write!(f, "{code}: a pin sits below depth {CLOSURE_MAX_DEPTH}")
            }
            BundleRefusal::ClosureTooMany => {
                write!(f, "{code}: more than {CLOSURE_MAX_MEMBERS} bundles")
            }
            // The inner refusal's text begins with the code they share.
            BundleRefusal::Requirement { name, refusal } => {
                write!(f, "{refusal} (requirement {name})")
            }
            BundleRefusal::AccessDenied(why) | BundleRefusal::AccessUnavailable(why) => {
                write!(f, "{code}: {why}")
            }
        }
    }
}

impl std::error::Error for BundleRefusal {}

/// The most that is read of a signature file. One is about 300 bytes.
pub const MAX_SIGNATURE_FILE_BYTES: u64 = 4_096;

/// Where the Home at `data_dir` keeps the files of the bundle `cid`.
pub fn bundle_slot(data_dir: &Path, cid: &LabCid) -> PathBuf {
    by_cid(data_dir).join(cid.to_string())
}

/// Locate the slot without hiding a link or store I/O error as a missing bundle.
pub(crate) fn locate_bundle_slot(
    data_dir: &Path,
    asked: &LabCid,
) -> Result<PathBuf, BundleRefusal> {
    // Windows only: Unix already reports ENOTDIR (store IO) for a file where a
    // store directory must be, so its "missing" answer must not change.
    #[cfg(windows)]
    fn bundle_store_ancestor_blocks_lookup(data_dir: &Path, slot: &Path) -> Option<String> {
        let mut cursor = slot.parent();
        while let Some(path) = cursor {
            if !path.starts_with(data_dir) {
                break;
            }
            match std::fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Some(format!(
                        "could not look into the bundle store at {}: not a directory",
                        path.display()
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Some(format!(
                        "could not look into the bundle store at {}: {error}",
                        path.display()
                    ));
                }
            }
            if path == data_dir {
                break;
            }
            cursor = path.parent();
        }
        None
    }

    let slot = bundle_slot(data_dir, asked);
    match std::fs::symlink_metadata(&slot) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A missing slot is "no such bundle" only when the store can be
            // looked into. On Windows, a file where a store directory must
            // be reports NotFound for the child path. That is still store IO.
            #[cfg(windows)]
            if let Some(why) = bundle_store_ancestor_blocks_lookup(data_dir, &slot) {
                return Err(BundleRefusal::Store(why));
            }
            return Err(BundleRefusal::Missing(asked.to_string()));
        }
        Err(error) => {
            return Err(BundleRefusal::Store(format!(
                "could not look at the slot for {asked}: {error}"
            )));
        }
    }
    Ok(slot)
}

/// Where the Home at `data_dir` keeps the signature over `cid`: beside the
/// bundle's folder, never inside it.
pub fn bundle_signature_path(data_dir: &Path, cid: &LabCid) -> PathBuf {
    by_cid(data_dir).join(format!("{cid}.sig.json"))
}

pub(crate) fn by_cid(data_dir: &Path) -> PathBuf {
    data_dir.join("capsules").join(crate::setup::BUNDLE_STORE)
}

/// `by-cid/<cid>.sig.json` when `text` is a CID this check accepts.
///
/// The text must parse as `cid::Cid`, print back as itself, use raw (`0x55`)
/// or dag-pb (`0x70`), and name a 32-byte SHA-256. A lab folder CID is dag-pb
/// and is included. A raw archive CID and a UnixFS CIDv0 are included too.
#[cfg(unix)]
pub(crate) fn canonical_signature_path(data_dir: &Path, text: &str) -> Option<PathBuf> {
    let cid = cid::Cid::try_from(text).ok()?;
    if cid.to_string() != text
        || !matches!(cid.codec(), 0x55 | 0x70)
        || cid.hash().code() != 0x12
        || cid.hash().size() != 32
    {
        return None;
    }
    Some(by_cid(data_dir).join(format!("{cid}.sig.json")))
}

/// Read a signature file of at most [`MAX_SIGNATURE_FILE_BYTES`]. The read
/// takes one byte more than that, which is how it learns that a file is over
/// the cap; no more of such a file is read. [`check_bundle_signature`] calls
/// this after the trust set is asked. [`verified_bundle_signer`] calls it
/// only to tell a missing approval from a bad signature, and admits nothing.
fn read_signature_file(path: &Path) -> Result<Vec<u8>, BundleRefusal> {
    let unread = |error: std::io::Error| {
        BundleRefusal::SignatureUnparsed(format!("could not read the signature file: {error}"))
    };
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        // It was there a moment ago, when the check began.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(BundleRefusal::Unsigned)
        }
        Err(error) => return Err(unread(error)),
    };
    signature_bytes(file)
}

fn signature_bytes(file: std::fs::File) -> Result<Vec<u8>, BundleRefusal> {
    let mut bytes = Vec::new();
    file.take(MAX_SIGNATURE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            BundleRefusal::SignatureUnparsed(format!("could not read the signature file: {error}"))
        })?;
    if bytes.len() as u64 > MAX_SIGNATURE_FILE_BYTES {
        return Err(BundleRefusal::SignatureUnparsed(format!(
            "the signature file is over {MAX_SIGNATURE_FILE_BYTES} bytes"
        )));
    }
    Ok(bytes)
}

/// The signature file beside a bundle, exactly: no other key is allowed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BundleSignatureFile {
    schema: String,
    cid: String,
    signer_did: String,
    signature: String,
}

/// A signature file that passed [`check_bundle_signature`]: who signed, and
/// the file's bytes as that check read them, once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedSignature {
    pub signer_did: String,
    pub file: Vec<u8>,
}

#[cfg(unix)]
fn stored_signature(data_dir: &Path, id: &LabCid) -> Result<Vec<u8>, BundleRefusal> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(bundle_signature_path(data_dir, id))
        .map_err(|error| BundleRefusal::SignatureUnparsed(error.to_string()))?;
    signature_bytes(file)
}

/// Earlier lists knew only the roots. Recover their pins from CID-checked
/// slots, even after withdrawal. This identifies files to protect and grants
/// no authority to run them.
#[cfg(unix)]
pub(crate) fn legacy_installed_pins(
    dir: &Path,
    root: &str,
) -> Result<SignedMembers, BundleRefusal> {
    let mut left = BUNDLE_WALK_BUDGET;
    let open = |id: &LabCid, left: &mut Budget| {
        let walked = walk_folder(&locate_bundle_slot(dir, id)?, *left)?;
        *left = budget_after(*left, &walked.report);
        if walked.bundle.cid() != *id {
            return Err(BundleRefusal::CidMismatch {
                asked: id.to_string(),
                computed: walked.bundle.cid().to_string(),
            });
        }
        let admitted = admit_bundle_manifest(&walked.bundle)?;
        let pins = admitted
            .pins
            .into_iter()
            .map(|(name, cid)| (name, cid, ()))
            .collect();
        Ok((admitted.manifest.name, pins))
    };
    let parse = |cid: &str| {
        cid.parse::<LabCid>()
            .map_err(|_| BundleRefusal::CidFormInvalid(cid.into()))
    };
    let (name, pins) = open(&parse(root)?, &mut left)?;
    let mut members = Vec::new();
    judge_closure(root, &name, pins, (), |_, _, cid, ()| {
        let id = parse(cid)?;
        let signature: BundleSignatureFile =
            serde_json::from_slice(&stored_signature(dir, &id)?)
                .map_err(|error| BundleRefusal::SignatureUnparsed(error.to_string()))?;
        if signature.cid != cid {
            return Err(BundleRefusal::SignatureNamesAnotherCid {
                file: signature.cid,
                computed: cid.into(),
            });
        }
        members.push((cid.to_owned(), signature.signer_did));
        Ok(open(&id, &mut left)?.1)
    })?;
    Ok(members)
}

/// Whether each stored bundle still carries the very signature it was admitted
/// with. The caller holds the lock under which signatures are stored.
#[cfg(unix)]
pub(crate) fn check_stored_signatures(
    data_dir: &Path,
    admitted: &[(String, AcceptedSignature)],
) -> Result<(), BundleRefusal> {
    for (cid, signature) in admitted {
        let id = cid
            .parse()
            .map_err(|_| BundleRefusal::CidFormInvalid(cid.clone()))?;
        let stored = stored_signature(data_dir, &id)?;
        if stored == signature.file {
            continue;
        }
        let now = serde_json::from_slice::<BundleSignatureFile>(&stored);
        return Err(match now {
            Ok(now) if now.signer_did != signature.signer_did => {
                BundleRefusal::PublisherChanged(short_key(&signature.signer_did))
            }
            _ => BundleRefusal::SignatureUnparsed(
                "the stored signature changed while the app was checked".into(),
            ),
        });
    }
    Ok(())
}

/// The key of a publisher as people compare it.
pub(crate) fn short_key(publisher_did: &str) -> String {
    let key = crate::crypto::decode_did_key(publisher_did);
    key.map_or_else(
        |_| "unknown".into(),
        |key| crate::publisher_key::fingerprint(&key),
    )
}

/// The CID and verified signer of each member, root first.
pub(crate) type SignedMembers = Vec<(String, String)>;

pub(crate) type BundleTrust<'a> = (&'a SignatureVerifier, &'a RevocationSet);

pub(crate) fn store_revocations(data_dir: &Path) -> Result<RevocationSet, BundleRefusal> {
    load_revocations(&crate::runtime::shared_home_bundle_and_trust_dir(data_dir))
}

pub(crate) fn check_bundle_not_revoked(
    set: &RevocationSet,
    cid: impl ToString,
    signer: &str,
) -> Result<(), BundleRefusal> {
    if let Some((p, _)) = set.get(&(signer.to_owned(), cid.to_string())) {
        return Err(BundleRefusal::Revoked {
            cid: p.revoked_cid.clone(),
            reason: p.reason.clone(),
        });
    }
    Ok(())
}

/// Check the signature file at `file` for the bundle the Runtime computed
/// `cid` for, against the keys `verifier` trusts and the publishers it holds
/// as approved. Returns the signer's `did:key` and the bytes that were checked.
///
/// The order is fixed: the file exists; the Home trusts at least one key or
/// holds an approved publisher; only then is the file read (up to
/// [`MAX_SIGNATURE_FILE_BYTES`] and one byte more, to tell a file over the
/// cap), and it parses and names this CID; the signer's key is read; the
/// signature is checked strictly over the CID text; and that key is looked
/// up among the keys the Home trusts and among the fingerprints the person
/// approved. There is no `dev_mode` here: a bundle named by CID is never
/// admitted unsigned.
///
/// The key in the file is a claim by whoever wrote the file. Trust follows
/// the fingerprint the person approved, and it never stands alone: the check
/// accepts only when the key both decoded and verified the signature, and
/// either this Home trusts that key or that key's fingerprint is the one on
/// an approved row for that same DID. Whether a key is trusted is asked in
/// `publisher_key_is_accepted`, which this check calls after the signature
/// is verified. A catalog refresh uses that same function.
///
/// The three ways the last steps fail — a key that does not decode, a
/// signature that does not verify, and a key the Home does not trust — give
/// one refusal with one detail and one log line, and they take the same
/// steps: each runs the signature check uncached, reads every trusted key,
/// and reads every approved publisher. A key that does not decode is checked
/// as fixed key material, so that step is one Ed25519 check like the other
/// two.
pub fn check_bundle_signature(
    file: &Path,
    cid: &LabCid,
    verifier: &SignatureVerifier,
) -> Result<AcceptedSignature, BundleRefusal> {
    check_signature_text(file, &cid.to_string(), verifier)
}

fn check_signature_text(
    file: &Path,
    cid: &str,
    verifier: &SignatureVerifier,
) -> Result<AcceptedSignature, BundleRefusal> {
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    if matches!(std::fs::metadata(file), Err(error) if missing(&error)) {
        return Err(BundleRefusal::Unsigned);
    }
    if verifier.trusted_key_count() == 0 && verifier.approved_publishers().is_empty() {
        return Err(BundleRefusal::TrustSetEmpty);
    }
    let bytes = read_signature_file(file)?;
    let computed = cid.to_string();
    let (parsed, key, named_key, verified) = verified_signature_bytes(&bytes, &computed)?;
    // From here the three ways this check can fail take the same steps and
    // end in the one refusal: the signer's key is read (one that does not
    // decode stands as fixed key material), the signature is checked
    // uncached, and every trusted key and every approved publisher are read.
    // Nothing below leaves early.
    record_work("trust scan");
    let accepted_key = publisher_key_is_accepted(verifier, &parsed.signer_did, &key);
    if !(named_key && verified && accepted_key) {
        return Err(not_accepted(&computed));
    }
    Ok(AcceptedSignature {
        signer_did: parsed.signer_did,
        file: bytes,
    })
}

/// Parse `bytes` and check the signature over `cid`. Trust is not asked.
fn verified_signature_bytes(
    bytes: &[u8],
    cid: &str,
) -> Result<(BundleSignatureFile, VerifyingKey, bool, bool), BundleRefusal> {
    let parsed: BundleSignatureFile = serde_json::from_slice(bytes)
        .map_err(|error| BundleRefusal::SignatureUnparsed(error.to_string()))?;
    if parsed.schema != BUNDLE_SIGNATURE_SCHEMA {
        return Err(BundleRefusal::SignatureUnparsed(format!(
            "schema is not {BUNDLE_SIGNATURE_SCHEMA}"
        )));
    }
    // One spelling of a signature: lower-case hex, as `sign-payload` prints it.
    let lower_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if parsed.signature.len() != 128 || !parsed.signature.bytes().all(lower_hex) {
        return Err(BundleRefusal::SignatureUnparsed(
            "signature is not 128 lower-case hex characters".into(),
        ));
    }
    if parsed.cid != cid {
        return Err(BundleRefusal::SignatureNamesAnotherCid {
            file: parsed.cid,
            computed: cid.to_string(),
        });
    }
    let decoded = crate::crypto::decode_did_key(&parsed.signer_did).ok();
    record_work("signer key");
    let key = decoded.unwrap_or(*REFUSAL_KEY);
    let named_key = decoded.is_some();
    let signature_bytes =
        hex::decode(&parsed.signature).expect("the format check admitted 128 hex characters");
    let signature = Signature::from_slice(&signature_bytes).expect("64 signature bytes");
    let digest = crate::crypto::domain_separated_digest(BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes());
    record_work("signature check");
    let verified = crate::crypto::verify_digest_uncached(&key, &digest, &signature).is_ok();
    Ok((parsed, key, named_key, verified))
}

/// The signer of a signature that verifies over `cid`. Trust is not asked.
/// A command uses this only to tell a missing approval from a bad signature.
pub fn verified_bundle_signer(file: &Path, cid: &LabCid) -> Result<String, BundleRefusal> {
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    if matches!(std::fs::metadata(file), Err(error) if missing(&error)) {
        return Err(BundleRefusal::Unsigned);
    }
    let bytes = read_signature_file(file)?;
    let (parsed, _, named_key, verified) = verified_signature_bytes(&bytes, &cid.to_string())?;
    if !(named_key && verified) {
        return Err(BundleRefusal::SignatureNotAccepted);
    }
    Ok(parsed.signer_did)
}

pub(crate) struct SignedBundle<'a> {
    bundle: &'a CheckedBundle,
    accepted: AcceptedSignature,
}

impl<'a> SignedBundle<'a> {
    pub(crate) fn bundle(&self) -> &'a CheckedBundle {
        self.bundle
    }

    pub(crate) fn accepted(&self) -> &AcceptedSignature {
        &self.accepted
    }
}

/// The one maker of a [`SignedBundle`]: a trusted publisher signed the walked
/// CID, and that publisher has not revoked it.
pub(crate) fn signed_bundle<'a>(
    path: &Path,
    bundle: &'a CheckedBundle,
    (verifier, revocations): BundleTrust<'_>,
) -> Result<SignedBundle<'a>, BundleRefusal> {
    let accepted = check_bundle_signature(path, &bundle.cid(), verifier)?;
    check_bundle_not_revoked(revocations, bundle.cid(), &accepted.signer_did)?;
    Ok(SignedBundle { bundle, accepted })
}

/// The release a signed root answers to. A provider always answers to it. An
/// app does unless [`release_for_app`] finds the owner's approval, and so does
/// a connection module: the owner approves that one by itself before its use.
#[cfg(unix)]
pub(crate) fn release_for_root<'p>(
    pins: Option<&'p crate::capsule_record::ReleasePins>,
    verifier: &SignatureVerifier,
    signer_did: &str,
    root: &CheckedBundle,
) -> Option<&'p crate::capsule_record::ReleasePins> {
    let module = || {
        admit_bundle_manifest(root).is_ok_and(|bundle| bundle.kind == BundleKind::CarrierLibrary)
    };
    if root.manifest_role() == "provider" && !(pins.is_some() && module()) {
        return pins;
    }
    release_for_app(pins, verifier, signer_did, root.manifest_name())
}

/// The release an app, and everything it pins, answers to. A release judges
/// every app that carries one of its names, and every app signed by a key this
/// Home only trusts. The owner's approval of a publisher covers that
/// publisher's own apps: one the release does not name is judged alone, by its
/// signature, revocations, manifest and CID pins, as in a Home with no release.
#[cfg(unix)]
pub(crate) fn release_for_app<'p>(
    pins: Option<&'p crate::capsule_record::ReleasePins>,
    verifier: &SignatureVerifier,
    signer_did: &str,
    name: &str,
) -> Option<&'p crate::capsule_record::ReleasePins> {
    pins.filter(|pins| {
        pins.component(name).is_some()
            || !crate::crypto::decode_did_key(signer_did)
                .is_ok_and(|key| signer_fingerprint_is_approved(verifier, signer_did, &key))
    })
}

/// The key a signer whose own key does not decode is checked against: real
/// key material, so that step is one Ed25519 check like the two a decoded
/// key's signature gets.
static REFUSAL_KEY: LazyLock<VerifyingKey> =
    LazyLock::new(|| ed25519_dalek::SigningKey::from_bytes(&[0x5b; 32]).verifying_key());

/// Whether `key`, claimed as `signer_did`, is a publisher this Home approved.
///
/// Every approved row is read. The fingerprint is the one `keys publisher`
/// prints for `key`. The row's DID and that fingerprint both have to be the
/// signer's, and the approval time has to be set. A weak key is not an
/// approval. Catalog refresh asks this before it reads from the publisher, so
/// a base key alone does not update an app.
pub(crate) fn signer_fingerprint_is_approved(
    verifier: &SignatureVerifier,
    signer_did: &str,
    key: &VerifyingKey,
) -> bool {
    let fingerprint = crate::publisher_key::fingerprint(key);
    let mut approved = false;
    for row in verifier.approved_publishers() {
        let same_publisher = row.did == signer_did;
        let same_fingerprint = row.fingerprint == fingerprint;
        let has_approval_time = row.approved_at != 0;
        approved |= same_publisher && same_fingerprint && has_approval_time;
    }
    approved && !key.is_weak()
}

/// Whether this Home accepts `key` for `signer_did`.
///
/// Trust is read, and every approved row is read. A weak key is not an
/// approval. The signature check calls this after the signature is verified.
pub(crate) fn publisher_key_is_accepted(
    verifier: &SignatureVerifier,
    signer_did: &str,
    key: &VerifyingKey,
) -> bool {
    let trusted = verifier.trusts(key);
    let approved = signer_fingerprint_is_approved(verifier, signer_did, key);
    trusted || approved
}

/// The one refusal, and the one log line, for a signer that is not a
/// canonical key, a signature that does not verify, and a key that is not
/// trusted. It says nothing that tells them apart.
fn not_accepted(cid: &str) -> BundleRefusal {
    tracing::warn!("bundle {cid}: signature not accepted");
    BundleRefusal::SignatureNotAccepted
}

/// The code and detail for a refusal of the walk. Every variant is named:
/// a refusal added to the crate later does not compile here until it has a
/// code. The lab's own refusals are not among them, because they do not
/// exist in this build (see the assertion at the top of this file).
pub fn walk_refusal(refusal: Refusal) -> BundleRefusal {
    if let Refusal::OverBudget {
        limit: "total bytes",
        ..
    } = &refusal
    {
        return BundleRefusal::WalkOverTotalBytes {
            detail: refusal.to_string(),
        };
    }
    let code = match &refusal {
        Refusal::NoManifest => "bundle_walk_no_manifest",
        Refusal::ManifestUnparsed(_) => "bundle_walk_manifest_unparsed",
        Refusal::ManifestInvalid(_) => "bundle_walk_manifest_invalid",
        Refusal::NotRegularFile { .. } => "bundle_walk_not_regular_file",
        Refusal::NonUtf8Name { .. } => "bundle_walk_non_utf8_name",
        Refusal::DuplicatePath { .. } => "bundle_walk_duplicate_path",
        Refusal::BadPathPart { .. } => "bundle_walk_bad_path_part",
        Refusal::FileAndDirectory { .. } => "bundle_walk_file_and_directory",
        Refusal::FileOverChunkLimit { .. } => "bundle_walk_file_over_chunk_limit",
        Refusal::FileOverLeafLimit { .. } => "bundle_walk_file_over_leaf_limit",
        Refusal::DirectoryOverBlockLimit { .. } => "bundle_walk_directory_over_block_limit",
        Refusal::Changed { .. } => "bundle_walk_changed",
        Refusal::Unreadable { .. } => "bundle_walk_unreadable",
        Refusal::InvalidRootPath { .. } => "bundle_walk_invalid_root_path",
        Refusal::OverBudget { .. } => "bundle_walk_over_budget",
        Refusal::PinRefused { .. } => "bundle_walk_pin_refused",
        Refusal::ManifestReplaced => "bundle_walk_manifest_replaced",
        Refusal::NotALabCid { .. } => "bundle_walk_not_a_cid",
        Refusal::NameMismatch { .. } => "bundle_walk_name_mismatch",
    };
    BundleRefusal::Walk {
        code,
        detail: refusal.to_string(),
    }
}

#[derive(Debug)]
pub(crate) struct WalkedBundle {
    pub bundle: CheckedBundle,
    pub report: WalkReport,
}

impl WalkedBundle {
    pub(crate) fn admitted_cid(&mut self, expected: &str) -> Result<LabCid, BundleRefusal> {
        let asked = expected
            .parse()
            .map_err(|error: Refusal| BundleRefusal::CidFormInvalid(error.to_string()))?;
        crate::stage_cmd::identity_for_asked(
            &self.bundle,
            &mut self.report,
            &asked,
            BUNDLE_WALK_BUDGET,
        )
    }
}

/// Copy a bounded folder walk only when it still has its admitted identity.
pub fn snapshot_admitted_folder(
    source: &Path,
    expected: &str,
    destination: &Path,
) -> anyhow::Result<()> {
    let mut walked = walk_folder(
        source,
        crate::stage_cmd::folder_walk_budget(BUNDLE_WALK_BUDGET, true),
    )?;
    let cid = walked.admitted_cid(expected)?;
    if cid.to_string() != expected {
        return Err(BundleRefusal::CidMismatch {
            asked: expected.to_owned(),
            computed: cid.to_string(),
        }
        .into());
    }
    // The admitted identity omitted the transport manifest. The snapshot is
    // those signed bytes, not the publication file beside them.
    let omit_transport = cid != walked.bundle.cid();
    for entry in walked.bundle.entries() {
        if omit_transport && entry.path == crate::content::CONTENT_OBJECT_MANIFEST_PATH {
            continue;
        }
        let path = destination.join(&entry.path);
        std::fs::create_dir_all(path.parent().expect("bundle entry has a parent"))?;
        std::fs::write(path, &entry.content)?;
    }
    Ok(())
}

struct SeenPin {
    name: String,
    depth: usize,
    pins: Vec<(String, String)>,
}

/// Depth, cycles and the member cap for a start and an install. `open` runs
/// the first time a pin is reached. A later reach at a greater depth measures
/// that pin's own pins again and does not open it again.
pub(crate) fn judge_closure<T: Clone>(
    root_pin: &str,
    root_name: &str,
    root_pins: Vec<(String, String, T)>,
    deeper: T,
    mut open: impl FnMut(usize, &str, &str, T) -> Result<Vec<(String, String, T)>, BundleRefusal>,
) -> Result<(), BundleRefusal> {
    futures_lite::future::block_on(judge_closure_async(
        root_pin,
        root_name,
        root_pins,
        deeper,
        |depth, name, pin, token| std::future::ready(open(depth, &name, &pin, token)),
    ))
}

async fn judge_closure_async<
    T: Clone,
    F: std::future::Future<Output = Result<Vec<(String, String, T)>, BundleRefusal>>,
>(
    root_pin: &str,
    root_name: &str,
    root_pins: Vec<(String, String, T)>,
    deeper: T,
    mut open: impl FnMut(usize, String, String, T) -> F,
) -> Result<(), BundleRefusal> {
    let stored = |pins: &[(String, String, T)]| {
        pins.iter()
            .map(|(name, pin, _)| (name.clone(), pin.clone()))
            .collect()
    };
    let mut seen: BTreeMap<String, SeenPin> = BTreeMap::new();
    seen.insert(
        root_pin.to_string(),
        SeenPin {
            name: root_name.to_string(),
            depth: 1,
            pins: stored(&root_pins),
        },
    );
    let mut pending = Vec::new();
    for (name, pin, token) in root_pins.into_iter().rev() {
        pending.push((2, name, pin, token));
    }
    let mut members = 1usize;
    while let Some((depth, name, pin, token)) = pending.pop() {
        let refused = |refusal| BundleRefusal::Requirement {
            name: name.clone(),
            refusal: Box::new(refusal),
        };
        if depth > CLOSURE_MAX_DEPTH {
            return Err(refused(BundleRefusal::ClosureTooDeep));
        }
        if let Some(seen_pin) = seen.get_mut(&pin) {
            if seen_pin.name != name {
                return Err(refused(BundleRefusal::RequirementMismatch(
                    seen_pin.name.clone(),
                )));
            }
            if depth > seen_pin.depth {
                seen_pin.depth = depth;
                let again = seen_pin.pins.clone();
                for (child_name, child_pin) in again.into_iter().rev() {
                    pending.push((depth + 1, child_name, child_pin, deeper.clone()));
                }
            }
            continue;
        }
        members += 1;
        if members > CLOSURE_MAX_MEMBERS {
            return Err(refused(BundleRefusal::ClosureTooMany));
        }
        let children = open(depth, name.clone(), pin.clone(), token)
            .await
            .map_err(refused)?;
        seen.insert(
            pin,
            SeenPin {
                name,
                depth,
                pins: stored(&children),
            },
        );
        for (child_name, child_pin, child_token) in children.into_iter().rev() {
            pending.push((depth + 1, child_name, child_pin, child_token));
        }
    }
    Ok(())
}

/// How an unpinned requirement name is resolved for one walk.
#[derive(Copy, Clone)]
pub(crate) enum RequirementRelease<'a> {
    /// This bundle is a capsule of the signed release, so names resolve there.
    Pins(&'a crate::capsule_record::ReleasePins),
    /// The release lists no capsule records, and records are not required.
    RecordsAbsent,
    /// No release pins apply, so an unpinned name is refused.
    UnpinnedRefused,
}

impl<'a> RequirementRelease<'a> {
    pub(crate) fn from_pins(
        pins: Option<&'a crate::capsule_record::ReleasePins>,
        records_absent: bool,
    ) -> Self {
        match pins {
            Some(pins) => Self::Pins(pins),
            None if records_absent => Self::RecordsAbsent,
            None => Self::UnpinnedRefused,
        }
    }
}

/// Walks `folder` once. With `store`, [`judge_closure`] follows each pin.
/// When `release` is [`RequirementRelease::Pins`], every requirement is a member
/// of that release. A direct capsule pin names the signed record's bundle CID.
/// The release refuses capsule pins below the first dependency level.
/// [`RequirementRelease::RecordsAbsent`] is set only when the release lists no
/// capsule records and records are not required: an unpinned name is then not
/// a closure member, and an explicit CID is still a store pin.
pub(crate) fn verify_bundle_closure(
    folder: &Path,
    trust: &SignatureVerifier,
    budget: Budget,
    store: Option<&Path>,
    release: RequirementRelease<'_>,
) -> Result<WalkedBundle, BundleRefusal> {
    futures_lite::future::block_on(verify_bundle_closure_async(
        folder, trust, budget, store, release, None, None,
    ))
}

/// Home supplies the pinned slots and revocations. During an update,
/// `destination` is the stage where fetched dependencies will be published.
pub(crate) async fn verify_bundle_closure_async(
    folder: &Path,
    trust: &SignatureVerifier,
    budget: Budget,
    home: Option<&Path>,
    release: RequirementRelease<'_>,
    fetch: Option<&crate::update::FetchFn>,
    destination: Option<&Path>,
) -> Result<WalkedBundle, BundleRefusal> {
    let walked = walk_folder(folder, budget)?;
    if let Some(home) = home {
        close_release(
            (
                &walked.bundle.cid().to_string(),
                walked.bundle.manifest_name(),
                walked
                    .bundle
                    .entry(MANIFEST_FILE)
                    .ok_or_else(|| walk_refusal(Refusal::NoManifest))?,
            ),
            (trust, &store_revocations(home)?),
            budget_after(budget, &walked.report),
            home,
            release,
            fetch,
            destination.unwrap_or(home),
        )
        .await?;
    }
    Ok(walked)
}

/// Check a release artifact's manifest and dependency closure. The caller
/// verifies the archive against its admitted checksum and declared size.
/// Only CID bundles enter the file-byte walk; artifact payloads keep their
/// release identity. The manifest read and dependency traversal stay bounded.
#[cfg(unix)]
pub(crate) async fn verify_release_artifact_closure_async(
    folder: &Path,
    trust: &SignatureVerifier,
    budget: Budget,
    home: &Path,
    release: RequirementRelease<'_>,
    fetch: Option<&crate::update::FetchFn>,
    destination: Option<&Path>,
) -> Result<(), BundleRefusal> {
    use sha2::{Digest, Sha256};
    let (_, entries) = crate::release_closure::artifact_files(folder, budget, None)
        .map_err(|error| release_refusal("artifact", &error))?;
    let manifest_bytes = elastos_common::capsule_manifest_file::read(&folder.join(MANIFEST_FILE))
        .map_err(|error| release_refusal("artifact manifest", &error.into()))?;
    if budget.max_entries == 0 || manifest_bytes.len() as u64 > budget.max_total_bytes {
        return Err(walk_refusal(Refusal::OverBudget {
            limit: "manifest bytes or entries",
            path: MANIFEST_FILE.to_owned(),
        }));
    }
    let budget = budget_after(
        budget,
        &WalkReport {
            entries,
            bytes: manifest_bytes.len() as u64,
            ..WalkReport::default()
        },
    );
    let name = PinnedManifest::parse(&manifest_bytes)
        .map_err(|error| {
            walk_refusal(match error {
                PinnedManifestError::Unparsed(why) => Refusal::ManifestUnparsed(why),
                PinnedManifestError::Invalid(why) => Refusal::ManifestInvalid(why),
                PinnedManifestError::Pin { code, requirement } => {
                    Refusal::PinRefused { code, requirement }
                }
            })
        })?
        .name()
        .to_owned();
    let root_pin = format!("sha256:{}", hex::encode(Sha256::digest(&manifest_bytes)));
    close_release(
        (&root_pin, &name, &manifest_bytes),
        (trust, &store_revocations(home)?),
        budget,
        home,
        release,
        fetch,
        destination.unwrap_or(home),
    )
    .await
    .map(|_| ())
}

pub(crate) struct VerifiedReleaseChild {
    row: crate::capsule_record::AdmittedRow,
    walked: WalkedBundle,
}

impl VerifiedReleaseChild {
    pub(crate) fn walked(&self) -> &WalkedBundle {
        &self.walked
    }
}

fn no_signed_destination(name: &str) -> BundleRefusal {
    release_refusal(
        name,
        &anyhow::anyhow!("the signed row names no destination"),
    )
}

/// A non-external row whose signed install path is missing or blank. A row
/// this platform does not have stays false, so that refusal keeps its own text.
fn signed_row_names_no_destination(pins: &crate::capsule_record::ReleasePins, name: &str) -> bool {
    let Some(component) = pins.component(name) else {
        return false;
    };
    let platform = crate::setup::detect_platform();
    let info = if let Some(metadata) = component.capsule_metadata.as_ref() {
        metadata
            .platforms
            .get(&platform)
            .or_else(|| metadata.platforms.get("*"))
    } else {
        crate::setup::resolve_platform_info(component, &platform)
    };
    let Some(info) = info else {
        return false;
    };
    let path = info.install_path.as_deref().or_else(|| {
        component
            .capsule_metadata
            .as_ref()
            .and_then(|metadata| metadata.install_path.as_deref())
    });
    path.or(component.install_path.as_deref())
        .unwrap_or("")
        .is_empty()
}

/// The archive comparison reserves entries for the install receipts. A walk that
/// already counted them inside `budget` needs that room on top.
fn with_receipt_room(mut budget: Budget) -> Budget {
    budget.max_entries = budget
        .max_entries
        .saturating_add(elastos_bundle_identity::RELEASE_CAPSULE_RECEIPT_ENTRIES);
    budget
}

pub(crate) async fn verify_release_child(
    pins: &crate::capsule_record::ReleasePins,
    name: &str,
    budget: Budget,
    store: &Path,
) -> Result<VerifiedReleaseChild, BundleRefusal> {
    let refused = |error| release_refusal(name, &error);
    let row = match pins.resolve(name, false) {
        Ok(row) => row,
        Err(_) if signed_row_names_no_destination(pins, name) => {
            return Err(no_signed_destination(name));
        }
        Err(error) => return Err(refused(error)),
    };
    let path = row.info().install_path.as_deref().unwrap_or_default();
    if path.is_empty() {
        return Err(no_signed_destination(name));
    }
    // This walk holds every installed file and receipt to what is left.
    let walked = walk_folder(&store.join(path), budget)?;
    let child = VerifiedReleaseChild { row, walked };
    crate::release_closure::Session::new(store, None)
        .open_artifact(&child.row, with_receipt_room(budget), Some(&child.walked))
        .await
        .map_err(refused)?;
    Ok(child)
}

/// A release folder is bound by its signed archive. A local slot must carry
/// a detached signature from the same publisher as the signed release row.
#[cfg(unix)]
pub(crate) enum CapsuleSource<'a> {
    HeldWalk(&'a Path, Box<WalkedBundle>),
    HeldArchive(&'a crate::release_closure::VerifiedArchiveComponent),
    ReleaseFolder(&'a Path),
    Folder(&'a Path),
    LocalSlot(&'a LabCid),
    /// One bundle whose detached signature was already accepted.
    Supplied(&'a SignedBundle<'a>),
    ReleaseChild(&'a VerifiedReleaseChild),
}

#[cfg(unix)]
impl<'a> From<&'a Path> for CapsuleSource<'a> {
    fn from(folder: &'a Path) -> Self {
        Self::Folder(folder)
    }
}

#[cfg(unix)]
impl<'a> From<&'a LabCid> for CapsuleSource<'a> {
    fn from(cid: &'a LabCid) -> Self {
        Self::LocalSlot(cid)
    }
}

/// The custody that authorizes the root. A standalone folder needs a
/// detached signature over its entire walked CID. A stored stage supplies
/// one bundle whose signature was already accepted.
#[cfg(unix)]
pub(crate) enum AdmissionPolicy<'a> {
    /// One member of a start by CID. The start judges the whole graph.
    ClosureNode(crate::runtime::ClosureNode<'a>),
    Local(&'a str, crate::runtime::FolderProof),
    #[cfg(not(elastos_unsupported_os_check))]
    Agent(&'a SignatureVerifier),
    Release {
        pins: &'a crate::capsule_record::ReleasePins,
        row: &'a crate::capsule_record::AdmittedRow,
    },
    Trusted {
        trust: &'a SignatureVerifier,
        expected_cid: Option<&'a LabCid>,
    },
    Store {
        trust: BundleTrust<'a>,
        pins: Option<&'a crate::capsule_record::ReleasePins>,
    },
}

#[derive(Debug)]
pub(crate) struct AdmittedFolder {
    // Folder launch readers live on Unix only (`admit_folder_on_unix`).
    // Non-Unix staging returns this type for `provider` alone; keep the
    // other fields off that build so `-D warnings` stays clean.
    #[cfg(unix)]
    pub(crate) cid: String,
    #[cfg(unix)]
    pub(crate) manifest: Vec<u8>,
    #[cfg(unix)]
    pub(crate) publisher: Option<String>,
    pub(crate) provider: Option<AdmittedBundle>,
    /// The parts this app may run, checked with the bytes admitted here. Every
    /// start takes them from its admission.
    #[cfg(unix)]
    pub(crate) parts: Option<ModuleBundle>,
    /// What a later withdrawal is checked against. A by-CID start lists its
    /// own graph, so one node of it names nothing here.
    #[cfg(unix)]
    pub(crate) members: SignedMembers,
}

#[cfg(unix)]
impl AdmittedFolder {
    /// One node of a by-CID start: its bundle, who signed it, and its parts.
    pub(crate) fn into_node(self) -> Option<(AdmittedBundle, String, Option<ModuleBundle>)> {
        Some((self.provider?, self.publisher?, self.parts))
    }
}

/// Bind a root to its publisher and close requirements within the remaining
/// walk budget. This check neither fetches nor publishes artifacts.
#[cfg(unix)]
pub(crate) async fn admit_capsule(
    data_dir: &Path,
    source: CapsuleSource<'_>,
    policy: AdmissionPolicy<'_>,
    budget: Budget,
    store: &Path,
) -> Result<AdmittedFolder, BundleRefusal> {
    #[cfg(all(unix, test))]
    tests::DECISIONS.set(tests::DECISIONS.get() + 1);
    let finish_node = |bundle: &CheckedBundle, signer: &str, release| {
        let parts = admit_module_record(bundle, signer)?;
        let provider = Some(admit_bundle_manifest_in(bundle, release)?);
        Ok(AdmittedFolder {
            cid: bundle.cid().to_string(),
            manifest: bundle
                .entry(MANIFEST_FILE)
                .ok_or_else(|| walk_refusal(Refusal::NoManifest))?
                .to_vec(),
            publisher: Some(signer.to_owned()),
            provider,
            parts,
            members: SignedMembers::new(),
        })
    };
    let (pins, row) = match policy {
        AdmissionPolicy::ClosureNode(node) => match (&source, node.0) {
            (CapsuleSource::Supplied(signed), pins) => {
                let bundle = signed.bundle();
                let signer = &signed.accepted().signer_did;
                let name = bundle.manifest_name();
                let release = if let Some(pins) = pins {
                    bind_release_member(pins, name, &bundle.cid().to_string(), signer)?
                        .ok_or_else(|| not_a_release_row(name))?;
                    ManifestRelease::Member(pins)
                } else {
                    ManifestRelease::Standalone(std::marker::PhantomData)
                };
                return finish_node(bundle, signer, release);
            }
            (CapsuleSource::ReleaseChild(child), Some(pins)) => {
                // Archive custody carries no slot signature and no closure
                // check follows here, so the record's publisher is held to
                // the revocations of this start.
                let record = pins
                    .record(&child.row)
                    .map_err(|error| release_refusal(child.row.name(), &error))?;
                check_bundle_not_revoked(node.1, &record.bundle_cid, &record.signer_did)?;
                (pins, &child.row)
            }
            _ => return Err(BundleRefusal::SignatureNotAccepted),
        },
        AdmissionPolicy::Release { .. } if matches!(source, CapsuleSource::ReleaseChild(_)) => {
            return Err(BundleRefusal::SignatureNotAccepted);
        }
        AdmissionPolicy::Store { trust, pins } => {
            return admit_stored_bundle(source, trust, pins, budget, store).await;
        }
        AdmissionPolicy::Local(did, proof) => {
            let CapsuleSource::HeldWalk(_, walked) = source else {
                return Err(BundleRefusal::Unsigned);
            };
            let cid = walked.bundle.cid();
            use crate::runtime::FolderProof::{Recorded, SignedSlot};
            let (accepted, slot_signer) = match proof {
                Recorded(accepted) => (accepted, None),
                SignedSlot(accepted, signer) => (accepted, Some(signer)),
            };
            if accepted != cid {
                return Err(BundleRefusal::Unsigned);
            }
            let parts = admit_module_record(&walked.bundle, did)?;
            return Ok(AdmittedFolder {
                cid: cid.to_string(),
                manifest: walked
                    .bundle
                    .entry(MANIFEST_FILE)
                    .ok_or_else(|| walk_refusal(Refusal::NoManifest))?
                    .to_vec(),
                publisher: Some(did.to_owned()),
                provider: None,
                parts,
                members: slot_signer
                    .map(|signer| (cid.to_string(), signer))
                    .into_iter()
                    .collect(),
            });
        }
        #[cfg(not(elastos_unsupported_os_check))]
        AdmissionPolicy::Agent(trust) => {
            let CapsuleSource::HeldWalk(_, walked) = source else {
                return Err(BundleRefusal::Unsigned);
            };
            let cid = walked.bundle.cid();
            let revocations = store_revocations(data_dir)?;
            let manifest = walked
                .bundle
                .entry(MANIFEST_FILE)
                .ok_or_else(|| walk_refusal(Refusal::NoManifest))?;
            let members = admit_pinned_closure(
                &cid,
                walked.bundle.manifest_name(),
                manifest,
                (trust, &revocations),
                budget_after(budget, &walked.report),
                store,
            )
            .await?;
            let entry = ordinary_manifest(manifest)
                .map_err(|e| BundleRefusal::ManifestInvalid(e.to_string()))?
                .entrypoint;
            let bytes = walked.bundle.entry(&entry).ok_or(BundleRefusal::Unsigned)?;
            let hash = elastos_runtime::signature::hash_content(bytes);
            let key =
                crate::agent_admission::manifest_signed_by_release(trust, manifest, &hash, None)
                    .ok_or(BundleRefusal::SignatureNotAccepted)?;
            let did = crate::crypto::encode_did_key(&key)
                .map_err(|_| BundleRefusal::SignatureNotAccepted)?;
            check_bundle_not_revoked(&revocations, cid, &did)?;
            let parts = admit_module_record(&walked.bundle, &did)?;
            return Ok(AdmittedFolder {
                cid: cid.to_string(),
                manifest: manifest.to_vec(),
                publisher: Some(did),
                provider: None,
                parts,
                members,
            });
        }
        AdmissionPolicy::Release { pins, row } => (pins, row),
        AdmissionPolicy::Trusted {
            trust,
            expected_cid,
        } => {
            let CapsuleSource::HeldWalk(_, mut walked) = source else {
                return Err(BundleRefusal::ManifestInvalid(
                    "standalone admission requires a folder".into(),
                ));
            };
            let cid = match expected_cid {
                Some(asked) => crate::stage_cmd::identity_for_asked(
                    &walked.bundle,
                    &mut walked.report,
                    asked,
                    budget,
                )?,
                None => walked.bundle.cid(),
            };
            let signature =
                check_bundle_signature(&bundle_signature_path(store, &cid), &cid, trust)?;
            let revocations = store_revocations(data_dir)?;
            check_bundle_not_revoked(&revocations, cid, &signature.signer_did)?;
            let parts = admit_module_record(&walked.bundle, &signature.signer_did)?;
            let manifest = walked
                .bundle
                .entry(MANIFEST_FILE)
                .ok_or_else(|| walk_refusal(Refusal::NoManifest))?;
            let members = close_release(
                (&cid.to_string(), walked.bundle.manifest_name(), manifest),
                (trust, &revocations),
                budget_after(budget, &walked.report),
                store,
                RequirementRelease::UnpinnedRefused,
                None,
                store,
            )
            .await?;
            return Ok(AdmittedFolder {
                cid: cid.to_string(),
                manifest: manifest.to_vec(),
                publisher: Some(signature.signer_did),
                provider: None,
                parts,
                members,
            });
        }
    };
    let name = row.name();
    let record = pins
        .record(row)
        .map_err(|error| release_refusal(name, &error))?;
    let trust = pins
        .trust()
        .map_err(|error| release_refusal(name, &error))?;
    let publisher = &record.signer_did;
    let mut root_trust = pins
        .trust()
        .map_err(|error| release_refusal(name, &error))?;
    let publisher_key =
        crate::crypto::decode_did_key(publisher).map_err(|error| release_refusal(name, &error))?;
    root_trust
        .add_trusted_key(publisher_key)
        .map_err(|error| release_refusal(name, &error.into()))?;
    let check_signature = |file: &Path, cid: &str| {
        let signature = check_signature_text(file, cid, &root_trust)?;
        if &signature.signer_did != publisher {
            return Err(not_accepted(cid));
        }
        Ok(())
    };
    let archive_signature = |text: &str| {
        let Some(file) = canonical_signature_path(store, text) else {
            return Err(BundleRefusal::SignatureNotAccepted);
        };
        match std::fs::symlink_metadata(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Ok(meta) if meta.is_file() => check_signature(&file, text),
            _ => Err(BundleRefusal::SignatureNotAccepted),
        }
    };
    let compare_cid = |actual: &str, identity: &str| {
        if actual != record.bundle_cid {
            return Err(BundleRefusal::Walk {
                code: "bundle_cid_mismatch",
                detail: format!(
                    "installed folder differs from the signed capsule record bundle CID for {name}: record {}, {identity} {actual}",
                    record.bundle_cid
                ),
            });
        }
        Ok(())
    };
    // Refused either way. Name the part when one is the difference.
    let compare_walk = |bundle: &CheckedBundle, identity: &str| {
        compare_cid(&bundle.cid().to_string(), identity)
            .map_err(|refusal| changed_part(bundle).unwrap_or(refusal))
    };
    let (manifest, left, parts) = match source {
        CapsuleSource::ReleaseChild(child) => {
            let bundle = &child.walked.bundle;
            let cid = bundle.cid();
            compare_walk(bundle, "child")?;
            let file = bundle_signature_path(store, &cid);
            match std::fs::symlink_metadata(&file) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => check_signature(&file, &cid.to_string())?,
            }
            return finish_node(bundle, publisher, ManifestRelease::Member(pins));
        }
        CapsuleSource::HeldArchive(archive) => {
            compare_cid(&archive.cid, "signed archive CID")?;
            archive_signature(&archive.cid)?;
            check_archive_record(&archive.manifest_bytes)?;
            (
                archive.manifest_bytes.clone(),
                archive.remaining_closure_budget,
                admit_loose_records(&archive.entrypoint, &archive.parts, publisher)?,
            )
        }
        CapsuleSource::ReleaseFolder(folder) | CapsuleSource::HeldWalk(folder, _) => {
            let install_path = row.info().install_path.as_deref().unwrap_or_default();
            let installed = store.join(install_path);
            if install_path.is_empty()
                || (installed != folder
                    && !std::fs::canonicalize(&installed).is_ok_and(|expected| {
                        std::fs::canonicalize(folder).is_ok_and(|actual| actual == expected)
                    }))
            {
                return Err(release_refusal(
                    name,
                    &anyhow::anyhow!("folder is outside its signed destination"),
                ));
            }
            let identity = match source {
                CapsuleSource::HeldWalk(_, walked) => FolderIdentity::Walked(*walked),
                _ => walk_folder_or_archive(folder, Some(row), budget)?,
            };
            let mut parts = None;
            let walked = match identity {
                FolderIdentity::Walked(walked) => {
                    let cid = walked.bundle.cid();
                    compare_walk(&walked.bundle, "folder")?;
                    let file = bundle_signature_path(store, &cid);
                    match std::fs::symlink_metadata(&file) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        _ => check_signature(&file, &cid.to_string())?,
                    }
                    parts = admit_module_record(&walked.bundle, publisher)?;
                    Some(walked)
                }
                FolderIdentity::Archive(cid) => {
                    compare_cid(&cid, "signed archive CID")?;
                    archive_signature(&cid)?;
                    None
                }
            };
            // Release folders have signed archive custody even when they do
            // not have a detached bundle signature. Preserve the streaming
            // archive check for oversized release artifacts.
            let mut session = crate::release_closure::Session::new(store, None);
            let (manifest, entries) =
                session.open_artifact(row, budget, walked.as_ref()).await.map_err(|error| {
                    release_refusal(
                        name,
                        &error.context(format!(
                            "capsule '{name}' closure cannot be verified; open Home to repair signed archives"
                        )),
                    )
                })?;
            if walked.is_none() {
                check_archive_record(&manifest)?;
            }
            let report = walked.map(|walked| walked.report).unwrap_or(WalkReport {
                entries,
                bytes: manifest.len() as u64,
                ..WalkReport::default()
            });
            (manifest, budget_after(budget, &report), parts)
        }
        CapsuleSource::Folder(_) | CapsuleSource::LocalSlot(_) | CapsuleSource::Supplied(_) => {
            let (folder, asked) = match source {
                CapsuleSource::Folder(folder) => (folder.to_path_buf(), None),
                CapsuleSource::LocalSlot(cid) => {
                    let slot = bundle_slot(store, cid);
                    if std::fs::symlink_metadata(&slot)
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    {
                        return Err(BundleRefusal::Missing(cid.to_string()));
                    }
                    (slot, Some(cid))
                }
                _ => {
                    return Err(BundleRefusal::Store(
                        "a release admission does not take a supplied stage".into(),
                    ));
                }
            };
            let FolderIdentity::Walked(walked) = walk_folder_or_archive(&folder, None, budget)?
            else {
                unreachable!("a local bundle has no release archive")
            };
            let cid = walked.bundle.cid();
            let actual = cid.to_string();
            if let Some(asked) = asked.filter(|asked| **asked != cid) {
                return Err(BundleRefusal::CidMismatch {
                    asked: asked.to_string(),
                    computed: actual,
                });
            }
            compare_walk(&walked.bundle, "folder")?;
            check_signature(&bundle_signature_path(store, &cid), &actual)?;
            let parts = admit_module_record(&walked.bundle, publisher)?;
            let manifest = walked
                .bundle
                .entry(MANIFEST_FILE)
                .ok_or_else(|| walk_refusal(Refusal::NoManifest))?
                .to_vec();
            (manifest, budget_after(budget, &walked.report), parts)
        }
    };
    let members = close_release(
        (&record.bundle_cid, name, &manifest),
        (&trust, &store_revocations(data_dir)?),
        left,
        store,
        RequirementRelease::Pins(pins),
        None,
        store,
    )
    .await?;
    Ok(AdmittedFolder {
        cid: record.bundle_cid.clone(),
        manifest,
        publisher: Some(publisher.clone()),
        provider: None,
        parts,
        members,
    })
}

#[cfg(unix)]
async fn admit_stored_bundle(
    source: CapsuleSource<'_>,
    trust: BundleTrust<'_>,
    pins: Option<&crate::capsule_record::ReleasePins>,
    budget: Budget,
    store: &Path,
) -> Result<AdmittedFolder, BundleRefusal> {
    let CapsuleSource::Supplied(signed) = source else {
        return Err(BundleRefusal::Store(
            "a stored stage supplies one signed bundle".into(),
        ));
    };
    if trust.0.trusted_key_count() == 0 && trust.0.approved_publishers().is_empty() {
        return Err(BundleRefusal::TrustSetEmpty);
    }
    let bundle = signed.bundle();
    let accepted = signed.accepted();
    let name = bundle.manifest_name();
    let Some(pins) = release_for_root(pins, trust.0, &accepted.signer_did, bundle) else {
        return staged_without_release(signed, trust, budget, store).await;
    };
    let record = match bind_release_member(
        pins,
        name,
        &bundle.cid().to_string(),
        &accepted.signer_did,
    )? {
        Some(record) => record,
        None => {
            // Refused either way. An invalid manifest says more, such as a
            // claim on a name that belongs to Home.
            return Err(match admit_staged_provider(bundle) {
                    Err(fault) if fault.code() == "bundle_manifest_invalid" => fault,
                    _ if bundle.manifest_role() == "provider" => BundleRefusal::Walk {
                        code: NOT_RELEASE_ROW,
                        detail: format!("{name} is a service from outside this Home's release. This Home takes services only from its release, so nothing was added"),
                    },
                    _ => not_a_release_row(name),
                });
        }
    };
    let parts = admit_module_record(bundle, &accepted.signer_did)?;
    let provider = admit_staged_release_provider(bundle, pins)?;
    let manifest = bundle
        .entry(MANIFEST_FILE)
        .ok_or_else(|| walk_refusal(Refusal::NoManifest))?
        .to_vec();
    let dependency_trust = pins
        .trust()
        .map_err(|error| release_refusal(name, &error))?;
    let members = close_release(
        (&record.bundle_cid, name, &manifest),
        (&dependency_trust, trust.1),
        budget,
        store,
        RequirementRelease::Pins(pins),
        None,
        store,
    )
    .await?;
    Ok(AdmittedFolder {
        cid: record.bundle_cid.clone(),
        manifest,
        publisher: Some(accepted.signer_did.clone()),
        provider,
        parts,
        members,
    })
}

#[cfg(unix)]
fn bind_release_member<'a>(
    pins: &'a crate::capsule_record::ReleasePins,
    name: &str,
    bundle_cid: &str,
    signer_did: &str,
) -> Result<Option<&'a crate::capsule_record::CapsuleRecord>, BundleRefusal> {
    if pins.component(name).is_none() {
        return Ok(None);
    }
    let row = pins
        .resolve(name, false)
        .map_err(|error| release_refusal(name, &error))?;
    let record = pins
        .record(&row)
        .map_err(|error| release_refusal(name, &error))?;
    if name != record.name || record.bundle_cid != bundle_cid {
        return Ok(None);
    }
    if signer_did != record.signer_did {
        return Err(not_accepted(bundle_cid));
    }
    Ok(Some(record))
}

#[cfg(unix)]
const NOT_RELEASE_ROW: &str = "bundle_not_release_row";

#[cfg(unix)]
fn not_a_release_row(name: &str) -> BundleRefusal {
    BundleRefusal::Walk {
        code: NOT_RELEASE_ROW,
        detail: format!("{name} is not a signed member of this Home's release"),
    }
}

/// Close the CID pins of a signed store bundle without release records.
pub(crate) async fn admit_pinned_closure(
    root_cid: &LabCid,
    root_name: &str,
    manifest: &[u8],
    trust: BundleTrust<'_>,
    budget: Budget,
    store: &Path,
) -> Result<SignedMembers, BundleRefusal> {
    close_release(
        (&root_cid.to_string(), root_name, manifest),
        trust,
        budget,
        store,
        RequirementRelease::UnpinnedRefused,
        None,
        store,
    )
    .await
}

/// Check modular imports and provider offers before staging. Only providers
/// need an installation card.
pub(crate) fn admit_staged_provider(
    bundle: &CheckedBundle,
) -> Result<Option<AdmittedBundle>, BundleRefusal> {
    admit_staged_provider_in(
        bundle,
        ManifestRelease::Standalone(std::marker::PhantomData),
    )
}

fn admit_staged_provider_in(
    bundle: &CheckedBundle,
    release: ManifestRelease<'_>,
) -> Result<Option<AdmittedBundle>, BundleRefusal> {
    if bundle.manifest_role() != "provider" {
        if record_manifest(bundle.entry(MANIFEST_FILE))?.is_modular_bus() {
            let app = admit_bundle_manifest(bundle)?;
            crate::component::validate_component_imports_for_manifest(
                &app.component,
                &app.manifest,
            )
            .map_err(BundleRefusal::NotAComponent)?;
        }
        return Ok(None);
    }
    let admitted = admit_bundle_manifest_in(bundle, release)?;
    if !admitted.kind.is_installable_provider() {
        return Err(misplaced(admitted.kind, Some(BundleKind::Provider)));
    }
    Ok(Some(admitted))
}

#[cfg(unix)]
pub(crate) fn admit_staged_release_provider(
    bundle: &CheckedBundle,
    pins: &crate::capsule_record::ReleasePins,
) -> Result<Option<AdmittedBundle>, BundleRefusal> {
    admit_staged_provider_in(bundle, ManifestRelease::Member(pins))
}

/// A stored provider's manifest surface, and whether its signed approval may
/// move onto a successor. Comparison of a superseded provider never moves it.
pub(crate) struct ComparedProvider {
    pub(crate) admitted: AdmittedBundle,
    pub(crate) approval_may_move: bool,
}

fn stored_provider_bundle(data: &Path, cid: &str) -> Option<CheckedBundle> {
    use elastos_bundle_identity::checked_bundle_within;
    let cid = cid.parse().ok()?;
    let bundle = checked_bundle_within(&bundle_slot(data, &cid), BUNDLE_WALK_BUDGET).ok()?;
    (bundle.cid() == cid).then_some(bundle)
}

pub(crate) fn stored_provider_surface(
    data: &Path,
    cid: &str,
) -> anyhow::Result<Option<ComparedProvider>> {
    let Some(bundle) = stored_provider_bundle(data, cid) else {
        return Ok(None);
    };
    // A strict manifest can also belong to a superseded release. Only a
    // standalone Home can transfer approval on the strength of that parse.
    #[cfg(unix)]
    let pins = crate::setup::installed_launch_release_pins(data)?;
    #[cfg(unix)]
    if let Some(pins) = pins.as_deref() {
        if current_release_row(pins, &bundle)? {
            return Ok(admit_staged_release_provider(&bundle, pins)
                .ok()
                .flatten()
                .map(|admitted| ComparedProvider {
                    admitted,
                    approval_may_move: false,
                }));
        }
    }
    Ok(match admit_bundle_manifest(&bundle) {
        Ok(admitted) => Some(ComparedProvider {
            admitted,
            #[cfg(unix)]
            approval_may_move: pins.is_none(),
            #[cfg(not(unix))]
            approval_may_move: true,
        }),
        // A superseded provider is no longer this release's row. Comparison
        // still reads a name-only or external surface. That read does not
        // keep the signed approval, and launch keeps the strict close.
        #[cfg(unix)]
        Err(BundleRefusal::RequirementUnpinned(_)) if bundle.manifest_role() == "provider" => {
            compared_provider_surface(&bundle).map(|admitted| ComparedProvider {
                admitted,
                approval_may_move: false,
            })
        }
        Err(_) => None,
    })
}

#[cfg(unix)]
fn compared_provider_surface(bundle: &CheckedBundle) -> Option<AdmittedBundle> {
    admit_bundle_manifest_in(bundle, ManifestRelease::PriorProvider)
        .ok()
        .filter(|admitted| admitted.kind.is_installable_provider())
}

#[cfg(unix)]
fn current_release_row(
    pins: &crate::capsule_record::ReleasePins,
    bundle: &CheckedBundle,
) -> anyhow::Result<bool> {
    let name = bundle.manifest_name();
    let Ok(row) = pins.resolve(name, false) else {
        return Ok(false);
    };
    let record = pins.record(&row)?;
    Ok(record.name == name && record.bundle_cid == bundle.cid().to_string())
}

/// Bundle path of the module record.
pub(crate) const MODULE_RECORD_FILE: &str = "record.json";
/// Signing and admission refuse a record beside an app that has one inside.
pub(crate) const RECORD_TWICE: &str =
    "the app has its signed record inside; remove record.json and sign again";

pub(crate) fn provides_is_carrier(provides: &str) -> bool {
    provides == "elastos://carrier" || provides == "elastos://carrier/*"
}

pub(crate) fn read_manifest(bundle: &CheckedBundle) -> Option<CapsuleManifest> {
    let bytes = bundle.entry(MANIFEST_FILE)?;
    ordinary_manifest(bytes).ok()
}

#[cfg(unix)]
fn check_archive_record(manifest: &[u8]) -> Result<(), BundleRefusal> {
    if manifest_bytes_are_carrier(manifest) {
        return Err(BundleRefusal::RecordUnparsed(
            "a Carrier bundle was not walked, so its record cannot be checked".into(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn manifest_bytes_are_carrier(bytes: &[u8]) -> bool {
    ordinary_manifest(bytes)
        .ok()
        .and_then(|manifest| manifest.provides)
        .is_some_and(|provides| provides_is_carrier(&provides))
}

fn record_manifest(bytes: Option<&[u8]>) -> Result<CapsuleManifest, BundleRefusal> {
    let bytes = bytes.ok_or_else(|| {
        BundleRefusal::RecordUnparsed(format!("the bundle has no {MANIFEST_FILE}"))
    })?;
    ordinary_manifest(bytes).map_err(|error| BundleRefusal::ManifestInvalid(error.to_string()))
}

/// Folder of a component bundle that holds its parts, one `<name>.wasm` each.
pub(crate) const PARTS_FOLDER: &str = "modules/";

/// What an app brings beside its program: the files of its parts folder and
/// its `record.json`, by bundle path. A start that does not keep the walk
/// carries these on, so that it can check and load the app's parts.
pub(crate) type AppFiles = Vec<(String, Vec<u8>)>;

pub(crate) fn app_files(bundle: &CheckedBundle) -> AppFiles {
    let files = bundle.entries().iter();
    files
        .filter(|entry| entry.path.starts_with(PARTS_FOLDER) || entry.path == MODULE_RECORD_FILE)
        .map(|entry| (entry.path.clone(), entry.content.clone()))
        .collect()
}

/// The same files of a development folder. Such a folder holds a whole project,
/// so nothing else in it is read. A file over its own limit is read one byte
/// past it, which [`app_parts`] and the record check then refuse.
pub(crate) fn development_app_files(folder: &Path) -> Result<AppFiles, BundleRefusal> {
    use std::io::Read;
    let read = |path: &str, limit: usize| -> std::io::Result<Vec<u8>> {
        let file = folder.join(path);
        if !file.symlink_metadata()?.is_file() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        let limit = limit as u64 + 1;
        std::fs::File::open(file)?
            .take(limit)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let store = |error: std::io::Error| BundleRefusal::Store(error.to_string());
    let mut files = Vec::new();
    match read(MODULE_RECORD_FILE, elastos_module_record::MAX_RECORD_BYTES) {
        Ok(bytes) => files.push((MODULE_RECORD_FILE.to_string(), bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(store(error)),
    }
    // The build refuses the same two things: a folder behind a link, and more
    // files than an app may have parts.
    let parts = folder.join(PARTS_FOLDER.trim_end_matches('/'));
    match parts.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(BundleRefusal::Walk {
                code: "bundle_walk_not_regular_file",
                detail: "modules must be a directory without links".into(),
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(store(error)),
    }
    let mut left = elastos_module_record::MAX_DEPENDENCIES_BYTES;
    for (count, entry) in std::fs::read_dir(parts).map_err(store)?.enumerate() {
        if count == elastos_module_record::MAX_DEPENDENCIES {
            let why = "too many module dependencies";
            return Err(BundleRefusal::RecordUnparsed(why.into()));
        }
        let name = entry.map_err(store)?.file_name();
        let name = name.to_string_lossy().into_owned();
        let refused = |name: &str, why| BundleRefusal::Part {
            name: name.to_string(),
            why,
        };
        let path = format!("{PARTS_FOLDER}{name}");
        let bytes = read(&path, elastos_module_record::MAX_DEPENDENCY_BYTES)
            .map_err(|_| refused(&name, PartRefusal::BadFile))?;
        left = left.checked_sub(bytes.len()).ok_or_else(|| {
            let part = name.strip_suffix(".wasm").unwrap_or(&name);
            refused(part, PartRefusal::TooLarge)
        })?;
        files.push((path, bytes));
    }
    Ok(files)
}

/// The parts a bundle brings, by name. Every file in the parts folder is a
/// part, so a file that cannot be one is refused.
pub(crate) fn app_parts<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<Vec<(String, Vec<u8>)>, BundleRefusal> {
    let mut files: Vec<_> = files
        .into_iter()
        .filter_map(|(path, bytes)| Some((path.strip_prefix(PARTS_FOLDER)?, bytes)))
        .collect();
    // The part named in a refusal must not depend on the order of the files.
    files.sort_unstable_by_key(|(file, _)| *file);
    let mut parts = Vec::new();
    let mut left = elastos_module_record::MAX_DEPENDENCIES_BYTES;
    for (file, bytes) in files {
        let refused = |name: &str, why| BundleRefusal::Part {
            name: name.to_string(),
            why,
        };
        let name = match file.strip_suffix(".wasm") {
            Some(name) if elastos_module_record::check_dependency_name(name).is_ok() => name,
            _ => return Err(refused(file, PartRefusal::BadFile)),
        };
        let size = bytes.len();
        let fits = (1..=elastos_module_record::MAX_DEPENDENCY_BYTES).contains(&size);
        left = left
            .checked_sub(size)
            .filter(|_| fits)
            .ok_or_else(|| refused(name, PartRefusal::TooLarge))?;
        parts.push((name.to_string(), bytes.to_vec()));
    }
    Ok(parts)
}

/// Authenticate both forms against the same publisher and unsigned bytes, and
/// the parts against the pins in the record. Only the bundle walk supplies
/// bytes. Every start route takes the app's parts from this answer, so a part
/// that was not checked here cannot be loaded.
pub(crate) fn admit_module_record(
    bundle: &CheckedBundle,
    signer_did: &str,
) -> Result<Option<ModuleBundle>, BundleRefusal> {
    let manifest = record_manifest(bundle.entry(MANIFEST_FILE))?;
    let sidecar = bundle.entry(MODULE_RECORD_FILE);
    if sidecar.is_none()
        && manifest
            .provides
            .as_deref()
            .is_some_and(provides_is_carrier)
    {
        return Err(BundleRefusal::RecordMissing);
    }
    let parts = match manifest.is_component_capsule() {
        true => app_parts(
            bundle
                .entries()
                .iter()
                .map(|entry| (entry.path.as_str(), entry.content.as_slice())),
        )?,
        false => Vec::new(),
    };
    let entry = bundle.entry(&manifest.entrypoint);
    if sidecar.is_none() && parts.is_empty() && !entry.is_some_and(|b| b.starts_with(b"\0asm")) {
        return Ok(None);
    }
    let binary = entry.ok_or_else(|| {
        BundleRefusal::RecordUnparsed(format!(
            "entrypoint {:?} is not a file of the bundle",
            manifest.entrypoint
        ))
    })?;
    admit_entrypoint_records(binary, sidecar, parts, signer_did)
}

/// The same check for an app whose files came without a walk: out of a signed
/// archive, from an agent's admission, or from a development folder.
pub(crate) fn admit_loose_records(
    entrypoint: &[u8],
    files: &[(String, Vec<u8>)],
    signer_did: &str,
) -> Result<Option<ModuleBundle>, BundleRefusal> {
    let files = || files.iter().map(|(path, bytes)| (&path[..], &bytes[..]));
    let record = files()
        .find(|(path, _)| *path == MODULE_RECORD_FILE)
        .map(|(_, bytes)| bytes);
    admit_entrypoint_records(entrypoint, record, app_parts(files())?, signer_did)
}

/// A bundle that brings parts loads them or does not start.
pub(crate) fn refuse_unsigned_parts<'a>(
    mut paths: impl Iterator<Item = &'a str>,
) -> Option<BundleRefusal> {
    let file = paths.find_map(|path| path.strip_prefix(PARTS_FOLDER))?;
    Some(BundleRefusal::Part {
        name: file.strip_suffix(".wasm").unwrap_or(file).to_string(),
        why: PartRefusal::Unsigned,
    })
}

/// Who the record inside `binary` says made it. Nothing is verified yet, so a
/// record over the size limit is not parsed.
fn claimed_creator(binary: &[u8]) -> Option<String> {
    let (_, record) = elastos_module_record::split_module_record(binary).ok()?;
    if record.len() > elastos_module_record::MAX_RECORD_BYTES {
        return None;
    }
    let record: serde_json::Value = serde_json::from_slice(record).ok()?;
    Some(record.get("creator_did")?.as_str()?.to_string())
}

/// The part that makes a refused bundle differ from its own record, if one
/// does. The creator is the one the record claims, so this only finds words
/// for a refusal that already stands. It admits nothing.
pub(crate) fn changed_part(bundle: &CheckedBundle) -> Option<BundleRefusal> {
    let manifest = record_manifest(bundle.entry(MANIFEST_FILE)).ok()?;
    let binary = bundle.entry(&manifest.entrypoint)?;
    let creator = claimed_creator(binary)?;
    admit_module_record(bundle, &creator)
        .err()
        .filter(|refusal| matches!(refusal, BundleRefusal::Part { .. }))
}

pub(crate) fn admit_entrypoint_records(
    binary: &[u8],
    sidecar: Option<&[u8]>,
    parts: Vec<(String, Vec<u8>)>,
    signer_did: &str,
) -> Result<Option<ModuleBundle>, BundleRefusal> {
    use elastos_module_record::{
        split_module_record, verify_module_record, ModuleLoadError, ModuleRecordError,
    };
    let refused = |source: &'static str| {
        move |error: ModuleRecordError| match error {
            ModuleRecordError::NoncanonicalDid | ModuleRecordError::UntrustedCreator => {
                BundleRefusal::RecordCreatorMismatch
            }
            ModuleRecordError::ModuleHashMismatch => BundleRefusal::RecordHashMismatch,
            _ => BundleRefusal::RecordUnparsed(format!("{error} in {source}")),
        }
    };
    // Count across nested modules too. Only a single outer record can
    // be stripped by the signer and verifier.
    let section = refused(elastos_module_record::SCHEMA);
    let mut embedded = false;
    if binary.starts_with(b"\0asm") {
        for payload in wasmparser::Parser::new(0).parse_all(binary) {
            let part = payload.map_err(|e| BundleRefusal::NotAComponent(e.to_string()))?;
            if matches!(part, wasmparser::Payload::CustomSection(s) if s.name() == elastos_module_record::SCHEMA)
            {
                if embedded {
                    return Err(section(ModuleRecordError::DuplicateRecordSection));
                }
                embedded = true;
            }
        }
    }
    let part = |name: &str, why| BundleRefusal::Part {
        name: name.to_string(),
        why,
    };
    if !embedded {
        // Only the record inside the entrypoint reaches the app's own loader.
        if let Some((name, _)) = parts.first() {
            return Err(part(name, PartRefusal::NotPinned));
        }
        if let Some(record) = sidecar {
            record_work("verify record");
            verify_module_record(record, binary, &[], &[signer_did])
                .map_err(refused(MODULE_RECORD_FILE))?;
        }
        return Ok(None);
    }
    record_work("split module");
    split_module_record(binary).map_err(section)?;
    record_work("verify record");
    let admitted = ModuleBundle::new(binary.to_vec(), vec![signer_did.to_string()], parts)
        .map_err(|error| match error {
            ModuleLoadError::Record(error) => section(error),
            ModuleLoadError::MissingDependency(name) => part(&name, PartRefusal::Missing),
            ModuleLoadError::DependencyHashMismatch(name) => part(&name, PartRefusal::Changed),
            ModuleLoadError::ExtraDependency(name)
            | ModuleLoadError::DuplicateSuppliedDependency(name) => {
                part(&name, PartRefusal::NotPinned)
            }
        })?;
    for (name, bytes) in admitted.parts() {
        // The app's pin authorizes a part. A part that also carries a record
        // of its own has to carry the same publisher's.
        match elastos_module_record::module_record_sections(bytes) {
            Ok(0) => {}
            Ok(_) => {
                let signed_by =
                    |did: &str| elastos_module_record::verify_signed_wasm(bytes, &[], &[did]);
                if signed_by(signer_did).is_err() {
                    // A name in a record says nothing until its signature holds.
                    let other = claimed_creator(bytes).filter(|did| did != signer_did);
                    let other = other.is_some_and(|did| signed_by(&did).is_ok());
                    return Err(match other {
                        true => part(name, PartRefusal::OtherSigner),
                        false => part(name, PartRefusal::BadRecord),
                    });
                }
            }
            Err(_) => return Err(part(name, PartRefusal::BadFile)),
        }
        // The rule of a run, so nobody installs an app whose part never could.
        if elastos_compute::providers::check_part(bytes).is_err() {
            return Err(part(name, PartRefusal::BadFile));
        }
    }
    // The record inside is the app's record, so a second one is refused even
    // when its bytes are the same.
    if sidecar.is_some() {
        return Err(BundleRefusal::RecordUnparsed(RECORD_TWICE.into()));
    }
    Ok((!admitted.is_empty()).then_some(admitted))
}

/// Close the pins of an already checked root before staging writes it.
pub(crate) async fn close_staged_bundle(
    signed: &SignedBundle<'_>,
    report: &WalkReport,
    trust: BundleTrust<'_>,
    budget: Budget,
    store: &Path,
) -> Result<AdmittedFolder, BundleRefusal> {
    #[cfg(unix)]
    {
        let pins = match crate::setup::installed_stage_release_pins(store) {
            Ok(pins) => pins,
            Err(error) if error.is::<crate::installed_release::PendingRecoveryOwner>() => {
                return Err(BundleRefusal::HomeIsUpdating)
            }
            Err(error) => return Err(stage_release_refusal(error)),
        };
        return admit_capsule(
            store,
            CapsuleSource::Supplied(signed),
            AdmissionPolicy::Store {
                trust,
                pins: pins.as_deref(),
            },
            budget_after(budget, report),
            store,
        )
        .await;
    }
    // A signed release is admitted on Unix. On every other platform the plain
    // stage is only for a Home with no release. A present release, or a
    // release that cannot be read, fails closed.
    #[cfg(not(unix))]
    {
        // An installed signed release has no release admission on this host.
        // Admitting the bundle as an ordinary store object would stage bytes
        // the release check is supposed to refuse.
        non_unix_installed_release_blocks_stage(store)?;
        staged_without_release(signed, trust, budget_after(budget, report), store).await
    }
}

/// A non-Unix Home that already has a signed release cannot stage a bundle.
/// The release admission path is Unix-only, so staging refuses instead of
/// storing the bundle without that check.
#[cfg(any(test, not(unix)))]
pub(crate) fn non_unix_installed_release_blocks_stage(store: &Path) -> Result<(), BundleRefusal> {
    match crate::setup::installed_release_source(store) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(BundleRefusal::Store(
            "Signed capsule staging is unavailable on this platform".into(),
        )),
        Err(error) => Err(BundleRefusal::Store(format!("{error:#}"))),
    }
}

#[cfg(unix)]
pub(crate) fn stage_release_refusal(error: anyhow::Error) -> BundleRefusal {
    let update_required = error.chain().any(|cause| {
        cause
            .downcast_ref::<crate::capsule_record::UpdateRequired>()
            .is_some()
    });
    if update_required {
        BundleRefusal::Walk {
            code: "bundle_release_bytes",
            detail: format!("{error:#}"),
        }
    } else {
        BundleRefusal::Store(format!("{error:#}"))
    }
}

async fn staged_without_release(
    signed: &SignedBundle<'_>,
    trust: BundleTrust<'_>,
    budget: Budget,
    store: &Path,
) -> Result<AdmittedFolder, BundleRefusal> {
    let bundle = signed.bundle();
    let provider = admit_staged_provider(bundle)?;
    let parts = admit_module_record(bundle, &signed.accepted().signer_did)?;
    let manifest = bundle
        .entry(MANIFEST_FILE)
        .ok_or_else(|| walk_refusal(Refusal::NoManifest))?
        .to_vec();
    let members = admit_pinned_closure(
        &bundle.cid(),
        bundle.manifest_name(),
        &manifest,
        trust,
        budget,
        store,
    )
    .await?;
    #[cfg(not(unix))]
    let _ = (manifest, members, parts);
    Ok(AdmittedFolder {
        #[cfg(unix)]
        cid: bundle.cid().to_string(),
        #[cfg(unix)]
        manifest,
        #[cfg(unix)]
        publisher: Some(signed.accepted().signer_did.clone()),
        provider,
        #[cfg(unix)]
        parts,
        #[cfg(unix)]
        members,
    })
}

async fn close_release(
    root: (&str, &str, &[u8]),
    (trust, revocations): BundleTrust<'_>,
    budget: Budget,
    store: &Path,
    release: RequirementRelease<'_>,
    fetch: Option<&crate::update::FetchFn>,
    destination: &Path,
) -> Result<SignedMembers, BundleRefusal> {
    let (root_pin, root_name, manifest) = root;
    // A release back-edge names the same archive pin as its root; it must
    // revisit the stored edges, not fetch and walk the root a second time.
    let release_root = match release {
        RequirementRelease::Pins(pins) => Some(
            pins.resolve(root_name, false)
                .map_err(|error| release_refusal(root_name, &error))?,
        ),
        RequirementRelease::RecordsAbsent | RequirementRelease::UnpinnedRefused => None,
    };
    let mut members = SignedMembers::new();
    let check_record = |row: &crate::capsule_record::AdmittedRow, members: &mut SignedMembers| {
        if let RequirementRelease::Pins(pins) = release {
            let record = pins
                .record(row)
                .map_err(|e| release_refusal(row.name(), &e))?;
            check_bundle_not_revoked(revocations, &record.bundle_cid, &record.signer_did)?;
            members.push((record.bundle_cid.clone(), record.signer_did.clone()));
        }
        Ok::<_, BundleRefusal>(())
    };
    if let Some(row) = &release_root {
        check_record(row, &mut members)?;
    }
    let root_pin = release_root
        .as_ref()
        .and_then(|row| row.info().checksum.as_deref())
        .unwrap_or(root_pin);
    let pins = requirement_pins(manifest, release, false)?;
    let state = tokio::sync::Mutex::new((
        budget,
        crate::release_closure::Session::new(destination, fetch),
        members,
    ));
    let state_ref = &state;
    judge_closure_async(
        root_pin,
        root_name,
        pins,
        ClosedRequirement {
            row: None,
            bundle_cid: None,
        },
        move |_, name, pin, closed| async move {
            let mut state = state_ref.lock().await;
            let (budget, session, members) = &mut *state;
            // A payload that differs from the signed archive is reported as a
            // byte mismatch. The record's bundle CID is compared after that,
            // so a folder whose files match and whose CID does not is still
            // refused. A fetch publishes the folder after this walk and judges
            // the published copy, including a transitive dependency.
            let (walked, member_release) = if let Some(row) = closed.row {
                let Some(expected) = closed.bundle_cid else {
                    let (manifest, entries) = session
                        .open_artifact(&row, *budget, None)
                        .await
                        .map_err(|error| release_refusal(&name, &error))?;
                    budget.max_entries = budget.max_entries.saturating_sub(entries);
                    budget.max_total_bytes =
                        budget.max_total_bytes.saturating_sub(manifest.len() as u64);
                    let parsed = PinnedManifest::parse(&manifest)
                        .map_err(|error| release_refusal(&name, &anyhow::anyhow!("{error:?}")))?;
                    if parsed.name() != name {
                        return Err(BundleRefusal::RequirementMismatch(parsed.name().to_owned()));
                    }
                    if fetch.is_none() {
                        if let RequirementRelease::Pins(pins) = release {
                            recorded_folder_cid_matches(pins, destination, &row)?;
                        }
                    }
                    check_record(&row, members)?;
                    return requirement_pins(&manifest, release, true);
                };
                // The explicit pin matched the signed record. Still walk the
                // unpacked files under the shared budget and verify the
                // installed folder, including its receipts.
                let walked = session
                    .open(&row, *budget)
                    .await
                    .map_err(|error| release_refusal(&name, &error))?;
                // A store signature beside this CID is not the archive.
                // When one is present it still has to be the release key:
                // a key named only in Home config cannot sign the pin.
                let pin = LabCid::from_str(&expected)
                    .map_err(|_| BundleRefusal::CidFormInvalid(expected.clone()))?;
                let signature = bundle_signature_path(store, &pin);
                if std::fs::symlink_metadata(&signature).is_ok() {
                    let accepted = check_bundle_signature(&signature, &pin, trust)?;
                    check_bundle_not_revoked(revocations, pin, &accepted.signer_did)?;
                    members.push((expected, accepted.signer_did));
                }
                if fetch.is_none() {
                    if let RequirementRelease::Pins(pins) = release {
                        recorded_folder_cid_matches(pins, destination, &row)?;
                    }
                }
                check_record(&row, members)?;
                (walked, release)
            } else {
                let cid = LabCid::from_str(&pin)
                    .map_err(|_| BundleRefusal::CidFormInvalid(pin.clone()))?;
                let slot = locate_bundle_slot(store, &cid)?;
                let walked = walk_folder(&slot, *budget)?;
                if walked.bundle.cid().to_string() != pin {
                    return Err(BundleRefusal::CidMismatch {
                        asked: pin,
                        computed: walked.bundle.cid().to_string(),
                    });
                }
                let accepted =
                    check_bundle_signature(&bundle_signature_path(store, &cid), &cid, trust)?;
                check_bundle_not_revoked(revocations, cid, &accepted.signer_did)?;
                admit_module_record(&walked.bundle, &accepted.signer_did)?;
                members.push((pin, accepted.signer_did));
                // A store bundle is not a release member. An unpinned name
                // inside it is refused even when the root has no records.
                (walked, RequirementRelease::UnpinnedRefused)
            };
            *budget = budget_after(*budget, &walked.report);
            if walked.bundle.manifest_name() != name {
                return Err(BundleRefusal::RequirementMismatch(
                    walked.bundle.manifest_name().to_string(),
                ));
            }
            requirement_pins(
                walked
                    .bundle
                    .entry(MANIFEST_FILE)
                    .ok_or_else(|| walk_refusal(Refusal::NoManifest))?,
                member_release,
                true,
            )
        },
    )
    .await?;
    let pins = match release {
        RequirementRelease::Pins(pins) => Some(pins),
        RequirementRelease::RecordsAbsent | RequirementRelease::UnpinnedRefused => None,
    };
    let (_, session, members) = state.into_inner();
    let published = session
        .publish(pins)
        .map_err(|error| publish_refusal(root_name, &error))?;
    if let Some(pins) = pins {
        for row in &published {
            recorded_folder_cid_matches(pins, destination, row)?;
        }
    }
    Ok(members)
}

fn publish_refusal(name: &str, error: &anyhow::Error) -> BundleRefusal {
    let detail = format!("{error:#}");
    if detail.contains("bundle_cid_mismatch") {
        return BundleRefusal::Walk {
            code: "bundle_cid_mismatch",
            detail,
        };
    }
    release_refusal(name, error)
}

/// The installed folder's bundle CID is the signed record's. A folder past
/// the walk's byte or per-file leaf limit is named by the archive CID for
/// release-closure checks. Component launch verifies the cached archive and the installed tree.
fn recorded_folder_cid_matches(
    pins: &crate::capsule_record::ReleasePins,
    store: &Path,
    row: &crate::capsule_record::AdmittedRow,
) -> Result<(), BundleRefusal> {
    let Some(install) = row.info().install_path.as_deref() else {
        return Ok(());
    };
    staged_folder_matches_record(pins, &store.join(install), row)
}

/// The CID a signed record is compared with.
///
/// [`NamedBundleCid::Folder`] is the walk of the installed tree.
/// [`NamedBundleCid::Archive`] is the archive CID, used when that walk stops
/// on total bytes or per-file leaves and the row names a size and a checksum.
/// Other walk errors stay errors. An empty archive CID is an error.
pub(crate) enum NamedBundleCid {
    Folder(String),
    Archive(String),
}

impl NamedBundleCid {
    pub(crate) fn cid(&self) -> &str {
        match self {
            Self::Folder(cid) | Self::Archive(cid) => cid,
        }
    }
}

/// The walk-or-archive rule for staged and installed release-closure checks.
/// Component launch checks archive custody before it uses the archive identity.
pub(crate) fn folder_or_archive_cid(
    folder: &Path,
    row: &crate::capsule_record::AdmittedRow,
) -> Result<NamedBundleCid, BundleRefusal> {
    Ok(
        match walk_folder_or_archive(folder, Some(row), BUNDLE_WALK_BUDGET)? {
            FolderIdentity::Walked(walked) => {
                NamedBundleCid::Folder(walked.bundle.cid().to_string())
            }
            FolderIdentity::Archive(cid) => NamedBundleCid::Archive(cid),
        },
    )
}

enum FolderIdentity {
    Walked(WalkedBundle),
    Archive(String),
}

fn walk_folder_or_archive(
    folder: &Path,
    release_row: Option<&crate::capsule_record::AdmittedRow>,
    budget: Budget,
) -> Result<FolderIdentity, BundleRefusal> {
    match walk_folder(folder, budget) {
        Ok(walked) => Ok(FolderIdentity::Walked(walked)),
        Err(error) => {
            let Some(row) = release_row.filter(|row| row_past_walk_uses_archive(&error, row))
            else {
                return Err(error);
            };
            let archive = row
                .info()
                .cid
                .clone()
                .filter(|cid| !cid.is_empty())
                .ok_or_else(|| {
                    release_refusal(
                        row.name(),
                        &anyhow::anyhow!("signed capsule has no archive CID"),
                    )
                })?;
            Ok(FolderIdentity::Archive(archive))
        }
    }
}

fn row_past_walk_uses_archive(
    error: &BundleRefusal,
    row: &crate::capsule_record::AdmittedRow,
) -> bool {
    archive_walk_limit(error)
        && row.info().size.is_some()
        && row
            .info()
            .checksum
            .as_deref()
            .is_some_and(|checksum| !checksum.is_empty())
}

pub(crate) fn archive_walk_limit(error: &BundleRefusal) -> bool {
    matches!(
        error,
        BundleRefusal::WalkOverTotalBytes { .. }
            | BundleRefusal::Walk {
                code: "bundle_walk_file_over_leaf_limit",
                ..
            }
    )
}

/// `folder` is the staged tree, before it is swapped into the data directory
/// and before its install CID is recorded. A folder past the walk's byte
/// or per-file leaf limit is named by the archive CID for release-closure checks.
/// Component launch verifies the cached archive and the installed tree.
pub(crate) fn staged_folder_matches_record(
    pins: &crate::capsule_record::ReleasePins,
    folder: &Path,
    row: &crate::capsule_record::AdmittedRow,
) -> Result<(), BundleRefusal> {
    if !folder.join(MANIFEST_FILE).is_file() {
        return Ok(());
    }
    let expected = pins
        .record(row)
        .map_err(|error| release_refusal(row.name(), &error))?
        .bundle_cid
        .clone();
    let computed = folder_or_archive_cid(folder, row)?.cid().to_string();
    if computed == expected {
        Ok(())
    } else {
        Err(BundleRefusal::Walk {
            code: "bundle_cid_mismatch",
            detail: format!(
                "installed folder differs from the signed capsule record bundle CID for {}: \
                 record {expected}, folder {computed}",
                row.name()
            ),
        })
    }
}

pub(crate) fn budget_after(mut budget: Budget, report: &WalkReport) -> Budget {
    budget.max_entries = budget.max_entries.saturating_sub(report.entries);
    budget.max_total_bytes = budget.max_total_bytes.saturating_sub(report.bytes);
    budget
}

pub(crate) fn walk_folder(folder: &Path, budget: Budget) -> Result<WalkedBundle, BundleRefusal> {
    let mut report = WalkReport::default();
    let bundle =
        checked_bundle_within_reported(folder, budget, &mut report).map_err(walk_refusal)?;
    Ok(WalkedBundle { bundle, report })
}

fn plain_requirement(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
    !matches!(name, "" | "." | "..") && name.bytes().all(plain)
}

#[derive(Clone)]
struct ClosedRequirement {
    row: Option<crate::capsule_record::AdmittedRow>,
    /// The explicit pin checked against the signed capsule record, if any.
    bundle_cid: Option<String>,
}

const DEEPER_EXPLICIT_CID: &str =
    "explicit CIDs below the first dependency level are not supported yet";

/// Capsule pins name the signed bundle, including installed receipts.
/// External tools use the signed platform CID and stay outside the capsule graph.
fn release_requirement_cid<'a, 'p>(
    pins: &'a crate::capsule_record::ReleasePins,
    row: &'a crate::capsule_record::AdmittedRow,
    external: bool,
    explicit: impl IntoIterator<Item = &'p str>,
) -> Result<&'a str, BundleRefusal> {
    let name = row.name();
    let signed = if external {
        row.info()
            .cid
            .as_deref()
            .filter(|cid| !cid.is_empty())
            .ok_or_else(|| BundleRefusal::RequirementMismatch(name.to_owned()))?
    } else {
        &pins
            .record(row)
            .map_err(|error| release_refusal(name, &error))?
            .bundle_cid
    };
    if let Some(cid) = explicit.into_iter().find(|cid| *cid != signed) {
        return Err(release_walk(
            name,
            "bundle_requirement_mismatch",
            &format!("the explicit CID {cid} differs from the signed release CID {signed}"),
        ));
    }
    Ok(signed)
}

fn requirement_pins(
    bytes: &[u8],
    release: RequirementRelease<'_>,
    nested: bool,
) -> Result<Vec<(String, String, ClosedRequirement)>, BundleRefusal> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| walk_refusal(Refusal::ManifestUnparsed(error.to_string())))?;
    let Some(requires) = value.get("requires").and_then(|list| list.as_array()) else {
        return Ok(Vec::new());
    };
    let mut pins = Vec::new();
    for requirement in requires {
        let name = requirement
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or("");
        if !plain_requirement(name) {
            return Err(BundleRefusal::RequirementNameInvalid(name.to_string()));
        }
        let external = requirement.get("kind").and_then(|kind| kind.as_str()) == Some("external");
        if let Some(cid) = requirement.get("cid") {
            let Some(pin) = cid.as_str() else {
                return Err(release_walk(
                    name,
                    "bundle_pin_form_invalid",
                    "cid is not text",
                ));
            };
            // Check direct pins before opening an archive. Deeper capsule
            // pins remain unsupported.
            if let RequirementRelease::Pins(release_pins) = release {
                if nested && !external {
                    return Err(BundleRefusal::Walk {
                        code: "bundle_requirement_mismatch",
                        detail: DEEPER_EXPLICIT_CID.to_owned(),
                    });
                }
                let row = release_pins
                    .resolve(name, external)
                    .map_err(|error| release_refusal(name, &error))?;
                release_requirement_cid(release_pins, &row, external, [pin])?;
                if !external {
                    let checksum = row.info().checksum.clone().unwrap_or_default();
                    pins.push((
                        name.to_owned(),
                        format!("{checksum}\n{pin}"),
                        ClosedRequirement {
                            row: Some(row),
                            bundle_cid: Some(pin.to_owned()),
                        },
                    ));
                }
                continue;
            }
            pins.push((
                name.to_owned(),
                pin.to_owned(),
                ClosedRequirement {
                    row: None,
                    bundle_cid: None,
                },
            ));
            continue;
        }
        let RequirementRelease::Pins(release) = release else {
            if matches!(release, RequirementRelease::RecordsAbsent) {
                continue;
            }
            return Err(BundleRefusal::RequirementUnpinned(name.to_owned()));
        };
        if release.component(name).is_none() {
            return Err(BundleRefusal::RequirementUnpinned(name.to_owned()));
        }
        let row = release
            .resolve(name, external)
            .map_err(|error| release_refusal(name, &error))?;
        // External host tools have no capsule manifest. Their own signed binary
        // installation/start gates own them; they are outside the capsule closure.
        if !external {
            pins.push((
                name.to_owned(),
                row.info().checksum.clone().unwrap_or_default(),
                ClosedRequirement {
                    row: Some(row),
                    bundle_cid: None,
                },
            ));
        }
    }
    Ok(pins)
}

fn release_walk(name: &str, code: &'static str, detail: &str) -> BundleRefusal {
    BundleRefusal::Walk {
        code,
        detail: format!("{name}: {detail}"),
    }
}

fn release_refusal(name: &str, error: &anyhow::Error) -> BundleRefusal {
    let detail = format!("{error:#}");
    let code = if detail.contains("not in the signed release") {
        "bundle_release_member"
    } else {
        "bundle_release_bytes"
    };
    BundleRefusal::Walk {
        code,
        detail: format!("{name}: {detail}"),
    }
}

/// The keys of `capsule.json` that a start by CID takes. It is a closed
/// list: a key that is not on it is refused by name, whatever its value, so
/// a key the manifest format gains later is refused until this list names it.
///
/// Not on it, on purpose: `agent`, `capabilities`, `permissions`,
/// `provides`, `providers`, `authority`, `interfaces`, `microvm`, `viewer`,
/// `model_content` and `signature`. Each is, or carries, an authority or a
/// relation to another capsule, and a field would be admitted without the
/// code that gives it meaning. So the authority fields this start takes are
/// `asks` for every kind it admits, and `provides` and `authority` for the
/// one provider shape alone, each read by the checks in
/// [`admit_bundle_manifest`]; what starts has its asks as its ceiling, or an
/// empty one.
///
/// `access` is a paid item's policy. It grants no resource authority. The start
/// checks that the person holds the item before the entrypoint compiles.
///
/// The list holds for every kind of bundle. Two kinds are held to less of
/// it: content may hold none of the keys that make a manifest not passive,
/// `asks` among them, but for its one requirement; and a page may not ask.
pub const BUNDLE_MANIFEST_KEYS: [&str; 20] = [
    // What it is called.
    "schema",
    "name",
    "version",
    "description",
    "author",
    // What kind of capsule it is. [`admit_bundle_manifest`] holds each to the
    // one value this start runs.
    "role",
    "type",
    "execution",
    "runtime_abi",
    "bus_contract",
    "wit_world_sha256",
    "wit_interfaces",
    "entrypoint",
    // Presentation. Home reads these; a start from the command line makes no
    // window and registers no projection.
    "projections",
    "window_policy",
    "icon",
    // What the capsule says it wants as limits; never an authority. On this
    // path nothing reads it: the component provider applies its own fixed
    // limits to every component.
    "resources",
    // The bundles this one needs, each named by CID: [`admit_bundle_manifest`]
    // refuses a requirement without a pin, and the start then holds every
    // pinned bundle to the checks it holds this one to. It is a condition on
    // the start and gives the capsule nothing: it adds nothing to its
    // ceiling, no grant is made, and it has no way to reach a pinned bundle
    // or its bytes.
    "requires",
    // The most this capsule may ever ask the Runtime for: each a resource
    // and its actions. They are its whole ceiling, held by the bridge. They
    // grant nothing: a request inside them is still put to the shell. The
    // manifest type's own rules for asks hold here as everywhere. A capsule
    // whose manifest has none is started sealed and can ask for nothing.
    "asks",
    "access",
];

/// Extra keys accepted only for a provider bundle.
pub const PROVIDER_BUNDLE_MANIFEST_KEYS: [&str; 2] = ["provides", "authority"];

/// What a bundle is, as a start by CID tells them apart by the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleKind {
    /// An admitted native provider, held inert until installation is supported.
    Provider,
    /// A signed in-process connection library (`elastos.carrier-library/v1`).
    /// Staged for owner review; never started as a stdio child or capsule.
    CarrierLibrary,
    /// An app component of the one contract: the only kind that runs.
    Program,
    /// Passive content: bytes that are described. It pins its viewer.
    Content,
    /// A viewer that is a web projection: a page. It pins its one program.
    Page,
}

impl BundleKind {
    /// Provider and connection-library bundles share the install/stage path.
    pub(crate) fn is_installable_provider(self) -> bool {
        matches!(self, Self::Provider | Self::CarrierLibrary)
    }
}

/// How a refusal names a kind.
pub fn kind_word(kind: BundleKind) -> &'static str {
    match kind {
        BundleKind::Provider => "a provider",
        BundleKind::CarrierLibrary => "a library provider",
        BundleKind::Program => "a program",
        BundleKind::Content => "content",
        BundleKind::Page => "a page",
    }
}

/// The refusal of a bundle whose kind its place does not allow: `found`
/// where `expected` must be, or `found` as the bundle asked for.
pub fn misplaced(found: BundleKind, expected: Option<BundleKind>) -> BundleRefusal {
    let found = kind_word(found);
    BundleRefusal::MemberKindRefused(match expected {
        Some(expected) => format!("{found} is pinned where {} must be", kind_word(expected)),
        None => format!("{found} is not started by its own CID"),
    })
}

/// The single authority projection consumed by later install and grant steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAuthoritySurface {
    pub needs: Vec<ManifestAsk>,
    pub provides: Option<String>,
    pub authority: Option<ProviderAuthority>,
}

#[rustfmt::skip]
impl BundleAuthoritySurface {
    pub(crate) fn provider_scheme(&self) -> anyhow::Result<&str> {
        let claim = self.provides.as_deref().ok_or_else(|| anyhow::anyhow!("provider scheme missing"))?;
        provides_names_a_scoped_resource(claim).map_err(anyhow::Error::msg)
    }
}

/// The manifest and the entrypoint of a bundle that a start by CID takes.
#[derive(Debug, Clone)]
pub struct AdmittedBundle {
    pub surface: BundleAuthoritySurface,
    pub manifest: CapsuleManifest,
    pub kind: BundleKind,
    /// The entrypoint's bytes as the walk read them: for a program, the
    /// component that may run.
    pub component: Vec<u8>,
    /// For content and for a page, every file the walk read, by its path in
    /// the bundle: a content launch serves its program's reads and its page's
    /// files from these and not from the store. Empty for a program or provider.
    pub files: BTreeMap<String, Vec<u8>>,
    /// The bundles the manifest pins: requirement name and CID text, in the
    /// manifest's order. Every requirement of the manifest is one of them.
    pub pins: Vec<(String, String)>,
}

pub fn ordinary_manifest(bytes: &[u8]) -> Result<CapsuleManifest, serde_json::Error> {
    let pinned = PinnedManifest::parse(bytes).map_err(|error| {
        let text = match error {
            PinnedManifestError::Unparsed(text) | PinnedManifestError::Invalid(text) => text,
            PinnedManifestError::Pin { code, requirement } => format!("{code}: {requirement}"),
        };
        serde_json::Error::custom(text)
    })?;
    // Admission carries the checked pins separately from the execution manifest.
    if pinned.pins().is_empty() {
        return serde_json::from_slice(bytes);
    }
    let mut unpinned: serde_json::Value = serde_json::from_slice(bytes)?;
    let requires = unpinned
        .get_mut("requires")
        .and_then(|it| it.as_array_mut());
    for requirement in requires.into_iter().flatten() {
        if let Some(requirement) = requirement.as_object_mut() {
            requirement.remove("cid");
        }
    }
    serde_json::from_value(unpinned)
}

const APP_NAME_RULE: &str = "an app's name may hold only letters, digits, dots, dashes and \
     underscores, starts with a letter or digit, and is at most 64 characters long";

pub(crate) fn plain_app_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Decide, from the walked bytes alone, whether a start by CID takes this
/// bundle's manifest. The order: every key as written is on
/// [`BUNDLE_MANIFEST_KEYS`] or the provider-only extension, before typed parsing; the
/// Runtime's reader of a manifest that may pin checks the pins and gives
/// them; [`ordinary_manifest`] is the one place the pins are then taken off
/// and the ordinary manifest type parses and validates what is left, so the
/// manifest that can start exists only beside its pins, in the value this
/// returns; it is passive content, a page that asks for nothing, an app
/// component of the one contract, or an inert native provider; its entrypoint is
/// one of the walked files; every requirement has a plain name and a pin.
/// Where each kind may sit is the start's to judge, not this function's.
/// Nothing is read from disk here. The start calls this only for a bundle
/// whose files recomputed to the CID asked for and whose signature was
/// accepted. (The walk before it has already parsed and validated the same
/// bytes once, with that same reader, for the bundle's name and the form of
/// its pins: see `Runtime::run_by_bundle`'s per-bundle checks.)
pub fn admit_bundle_manifest(bundle: &CheckedBundle) -> Result<AdmittedBundle, BundleRefusal> {
    admit_bundle_manifest_in(
        bundle,
        ManifestRelease::Standalone(std::marker::PhantomData),
    )
}

enum ManifestRelease<'a> {
    Standalone(std::marker::PhantomData<&'a ()>),
    #[cfg(unix)]
    Member(&'a crate::capsule_record::ReleasePins),
    /// Surface comparison for a provider the current release no longer names.
    #[cfg(unix)]
    PriorProvider,
}

fn admit_bundle_manifest_in(
    bundle: &CheckedBundle,
    release: ManifestRelease<'_>,
) -> Result<AdmittedBundle, BundleRefusal> {
    let invalid = BundleRefusal::ManifestInvalid;
    let bytes = bundle
        .entry(MANIFEST_FILE)
        .ok_or_else(|| invalid(format!("the bundle has no {MANIFEST_FILE}")))?;
    let keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
    let is_provider = keys.get("role").and_then(serde_json::Value::as_str) == Some("provider");
    if let Some(key) = keys.keys().find(|key| {
        !(BUNDLE_MANIFEST_KEYS.contains(&key.as_str())
            || is_provider && PROVIDER_BUNDLE_MANIFEST_KEYS.contains(&key.as_str()))
    }) {
        return Err(BundleRefusal::ManifestFieldRefused(key.clone()));
    }
    // The Runtime's one reader of pins judges them; it hands out no manifest.
    let pins = PinnedManifest::parse(bytes)
        .map_err(|error| match error {
            PinnedManifestError::Unparsed(why) | PinnedManifestError::Invalid(why) => invalid(why),
            PinnedManifestError::Pin { code, requirement } => {
                invalid(format!("{code}: requirement {requirement:?}"))
            }
        })?
        .pins()
        .to_vec();
    let manifest = ordinary_manifest(bytes).map_err(|error| invalid(error.to_string()))?;
    let carrier_library = manifest.role == CapsuleRole::Provider
        && manifest.capsule_type == CapsuleType::NativeProvider
        && manifest.execution == Some(CapsuleExecution::NativeProvider)
        && manifest.runtime_abi == Some(CapsuleRuntimeAbi::CarrierLibraryV1);
    let stdio_provider = manifest.role == CapsuleRole::Provider
        && manifest.capsule_type == CapsuleType::NativeProvider
        && manifest.execution == Some(CapsuleExecution::NativeProvider)
        && manifest.runtime_abi == Some(CapsuleRuntimeAbi::ProviderStdioV1);
    let native_provider = carrier_library || stdio_provider;
    if is_provider && !native_provider {
        return Err(BundleRefusal::NotAComponent(
            "provider shape is not native-provider".into(),
        ));
    }
    manifest.validate().map_err(invalid)?;
    // Home puts an app's name into its own sentences, and people choose by it.
    if manifest.role == CapsuleRole::App && !plain_app_name(&manifest.name) {
        return Err(invalid(APP_NAME_RULE.into()));
    }
    // An ask names something under its scheme. One that the bridge reads as
    // `scheme://*` covers the whole scheme: that is no ceiling, and this start
    // refuses it. The spelling decides, not what the matcher makes of it. (A
    // start from a folder is not held to this.)
    let mut asked = manifest.asks.iter().map(|ask| &ask.resource);
    if let Some(wide) = asked.find(|ask| normalize_resource_path(ask).ends_with("://*")) {
        return Err(BundleRefusal::AskTooWide(wide.clone()));
    }
    // The v2 Bus is taken by name only: `manifest.validate()` above is the
    // one rule for its WIT hash, and has already refused a wrong, missing or
    // upper-case one. Whether a v2 component may start is the start's call.
    let component_of_the_contract = manifest.role == CapsuleRole::App
        && manifest.capsule_type == CapsuleType::Wasm
        && manifest.runtime_abi == Some(CapsuleRuntimeAbi::ElastosComponentV1)
        && matches!(manifest.execution, None | Some(CapsuleExecution::Component))
        && matches!(
            manifest.bus_contract.as_deref(),
            None | Some(ELASTOS_BUS_V1_CONTRACT) | Some(ELASTOS_BUS_V2_CONTRACT)
        );
    // What this bundle is, by its manifest. Content is passive by the one
    // list of that condition, with one field excused: its requirement, which
    // pins its viewer; so it has no asks, and its entrypoint is a plain path.
    // A page is a viewer that is a web projection; it asks for nothing.
    // Whatever is neither is held to the program contract.
    let kind = if native_provider {
        let provides = manifest.provides.as_deref().unwrap_or_default();
        provides_names_a_scoped_resource(provides).map_err(invalid)?;
        // A stdio child must not squat on the home-connection claim. Only a
        // signed `elastos.carrier-library/v1` library may provide it.
        if stdio_provider && provides_is_carrier(provides) {
            return Err(BundleRefusal::NotAComponent(
                "elastos://carrier requires runtime_abi elastos.carrier-library/v1, not elastos.provider-stdio/v1"
                    .into(),
            ));
        }
        for ask in &manifest.asks {
            if ask_reaches_a_runtime_resource(&ask.resource) {
                return Err(invalid(ask_refusal(&ask.resource)));
            }
        }
        if carrier_library {
            BundleKind::CarrierLibrary
        } else {
            BundleKind::Provider
        }
    } else if manifest.role == CapsuleRole::Content {
        let mut active = manifest.active_fields().into_iter();
        if let Some(field) = active.find(|field| *field != "requires") {
            return Err(BundleRefusal::ContentNotPassive(field.to_string()));
        }
        elastos_common::validate_model_content_path(&manifest.entrypoint).map_err(invalid)?;
        BundleKind::Content
    } else if manifest.role == CapsuleRole::Viewer && manifest.is_runtime_projection() {
        if !manifest.asks.is_empty() {
            return Err(BundleRefusal::ManifestFieldRefused("asks".to_string()));
        }
        BundleKind::Page
    } else if component_of_the_contract {
        // Judged by the one spelling, so both names of a service meet the same rule.
        if let Some(ask) = manifest.asks.iter().find(|ask| {
            localhost::canonical_resource_name(&ask.resource).map_or(true, |name| {
                !ask_is_canonical(&name) || ask_matches_runtime_resource(&name)
            })
        }) {
            return Err(invalid(ask_refusal(&ask.resource)));
        }
        BundleKind::Program
    } else {
        return Err(BundleRefusal::NotAComponent(format!(
            "role {}, type {:?}, runtime_abi {:?}, execution {:?}, bus_contract {:?}",
            manifest.role.as_str(),
            manifest.capsule_type,
            manifest.runtime_abi,
            manifest.execution,
            manifest.bus_contract
        )));
    };
    if keys.contains_key("access") && (kind != BundleKind::Program || manifest.access.is_none()) {
        return Err(BundleRefusal::ManifestFieldRefused("access".into()));
    }
    let component = bundle.entry(&manifest.entrypoint).ok_or_else(|| {
        invalid(format!(
            "entrypoint {:?} is not a file of the bundle",
            manifest.entrypoint
        ))
    })?;
    let plain = |name: &str| {
        let plain_byte = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
        !matches!(name, "" | "." | "..") && name.bytes().all(plain_byte)
    };
    if let Some(odd) = manifest.requires.iter().find(|it| !plain(&it.name)) {
        return Err(BundleRefusal::RequirementNameInvalid(odd.name.clone()));
    }
    let external_outside = release_keeps_external_outside_edges(&release);
    let compared = name_only_provider_comparison(&release);
    let pins = manifest_edges(&manifest, kind, &pins, &release)?;
    let pinned = |name: &str| pins.iter().any(|(pin, _)| pin == name);
    if let Some(loose) = manifest.requires.iter().find(|requirement| {
        let named = pinned(&requirement.name);
        let external = external_outside && requirement.kind == RequirementKind::External;
        let superseded = compared && requirement.kind == RequirementKind::Capsule;
        !(named || external || superseded)
    }) {
        return Err(BundleRefusal::RequirementUnpinned(loose.name.clone()));
    }
    let walked = bundle.entries().iter();
    let files = match kind {
        BundleKind::Content | BundleKind::Page => walked
            .map(|it| (it.path.clone(), it.content.clone()))
            .collect(),
        BundleKind::Program | BundleKind::Provider | BundleKind::CarrierLibrary => BTreeMap::new(),
    };
    let installable = kind.is_installable_provider();
    let surface = BundleAuthoritySurface {
        needs: manifest.asks.clone(),
        provides: installable.then(|| manifest.provides.clone()).flatten(),
        authority: installable.then(|| manifest.authority.clone()).flatten(),
    };
    Ok(AdmittedBundle {
        surface,
        component: if installable {
            Vec::new()
        } else {
            component.to_vec()
        },
        manifest,
        kind,
        files,
        pins,
    })
}

fn release_keeps_external_outside_edges(release: &ManifestRelease<'_>) -> bool {
    match release {
        ManifestRelease::Standalone(_) => false,
        #[cfg(unix)]
        ManifestRelease::Member(_) => true,
        // The same external host row stays outside the capsule edges when the
        // provider is only being compared after its release row has moved.
        #[cfg(unix)]
        ManifestRelease::PriorProvider => true,
    }
}

fn name_only_provider_comparison(release: &ManifestRelease<'_>) -> bool {
    match release {
        ManifestRelease::Standalone(_) => false,
        #[cfg(unix)]
        ManifestRelease::Member(_) => false,
        #[cfg(unix)]
        ManifestRelease::PriorProvider => true,
    }
}

fn manifest_edges(
    manifest: &CapsuleManifest,
    kind: BundleKind,
    parsed: &[(String, String)],
    release: &ManifestRelease<'_>,
) -> Result<Vec<(String, String)>, BundleRefusal> {
    #[cfg(not(unix))]
    let _ = (manifest, kind);
    match release {
        ManifestRelease::Standalone(_) => Ok(parsed.to_vec()),
        #[cfg(unix)]
        ManifestRelease::Member(pins) => release_member_edges(manifest, kind, parsed, pins),
        #[cfg(unix)]
        ManifestRelease::PriorProvider => Ok(parsed.to_vec()),
    }
}

#[cfg(unix)]
fn release_member_edges(
    manifest: &CapsuleManifest,
    kind: BundleKind,
    parsed: &[(String, String)],
    pins: &crate::capsule_record::ReleasePins,
) -> Result<Vec<(String, String)>, BundleRefusal> {
    let external = manifest
        .requires
        .iter()
        .any(|requirement| requirement.kind == RequirementKind::External);
    if external && matches!(kind, BundleKind::Page | BundleKind::Program) {
        return Err(BundleRefusal::MemberKindRefused(
            "an external row cannot satisfy a page or core edge".into(),
        ));
    }
    let mut edges = Vec::new();
    for requirement in &manifest.requires {
        let is_external = requirement.kind == RequirementKind::External;
        let row = pins
            .resolve(&requirement.name, is_external)
            .map_err(|error| release_refusal(&requirement.name, &error))?;
        let explicit = parsed
            .iter()
            .filter(|(name, _)| name == &requirement.name)
            .map(|(_, cid)| cid.as_str());
        let signed = release_requirement_cid(pins, &row, is_external, explicit)?;
        if !is_external {
            edges.push((requirement.name.clone(), signed.to_owned()));
        }
    }
    Ok(edges)
}

/// The path rules of `ResourceId::normalize` (elastos-runtime
/// `capability/token.rs`): after the scheme, drop empty and `.` segments.
/// The ask guard uses it to tell a spelling the Runtime's own normalizer
/// rewrites from one it compares as written. A `..` segment stays: the
/// Runtime's own matcher keeps it too, and it covers no Runtime-owned name.
fn normalize_resource_path(resource: &str) -> String {
    match resource.find("://") {
        Some(scheme_end) => {
            let (scheme, rest) = resource.split_at(scheme_end + 3);
            let segments: Vec<&str> = rest
                .split('/')
                .filter(|segment| !segment.is_empty() && *segment != ".")
                .collect();
            format!("{scheme}{}", segments.join("/"))
        }
        None => resource.to_string(),
    }
}

/// Ask characters after the scheme separator. Query and fragment markers
/// have a separate guard so each parser boundary has a direct regression test.
fn ask_path_characters(rest: &str) -> bool {
    !rest.is_empty()
        && rest.split('/').all(|segment| segment != "..")
        && rest.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'-' | b'_' | b'.' | b'/' | b'*')
        })
}

fn ask_has_query_or_fragment(resource: &str) -> bool {
    resource.contains(['?', '#'])
}

fn ask_has_final_wildcard(rest: &str) -> bool {
    !rest.contains('*')
        || rest
            .strip_suffix("/*")
            .is_some_and(|base| !base.contains('*'))
}

pub(crate) fn ask_is_canonical(resource: &str) -> bool {
    if let Some(rest) = resource.strip_prefix("elastos://") {
        return rest != "*" && !rest.is_empty() && normalize_resource_path(resource) == resource;
    }
    let Some(rest) = resource.strip_prefix("localhost://") else {
        return false;
    };
    if rest.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return false;
    }
    localhost::rooted_localhost_uri(resource).as_deref() == Some(resource)
        || (localhost::parse_local_service_uri(resource).is_some()
            && !ask_has_query_or_fragment(rest)
            && ask_has_final_wildcard(rest))
}

fn ask_refusal(resource: &str) -> String {
    if resource
        .strip_prefix("localhost://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(localhost::is_elastos_network_name)
    {
        format!("ask {resource:?} requires elastos://")
    } else if ask_matches_runtime_resource(resource) {
        format!("ask {resource:?} names a resource reserved for Runtime")
    } else {
        format!("ask {resource:?} must use a canonical resource name")
    }
}

/// The Runtime backend predicate owns backend names. Localhost storage belongs
/// to the Runtime at the elastos root, including all descendants. Canonical,
/// lowercase asks make this comparison independent of filesystem case rules.
fn ask_reaches_a_runtime_resource(resource: &str) -> bool {
    if ask_has_query_or_fragment(resource) {
        return true;
    }
    let Some(rest) = resource
        .strip_prefix("elastos://")
        .or_else(|| resource.strip_prefix("localhost://"))
    else {
        return true;
    };
    if !ask_path_characters(rest) || !ask_has_final_wildcard(rest) || !ask_is_canonical(resource) {
        return true;
    }
    ask_matches_runtime_resource(resource)
}

pub(crate) fn ask_matches_runtime_resource(resource: &str) -> bool {
    if localhost::is_system_only_backend_resource(resource) {
        return true;
    }
    resource.strip_prefix("localhost://").is_some_and(|rest| {
        let name = rest.split('/').next().unwrap_or_default();
        name == "*" || name.eq_ignore_ascii_case("elastos")
    })
}

/// Admission and installation must agree on the single name a provider owns.
/// Keep the signed spelling on the surface, including a legacy service alias.
fn provides_names_a_scoped_resource(provides: &str) -> Result<&str, String> {
    let invalid = || format!("provides {provides:?} must name one service, with an optional /*");
    let rest = provides
        .strip_prefix("localhost://")
        .or_else(|| provides.strip_prefix("elastos://"))
        .ok_or_else(invalid)?;
    let name = rest.strip_suffix("/*").unwrap_or(rest);
    if localhost::is_localhost_root_name(name) {
        return Err(format!("provides {provides:?} names a Home folder"));
    }
    if provides.starts_with("localhost://") && localhost::is_elastos_network_name(name) {
        return Err(format!("provides {provides:?} requires elastos://"));
    }
    if !provider_name_grammar(name) {
        return Err(invalid());
    }
    if localhost::is_system_only_backend_resource(provides) {
        return Err(format!("provides {provides:?} names a system-only service"));
    }
    if elastos_runtime::provider::scheme_is_reserved(name) {
        return Err(format!("provider_scheme_reserved: {name}"));
    }
    if !provides_is_carrier(provides)
        && localhost::parse_local_service_uri(&localhost::canonicalize_resource_uri(provides))
            .is_none()
    {
        return Err(invalid());
    }
    Ok(name)
}

/// The provider-name grammar of the provides allowlist: one lowercase ASCII
/// name, `[a-z][a-z0-9-]{0,62}`.
fn provider_name_grammar(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 63
        && matches!(chars.next(), Some(first) if first.is_ascii_lowercase())
        && chars.all(|rest| rest.is_ascii_lowercase() || rest.is_ascii_digit() || rest == '-')
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
    use elastos_runtime::capability::ResourceId;
    use sha2::{Digest, Sha256};

    // The strict manifest reader refuses external pins. Exercise the release
    // checks directly so neither can discard a pin supplied at its boundary.
    #[cfg(unix)]
    #[test]
    fn external_cid_must_match_the_signed_platform_row() {
        use crate::setup::release_closure_tests::{closure_manifest, signed_closure_with_seed};

        let (_home, admission, _) = signed_closure_with_seed(&[], &[], &[], Some([71; 32]));
        let pins = admission.pins.as_deref().unwrap();
        let row = pins.resolve("kubo", true).unwrap();
        let signed = row.info().cid.as_deref().unwrap();
        assert_ne!(signed, CID_A);
        let mut value = closure_manifest("edge", &[]);
        value["requires"] = serde_json::json!([{"name":"kubo","kind":"external"}]);
        let manifest = serde_json::from_value(value.clone()).unwrap();
        for cid in [signed, CID_A] {
            let parsed = [("kubo".to_owned(), cid.to_owned())];
            let edges = release_member_edges(&manifest, BundleKind::Content, &parsed, pins);
            value["requires"][0]["cid"] = cid.into();
            let closure = requirement_pins(
                &serde_json::to_vec(&value).unwrap(),
                RequirementRelease::Pins(pins),
                false,
            );
            if cid == signed {
                assert!(edges.unwrap().is_empty());
                assert!(closure.unwrap().is_empty());
            } else {
                for error in [edges.err(), closure.err()] {
                    let error = error.expect("accepted the wrong external CID");
                    assert_eq!(error.code(), "bundle_requirement_mismatch");
                    let text = error.to_string();
                    assert!(text.contains(cid) && text.contains(signed), "{text}");
                }
            }
        }
    }

    // These launch fixtures each run on their own current-thread executor.
    #[cfg(unix)]
    thread_local!(pub(crate) static DECISIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

    #[test]
    fn provider_ask_allowlist_guards() {
        assert!(ask_path_characters("network/a_1-b.c/*"));
        for rest in [
            "",
            "foo/../net/*",
            "network x",
            "network\nx",
            "network\tx",
            "Network",
            "K",
            "ſ",
            "ı",
            "network%2fhttp",
            "network:80",
            "user@net",
            "[::1]",
            "net?x",
            "net#x",
        ] {
            assert!(!ask_path_characters(rest), "{rest:?}");
        }
        for resource in ["elastos://net?x", "elastos://net#x"] {
            assert!(ask_has_query_or_fragment(resource), "{resource}");
        }
        for rest in [
            "network/a*b",
            "network/*/x",
            "network/**",
            "network/*/*",
            "*",
        ] {
            assert!(!ask_has_final_wildcard(rest), "{rest}");
        }
        for rest in ["network", "network/*"] {
            assert!(ask_has_final_wildcard(rest), "{rest}");
        }
        for resource in [
            "elastos:///network/*",
            "elastos://./network/*",
            "elastos://network/",
            "elastos://network/.",
            "localhost:// users/*",
            "localhost://users/",
            "localhost:///users",
            "https://example/path",
        ] {
            assert!(!ask_is_canonical(resource), "{resource}");
        }
        // Pin the private ResourceId normalizer to its public matcher. The
        // local canonical spelling must match the exact Runtime resource.
        for raw in [
            "elastos:///network/*",
            "elastos://./network/*",
            "elastos://network/",
            "elastos://network/.",
        ] {
            let normalized = normalize_resource_path(raw);
            assert_ne!(normalized, raw);
            assert!(ResourceId::new(&normalized).matches(&ResourceId::new(raw)));
        }
        for resource in ["elastos://network", "elastos://network/*"] {
            assert!(!ask_reaches_a_runtime_resource(resource), "{resource}");
        }
        assert!(ask_is_canonical("localhost://Users/photos"));
        assert!(ask_is_canonical("elastos://network/http"));
        for resource in [
            "localhost://*",
            "localhost://elastos",
            "localhost://elastos/systemservices/publisher",
            "localhost://elastos/*",
            "localhost://elastos/systemservices/*",
            "elastos://net",
            "elastos://net/http",
            "elastos://net/*",
        ] {
            assert!(ask_matches_runtime_resource(resource), "{resource}");
        }
        for resource in [
            "elastos://network",
            "elastos://network/*",
            "localhost://users/photos",
            "localhost://users/photos/*",
        ] {
            assert!(!ask_matches_runtime_resource(resource), "{resource}");
        }
        for name in [
            "0a",
            "-a",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(!provider_name_grammar(name), "{name}");
        }
        assert!(provider_name_grammar(&"a".repeat(63)));
    }

    fn ns1_folder(provides: Option<&str>, ask: &str) -> tempfile::TempDir {
        let mut manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "demo", "version": "0.1.0",
            "role": "app", "type": "wasm", "execution": "component",
            "runtime_abi": "elastos.component/v1", "entrypoint": "demo.wasm",
            "asks": [{"resource": ask, "actions": ["read"]}]
        });
        if let Some(claim) = provides {
            manifest["role"] = "provider".into();
            manifest["type"] = "native-provider".into();
            manifest["execution"] = "native-provider".into();
            manifest["runtime_abi"] = match claim {
                "elastos://carrier" | "elastos://carrier/*" => "elastos.carrier-library/v1",
                _ => "elastos.provider-stdio/v1",
            }
            .into();
            manifest["provides"] = claim.into();
            manifest["authority"] = serde_json::json!({
                "reason": "Serve demo files", "audit_events": ["demo.read"],
                "capabilities": [{"resource": claim, "actions": ["read"], "operations": ["get"]}]
            });
        } else {
            manifest["bus_contract"] = ELASTOS_BUS_V1_CONTRACT.into();
            manifest["wit_world_sha256"] = elastos_common::elastos_bus_v1_wit_sha256().into();
        }
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
        std::fs::write(folder.path().join("demo.wasm"), b"demo").unwrap();
        folder
    }

    /// Home puts an app's name into its own sentences, so a name is one plain
    /// word. Every app of the release keeps to it.
    #[test]
    fn an_apps_name_is_one_plain_word() {
        let admit = |name: &str| {
            let folder = ns1_folder(None, "elastos://demo/read");
            let path = folder.path().join(MANIFEST_FILE);
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            manifest["name"] = name.into();
            std::fs::write(&path, manifest.to_string()).unwrap();
            admit_bundle_manifest(
                &walk_folder(folder.path(), BUNDLE_WALK_BUDGET)
                    .unwrap()
                    .bundle,
            )
        };
        let longest = "a".repeat(64);
        for name in ["a", "7up", "notes-app", "Notes.2_x", &longest] {
            assert_eq!(admit(name).unwrap().manifest.name, name);
        }
        let too_long = "a".repeat(65);
        for name in [
            "-notes",
            ".notes",
            "_notes",
            " notes",
            "notes ",
            "my notes",
            "notes\n",
            "notes/app",
            "n\u{f6}tes",
            "notes\" (publisher key 1111)",
            &too_long,
        ] {
            let refused = admit(name).unwrap_err().to_string();
            assert!(refused.contains(APP_NAME_RULE), "{name:?}: {refused}");
        }
        let capsules = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../capsules");
        let mut apps = 0;
        for entry in std::fs::read_dir(capsules).unwrap() {
            let Ok(bytes) = std::fs::read(entry.unwrap().path().join(MANIFEST_FILE)) else {
                continue;
            };
            let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if manifest["role"] == "app" {
                let name = manifest["name"].as_str().unwrap();
                assert!(plain_app_name(name), "{name}");
                apps += 1;
            }
        }
        assert!(apps > 10, "only {apps} apps were read");
    }

    fn ns1_admit(provides: Option<&str>, ask: &str) -> Result<AdmittedBundle, BundleRefusal> {
        let folder = ns1_folder(provides, ask);
        admit_bundle_manifest(&walk_folder(folder.path(), BUNDLE_WALK_BUDGET)?.bundle)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ns1_signed_stage_checks_namespace_before_writing() {
        let publisher = key(32);
        let public = publisher.verifying_key();
        let config = publisher_row(
            &did(&public),
            &crate::publisher_key::fingerprint(&public),
            1_700_000_000,
        );
        let (runtime, home) = open_home(&config).await;
        let data = home.path().join("data");
        let signature = home.path().join("offer.sig.json");
        for (claim, ask) in [
            ("localhost://users/*", "localhost://inbox"),
            ("localhost://chain/*", "localhost://inbox"),
            ("localhost://demo-service/*", "localhost://peer/*"),
            ("localhost://demo-service/*", "localhost://ipfs/*"),
        ] {
            let source = ns1_folder(Some(claim), ask);
            let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
            std::fs::write(&signature, signed(&cid, &publisher)).unwrap();
            let err = crate::stage_cmd::stage_bundle(&runtime, &data, source.path(), &signature)
                .await
                .unwrap_err();
            assert_eq!(err.code(), "bundle_manifest_invalid", "{claim} {ask}");
            assert!(!data.exists(), "{claim} {ask}");
        }
        let source = ns1_folder(Some("localhost://demo-service/*"), "elastos://inbox");
        let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
        std::fs::write(&signature, signed(&cid, &publisher)).unwrap();
        let staged = crate::stage_cmd::stage_bundle(&runtime, &data, source.path(), &signature)
            .await
            .unwrap();
        assert!(staged.files_written);
        let pending = crate::provider_install::pending(&data).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].scheme, "demo-service");
        assert_eq!(pending[0].bundle_cid, cid);
        assert_eq!(pending[0].asks, ["elastos://inbox (read)"]);
    }

    #[test]
    fn ns1_bundle_admission_accepts_localhost_local_services() {
        for claim in [
            "localhost://demo-service/*",
            "localhost://demo-service",
            "elastos://demo-service/*",
            "elastos://demo-service",
        ] {
            let result = ns1_admit(Some(claim), "elastos://other-service/*");
            assert!(result.is_ok(), "{claim}: {result:?}");
            assert_eq!(
                result.unwrap().surface.provider_scheme().unwrap(),
                "demo-service"
            );
        }
        for claim in [
            "localhost://Users/*",
            "localhost://users/*",
            "localhost://chain/*",
        ] {
            assert_eq!(
                ns1_admit(Some(claim), "elastos://other-service/*")
                    .unwrap_err()
                    .code(),
                "bundle_manifest_invalid",
                "{claim}"
            );
        }
    }

    #[test]
    fn ns1_provider_asks() {
        let result = ns1_admit(
            Some("elastos://demo-service/*"),
            "localhost://other-service/*",
        );
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn ns1_app_asks() {
        let result = ns1_admit(None, "localhost://demo-service/*");
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            ns1_admit(None, "localhost://ipfs/*").unwrap_err().code(),
            "bundle_walk_manifest_invalid"
        );
        assert_eq!(
            ns1_admit(None, "localhost://chain/*").unwrap_err().code(),
            "bundle_manifest_invalid"
        );
    }

    #[test]
    fn ns1_home_root_claims() {
        for name in localhost::ALL_ROOTS {
            for scheme in ["localhost", "elastos"] {
                let claim = format!("{scheme}://{}/*", name.to_ascii_lowercase());
                let err = ns1_admit(Some(&claim), "elastos://other").unwrap_err();
                assert_eq!(
                    err,
                    BundleRefusal::ManifestInvalid(format!(
                        "provides {claim:?} names a Home folder"
                    ))
                );
            }
        }
    }

    #[test]
    fn ns1_peer_and_chain_claims() {
        for name in localhost::ELASTOS_NETWORK_NAMES {
            let claim = format!("localhost://{name}/*");
            let err = ns1_admit(Some(&claim), "elastos://other").unwrap_err();
            assert_eq!(
                err,
                BundleRefusal::ManifestInvalid(format!("provides {claim:?} requires elastos://"))
            );
            assert!(!ask_is_canonical(&claim));
            for provider in [None, Some("elastos://demo-service/*")] {
                assert_eq!(
                    ns1_admit(provider, &claim).unwrap_err(),
                    BundleRefusal::ManifestInvalid(format!("ask {claim:?} requires elastos://"))
                );
            }
        }
    }

    #[test]
    fn ns1_claim_guards() {
        for claim in [
            "localhost://*",
            "localhost://",
            "localhost://demo/",
            "localhost://demo///*",
            "localhost://demo/.",
            "localhost://demo/../x",
            "localhost://demo?x",
            "localhost://demo#x",
            "localhost://[::1]",
            "localhost://demoService",
            "localhost://DEMO",
            "localhost://WebSpaces/*",
            "localhost://ipfs/*",
            "elastos://kubo",
            "localhost://gateway",
            "localhost://demo/extra",
            &format!("localhost://{CID_A}"),
            &format!("elastos://{CID_A}"),
            &format!("localhost://{}", "a".repeat(64)),
        ] {
            assert_eq!(
                ns1_admit(Some(claim), "elastos://other")
                    .unwrap_err()
                    .code(),
                "bundle_manifest_invalid",
                "{claim}"
            );
        }
        for suffix in ["", "/*"] {
            let claim = format!("elastos://carrier{suffix}");
            assert!(provides_is_carrier(&claim));
            assert!(ns1_admit(Some(&claim), "elastos://other").is_ok());
            assert!(!provides_is_carrier(&format!(
                "localhost://carrier{suffix}"
            )));
        }
    }

    #[test]
    fn ns1_ask_guards() {
        for ask in [
            "localhost://*",
            "elastos://*",
            "localhost://chain/*",
            "localhost://peer",
            "localhost://demo//file",
            "localhost://demo/./file",
            "localhost://demo/../file",
            "localhost://demo/a?x",
            "localhost://demo/a#x",
            "localhost://demo/*/x",
            "localhost://Users/../Public",
            "elastos://",
        ] {
            assert!(!ask_is_canonical(ask), "{ask}");
        }
        for ask in [
            "localhost://ElAsToS",
            "localhost://ElastOS/*",
            "localhost://ELASTOS/shared",
            "localhost://ipfs/*",
            "elastos://IPFS/*",
        ] {
            assert!(ask_matches_runtime_resource(ask), "{ask}");
        }
        for ask in ["localhost://ElastOS/*", "localhost://demo/a#x"] {
            assert_eq!(
                ns1_admit(None, ask).unwrap_err().code(),
                "bundle_manifest_invalid"
            );
        }
        for ask in [
            "localhost://Users/My files: 📷",
            "localhost://demo-service",
            "localhost://demo-service/*",
            "elastos://demo-service/*",
            "elastos://chain/*",
            "elastos://peer/*",
        ] {
            assert!(ask_is_canonical(ask), "{ask}");
            assert_eq!(ns1_admit(None, ask).unwrap().surface.needs[0].resource, ask);
        }
    }

    /// A CID recorded by the lab for one of its fixtures (`web-app`); the
    /// tests here need a well-formed CID, not that bundle.
    pub(crate) const CID_A: &str = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";
    /// Another of the lab's recorded CIDs (`agent-host`).
    pub(crate) const CID_B: &str = "bafybeicesxlwcolv5hifwotsyafyyaclaq23gyzwl7esuvhwlownrhatym";

    pub(crate) fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn a_cycle_and_a_depth_six_diamond_are_the_same_refusal() {
        let cycle = judge_closure(
            "X",
            "X",
            vec![("A".to_string(), "A".to_string(), ())],
            (),
            |_, _, pin, _| match pin {
                "A" => Ok(vec![("X".to_string(), "X".to_string(), ())]),
                "X" => Ok(vec![("A".to_string(), "A".to_string(), ())]),
                _ => Ok(Vec::new()),
            },
        )
        .unwrap_err();
        assert_eq!(
            cycle.to_string(),
            "bundle_closure_too_deep: a pin sits below depth 4 (requirement X)"
        );
        // R -> X -> Y -> Z, and R -> A -> B -> X. X is met again at depth 4,
        // so Y is measured at depth 5. Z would sit at depth 6.
        let pins = [
            ("X", vec![("Y", "Y")]),
            ("Y", vec![("Z", "Z")]),
            ("A", vec![("B", "B")]),
            ("B", vec![("X", "X")]),
        ];
        let diamond = judge_closure(
            "R",
            "R",
            vec![
                ("X".to_string(), "X".to_string(), ()),
                ("A".to_string(), "A".to_string(), ()),
            ],
            (),
            |_, _, pin, _| {
                let children = pins
                    .iter()
                    .find(|(name, _)| *name == pin)
                    .map(|(_, children)| children.as_slice())
                    .unwrap_or(&[]);
                Ok(children
                    .iter()
                    .map(|(name, child)| (name.to_string(), child.to_string(), ()))
                    .collect())
            },
        )
        .unwrap_err();
        assert_eq!(
            diamond.to_string(),
            "bundle_closure_too_deep: a pin sits below depth 4 (requirement Y)"
        );
        assert_eq!(cycle.code(), diamond.code());
        let runtime = include_str!("runtime.rs");
        assert!(runtime.contains("judge_closure("));
        assert!(!runtime.contains("seen.get_mut"));
        let old_walker = ["fn follow", "_pin("].concat();
        assert!(!include_str!("bundle_admission.rs").contains(&old_walker));
    }

    /// The archive guard sees a Carrier whose manifest pins a dependency.
    #[cfg(unix)]
    #[test]
    fn a_pinned_carrier_manifest_is_still_a_carrier() {
        let mut manifest = serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": "carrier",
            "version": "0.1.0",
            "role": "provider",
            "type": "native-provider",
            "execution": "native-provider",
            "runtime_abi": "elastos.provider-stdio/v1",
            "entrypoint": "app.component.wasm",
            "provides": "elastos://carrier",
            "asks": [{"resource": "elastos://test/bus/probe", "actions": ["read"]}],
            "authority": {
                "reason": "Serve the Carrier",
                "capabilities": [{
                    "resource": "elastos://carrier/*",
                    "actions": ["read"],
                    "operations": ["get"]
                }],
                "audit_events": ["carrier.read"]
            }
        });
        let plain = serde_json::to_vec(&manifest).unwrap();
        assert!(manifest_bytes_are_carrier(&plain));
        manifest["requires"] = serde_json::json!([{
            "name": "needed",
            "kind": "capsule",
            "cid": CID_A
        }]);
        let pinned = serde_json::to_vec(&manifest).unwrap();
        let metadata: CapsuleManifest = serde_json::from_slice(&pinned).unwrap();
        assert_eq!(metadata.requires[0].cid.as_deref(), Some(CID_A));
        assert!(
            manifest_bytes_are_carrier(&pinned),
            "a pin must not hide a Carrier from the archive record guard"
        );
    }

    #[test]
    fn record_manifest_preserves_the_parse_error() {
        let bytes = br#"{"requires":[{"name":"dep","kind":"capsule","cid":123}]}"#;
        let cause = ordinary_manifest(bytes).unwrap_err();
        assert_eq!(
            record_manifest(Some(bytes)).unwrap_err().to_string(),
            format!("bundle_manifest_invalid: {cause}")
        );
        assert_eq!(
            record_manifest(None).unwrap_err().to_string(),
            "bundle_record_unparsed: the bundle has no capsule.json"
        );
    }

    #[test]
    fn ordinary_manifest_refuses_a_bad_pin_before_it_strips_one() {
        let numeric = br#"{"requires":[{"name":"dep","kind":"capsule","cid":123}]}"#;
        let error = ordinary_manifest(numeric).unwrap_err().to_string();
        assert!(error.contains("dep"), "{error}");
        let repeated = format!(
            r#"{{"name":"n","name":"n","schema":"elastos.capsule/v1","version":"0.1.0","role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin","requires":[{{"name":"dep","kind":"capsule","cid":"{CID_A}"}}]}}"#
        );
        assert!(ordinary_manifest(repeated.as_bytes()).is_err());
    }

    pub(crate) fn did(key: &VerifyingKey) -> String {
        crate::crypto::encode_did_key(key).expect("did:key")
    }

    /// The steps the signature check has taken since the last call, in order.
    pub(crate) fn take_signature_check_work() -> Vec<&'static str> {
        SIGNATURE_CHECK_WORK.with(|work| std::mem::take(&mut *work.borrow_mut()))
    }

    /// A signature made here by hand, not by the server's signer: the
    /// SHA-256 of the domain, one zero byte and the payload, signed.
    pub(crate) fn sign_by_hand(key: &SigningKey, domain: &str, payload: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(domain.as_bytes());
        hasher.update([0u8]);
        hasher.update(payload.as_bytes());
        hex::encode(key.sign(&hasher.finalize()).to_bytes())
    }

    fn record_component() -> Vec<u8> {
        let mut types = wasm_encoder::TypeSection::new();
        types.ty().function([], [wasm_encoder::ValType::I32]);
        let mut module = wasm_encoder::Module::new();
        module.section(&types);
        let mut component = wasm_encoder::Component::new();
        component.section(&wasm_encoder::ModuleSection(&module));
        component.finish()
    }

    pub(crate) fn signed_record(module: &[u8], name: &str, signer: &SigningKey) -> Vec<u8> {
        let mut record = serde_json::json!({
            "creator_did": did(&signer.verifying_key()), "dependencies": [],
            "module_sha256": hex::encode(Sha256::digest(module)),
            "name": name, "schema": "elastos.module.v1"
        });
        record["signature"] = sign_by_hand(signer, "elastos.module.v1", &record.to_string()).into();
        serde_json::to_vec(&record).unwrap()
    }

    pub(crate) fn embed_record(mut component: Vec<u8>, record: &[u8]) -> Vec<u8> {
        use wasm_encoder::Encode;
        component.push(0);
        wasm_encoder::CustomSection {
            name: "elastos.module.v1".into(),
            data: record.into(),
        }
        .encode(&mut component);
        component
    }

    fn record_bundle(component: &[u8], external: Option<&[u8]>) -> CheckedBundle {
        let folder = ns1_folder(None, "elastos://inbox");
        std::fs::write(folder.path().join("demo.wasm"), component).unwrap();
        if let Some(record) = external {
            std::fs::write(folder.path().join(MODULE_RECORD_FILE), record).unwrap();
        }
        walk_folder(folder.path(), BUNDLE_WALK_BUDGET)
            .unwrap()
            .bundle
    }

    #[test]
    fn admit_module_record_refuses_tampered_embedded_module_record_section() {
        let signer = key(27);
        let signer_did = did(&signer.verifying_key());
        let mut component = record_component();
        let record = signed_record(&component, "demo", &signer);
        // Change the inner function result from i32 to i64. Both components are valid.
        *component.last_mut().unwrap() = 0x7e;
        let bundle = record_bundle(&embed_record(component, &record), None);
        assert_eq!(
            admit_module_record(&bundle, &signer_did).map(|_| ()),
            Err(BundleRefusal::RecordHashMismatch)
        );
    }

    fn check_records(binary: &[u8], external: Option<&[u8]>) -> Result<(), BundleRefusal> {
        let bundle = record_bundle(binary, external);
        admit_module_record(&bundle, &did(&key(27).verifying_key())).map(|parts| {
            assert!(parts.is_none(), "this app has no parts");
        })
    }

    fn forged_record(component: &[u8]) -> Vec<u8> {
        let valid = signed_record(component, "demo", &key(27));
        let mut record: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        record["signature"] = "00".repeat(64).into();
        serde_json::to_vec(&record).unwrap()
    }

    #[test]
    fn admit_module_record_refuses_forged_embedded_signature() {
        let component = record_component();
        let forged = forged_record(&component);
        let result = check_records(&embed_record(component, &forged), None);
        assert_eq!(
            result,
            Err(BundleRefusal::RecordUnparsed(
                "bad signature in elastos.module.v1".into()
            ))
        );
    }

    #[test]
    fn admit_module_record_refuses_forged_external_signature() {
        let component = record_component();
        let forged = forged_record(&component);
        let valid = signed_record(&component, "demo", &key(27));
        let embedded = embed_record(component.clone(), &valid);
        for (bytes, why) in [
            (&component, "bad signature in record.json"),
            (&embedded, RECORD_TWICE),
        ] {
            let result = check_records(bytes, Some(&forged));
            assert_eq!(result, Err(BundleRefusal::RecordUnparsed(why.into())));
        }
    }

    #[test]
    fn admit_module_record_refuses_a_second_valid_record() {
        let component = record_component();
        let embedded = signed_record(&component, "demo", &key(27));
        let other = signed_record(&component, "another", &key(27));
        let app = embed_record(component, &embedded);
        for beside in [&embedded, &other] {
            let result = check_records(&app, Some(beside));
            let twice = BundleRefusal::RecordUnparsed(RECORD_TWICE.into());
            assert_eq!(result, Err(twice));
        }
    }

    #[test]
    fn admit_module_record_verifies_the_record_inside_once() {
        let component = record_component();
        let record = signed_record(&component, "demo", &key(27));
        let embedded = embed_record(component, &record);
        take_signature_check_work();
        assert_eq!(check_records(&embedded, None), Ok(()));
        assert_eq!(
            take_signature_check_work(),
            ["split module", "verify record"]
        );
    }

    #[test]
    fn admit_module_record_refuses_matching_forged_records() {
        let component = record_component();
        let forged = forged_record(&component);
        let embedded = embed_record(component, &forged);
        assert_eq!(
            check_records(&embedded, Some(&forged)),
            Err(BundleRefusal::RecordUnparsed(
                "bad signature in elastos.module.v1".into()
            ))
        );
    }

    #[test]
    fn admit_module_record_accepts_a_record_inside_or_beside_or_neither() {
        let component = record_component();
        let record = signed_record(&component, "DemoModules_v1.2", &key(27));
        let embedded = embed_record(component.clone(), &record);
        for bytes in [&component, &embedded] {
            assert_eq!(check_records(bytes, None), Ok(()));
        }
        assert_eq!(check_records(&component, Some(&record)), Ok(()));
    }

    #[test]
    fn admit_module_record_checks_the_creator_against_the_bundle_signer() {
        let component = record_component();
        let other = signed_record(&component, "demo", &key(28));
        let mut invalid: serde_json::Value = serde_json::from_slice(&other).unwrap();
        invalid["creator_did"] = "invalid".into();
        for record in [other, serde_json::to_vec(&invalid).unwrap()] {
            let result = check_records(&embed_record(component.clone(), &record), None);
            assert_eq!(result, Err(BundleRefusal::RecordCreatorMismatch));
        }
    }

    #[test]
    fn admit_module_record_refuses_malformed_duplicate_and_oversize_sections() {
        let component = record_component();
        let record = signed_record(&component, "demo", &key(27));
        let embedded = embed_record(component.clone(), &record);
        let mut truncated = embedded.clone();
        truncated.pop();
        let duplicate = embed_record(embedded, &record);
        assert!(matches!(
            check_records(&truncated, None),
            Err(BundleRefusal::NotAComponent(_))
        ));
        for (bytes, reason) in [
            (duplicate, "duplicate elastos.module.v1 custom section"),
            (embed_record(component.clone(), b"{"), "record refused"),
            (embed_record(component, &[0; 8193]), "oversize record"),
        ] {
            let result = check_records(&bytes, None);
            let reason = format!("{reason} in elastos.module.v1");
            assert_eq!(result, Err(BundleRefusal::RecordUnparsed(reason)));
        }
    }

    /// Dropping the size check in `claimed_creator` parses the second record.
    #[test]
    fn an_unverified_record_over_the_limit_is_not_parsed() {
        let named = |room: usize| {
            let mut record = br#"{"creator_did":"did:key:someone"}"#.to_vec();
            record.resize(room, b' ');
            claimed_creator(&embed_record(record_component(), &record))
        };
        let limit = elastos_module_record::MAX_RECORD_BYTES;
        assert_eq!(named(limit).as_deref(), Some("did:key:someone"));
        assert_eq!(named(limit + 1), None);
    }

    /// A program that cannot be parsed to its end is refused at admission,
    /// with a record and without one.
    #[test]
    fn a_program_that_does_not_parse_is_refused() {
        let component = record_component();
        let record = signed_record(&component, "demo", &key(27));
        let embedded = embed_record(component.clone(), &record);
        for broken in [
            &b"\0asm"[..],
            &component[..component.len() - 1],
            &embedded[..embedded.len() - record.len()],
        ] {
            let result = check_records(broken, None);
            assert!(matches!(result, Err(BundleRefusal::NotAComponent(_))));
        }
    }

    #[test]
    fn admit_module_record_hash_error_covers_both_record_locations() {
        assert_eq!(
            BundleRefusal::RecordHashMismatch.to_string(),
            "bundle_record_hash_mismatch: the module record names different entrypoint bytes"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn admit_module_record_stops_staging_before_any_write() {
        let publisher = key(27);
        let public = publisher.verifying_key();
        let config = publisher_row(
            &did(&public),
            &crate::publisher_key::fingerprint(&public),
            1_700_000_000,
        );
        let (runtime, home) = open_home(&config).await;
        let data = home.path().join("new-home");
        let source = ns1_folder(None, "elastos://inbox");
        let component = record_component();
        let forged = forged_record(&component);
        let bytes = embed_record(component, &forged);
        std::fs::write(source.path().join("demo.wasm"), bytes).unwrap();
        let id = crate::stage_cmd::bundle_cid(source.path()).unwrap();
        let signature = bundle_signature_path(home.path(), &cid(&id));
        std::fs::create_dir_all(signature.parent().unwrap()).unwrap();
        std::fs::write(&signature, signed(&id, &publisher)).unwrap();
        let err = crate::stage_cmd::stage_bundle(&runtime, &data, source.path(), &signature)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            BundleRefusal::RecordUnparsed("bad signature in elastos.module.v1".into())
        );
        assert!(!data.exists());

        let policy = AdmissionPolicy::Trusted {
            trust: &trusting(&[&publisher]),
            expected_cid: None,
        };
        let walked = walk_folder(source.path(), BUNDLE_WALK_BUDGET).unwrap();
        let folder = CapsuleSource::HeldWalk(source.path(), Box::new(walked));
        let error = admit_capsule(home.path(), folder, policy, BUNDLE_WALK_BUDGET, home.path())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            BundleRefusal::RecordUnparsed("bad signature in elastos.module.v1".into())
        );
    }

    pub(crate) fn file_for(cid: &str, signer: &str, signature: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "schema": BUNDLE_SIGNATURE_SCHEMA,
            "cid": cid,
            "signer_did": signer,
            "signature": signature,
        }))
        .expect("json")
    }

    pub(crate) fn signed(cid: &str, key: &SigningKey) -> Vec<u8> {
        file_for(
            cid,
            &did(&key.verifying_key()),
            &sign_by_hand(key, BUNDLE_SIGNATURE_DOMAIN, cid),
        )
    }

    fn trusting(keys: &[&SigningKey]) -> SignatureVerifier {
        let mut verifier = SignatureVerifier::new();
        for key in keys {
            verifier.add_trusted_key(key.verifying_key()).expect("key");
        }
        verifier
    }

    fn cid(text: &str) -> LabCid {
        text.parse().expect("a recorded CID")
    }

    /// The check on a file that holds `file`, or on a path where no file is;
    /// its answer's signer. The bytes it hands back are the file's.
    fn check(
        file: Option<&[u8]>,
        cid_text: &str,
        verifier: &SignatureVerifier,
    ) -> Result<String, BundleRefusal> {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("offered.sig.json");
        if let Some(bytes) = file {
            std::fs::write(&path, bytes).expect("write the signature file");
        }
        let accepted = check_bundle_signature(&path, &cid(cid_text), verifier)?;
        assert_eq!(Some(accepted.file.as_slice()), file);
        Ok(accepted.signer_did)
    }

    #[cfg(unix)]
    #[test]
    fn canonical_signature_path_names_a_lab_cid_and_an_archive_cid() {
        let root = std::path::Path::new("home");
        let lab_cid: elastos_bundle_identity::LabCid = CID_A.parse().expect("lab cid");
        assert_eq!(
            canonical_signature_path(root, CID_A).expect("lab signature path"),
            bundle_signature_path(root, &lab_cid)
        );
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, &[0xab; 32]).expect("sha2-256");
        let raw = cid::Cid::new_v1(0x55, hash).to_string();
        assert!(
            raw.parse::<elastos_bundle_identity::LabCid>().is_err(),
            "{raw}"
        );
        let archived = canonical_signature_path(root, &raw).expect("raw archive signature path");
        assert_eq!(
            archived,
            root.join("capsules")
                .join(crate::setup::BUNDLE_STORE)
                .join(format!("{raw}.sig.json"))
        );
        let unixfs = cid::Cid::new_v0(hash).expect("CIDv0").to_string();
        assert!(unixfs.starts_with("Qm"), "{unixfs}");
        let unixfs_path =
            canonical_signature_path(root, &unixfs).expect("unixfs archive signature path");
        assert!(
            unixfs_path.ends_with(format!("by-cid/{unixfs}.sig.json")),
            "{unixfs_path:?}"
        );
        assert!(canonical_signature_path(root, "not-a-cid").is_none());
        let mut shortened = raw.clone();
        assert!(shortened.pop().is_some());
        assert!(canonical_signature_path(root, &shortened).is_none());
    }

    #[test]
    fn an_empty_trust_set_refuses_before_a_byte_of_the_file_is_read() {
        let publisher = key(1);
        let (empty, trusts) = (trusting(&[]), trusting(&[&publisher]));
        // A valid signature file, padded with spaces to one byte over the cap.
        let mut over = signed(CID_A, &publisher);
        over.resize(MAX_SIGNATURE_FILE_BYTES as usize + 1, b' ');
        assert_eq!(
            check(Some(&over), CID_A, &empty),
            Err(BundleRefusal::TrustSetEmpty)
        );
        // With a trusted key the same file is refused for its size, and one
        // byte shorter it is accepted: so the size was the file's only fault.
        let refusal = check(Some(&over), CID_A, &trusts).expect_err("over the cap");
        assert_eq!(
            refusal.to_string(),
            "bundle_signature_unparsed: the signature file is over 4096 bytes"
        );
        over.pop();
        assert!(check(Some(&over), CID_A, &trusts).is_ok());

        // A folder where the file should be cannot be read at all. With no
        // trusted key that is never found out.
        let folder = tempfile::tempdir().expect("a folder");
        assert_eq!(
            check_bundle_signature(folder.path(), &cid(CID_A), &empty),
            Err(BundleRefusal::TrustSetEmpty)
        );
        let refusal = check_bundle_signature(folder.path(), &cid(CID_A), &trusts)
            .expect_err("a folder is not a signature file");
        assert_eq!(refusal.code(), "bundle_signature_unparsed", "{refusal}");

        // And in the source: the read comes after the trust set is asked.
        let code = production();
        let body = &code[code
            .find("pub fn check_bundle_signature(")
            .expect("the check")..];
        let asked = body
            .find("trusted_key_count() == 0")
            .expect("the trust set");
        let read = body.find("read_signature_file(file)").expect("the read");
        assert!(
            asked < read,
            "the file is read before the trust set is asked"
        );
        assert_eq!(
            code.matches("read_signature_file(").count(),
            3,
            "the admission check and the signer check"
        );
    }

    #[test]
    fn a_trusted_publishers_signature_over_the_cid_is_accepted_and_names_the_signer() {
        let publisher = key(1);
        let verifier = trusting(&[&publisher, &key(2)]);
        assert_eq!(
            check(Some(&signed(CID_A, &publisher)), CID_A, &verifier),
            Ok(did(&publisher.verifying_key()))
        );
    }

    #[test]
    fn a_missing_file_is_unsigned_whatever_the_trust_set_holds() {
        assert_eq!(
            check(None, CID_A, &trusting(&[&key(1)])),
            Err(BundleRefusal::Unsigned)
        );
        assert_eq!(
            check(None, CID_A, &trusting(&[])),
            Err(BundleRefusal::Unsigned)
        );
        assert_eq!(BundleRefusal::Unsigned.code(), "bundle_unsigned");
    }

    #[test]
    fn an_empty_trust_set_refuses_before_the_file_is_parsed() {
        let publisher = key(1);
        let empty = trusting(&[]);
        assert_eq!(
            check(Some(&signed(CID_A, &publisher)), CID_A, &empty),
            Err(BundleRefusal::TrustSetEmpty)
        );
        // A file that does not even parse gets the same answer, so the trust
        // set is asked first.
        assert_eq!(
            check(Some(b"not json"), CID_A, &empty),
            Err(BundleRefusal::TrustSetEmpty)
        );
        assert_eq!(
            BundleRefusal::TrustSetEmpty.code(),
            "bundle_trust_set_empty"
        );
    }

    #[test]
    fn a_file_of_another_shape_is_unparsed() {
        let publisher = key(1);
        let verifier = trusting(&[&publisher]);
        let signer = did(&publisher.verifying_key());
        let signature = sign_by_hand(&publisher, BUNDLE_SIGNATURE_DOMAIN, CID_A);
        let unknown_key = serde_json::to_vec(&serde_json::json!({
            "schema": BUNDLE_SIGNATURE_SCHEMA, "cid": CID_A, "signer_did": signer,
            "signature": signature, "note": "x",
        }))
        .unwrap();
        let other_schema = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule.bundle-signature/v2", "cid": CID_A,
            "signer_did": signer, "signature": signature,
        }))
        .unwrap();
        let short = file_for(CID_A, &signer, &signature[..127]);
        // The same signature in capitals: a second spelling, refused.
        let capitals = file_for(CID_A, &signer, &signature.to_uppercase());
        assert_ne!(signature.to_uppercase(), signature);
        // A key written twice, with the same value both times.
        let twice = String::from_utf8(file_for(CID_A, &signer, &signature))
            .unwrap()
            .replacen('{', &format!("{{\"cid\":\"{CID_A}\","), 1)
            .into_bytes();
        let not_hex = file_for(CID_A, &signer, &format!("{}g", &signature[..127]));
        let repeated = check(Some(&twice), CID_A, &verifier).expect_err("a repeated key");
        assert!(
            repeated.to_string().contains("duplicate field `cid`"),
            "{repeated}"
        );
        for (case, file) in [
            ("unknown key", unknown_key),
            ("other schema", other_schema),
            ("127 characters", short),
            ("not hex", not_hex),
            ("capitals", capitals),
            ("a repeated key", twice),
            ("not json", b"{".to_vec()),
        ] {
            let refusal = check(Some(&file), CID_A, &verifier).expect_err(case);
            assert_eq!(
                refusal.code(),
                "bundle_signature_unparsed",
                "{case}: {refusal}"
            );
        }
    }

    #[test]
    fn a_valid_signature_file_for_another_bundle_is_refused_by_that_code() {
        let publisher = key(1);
        let verifier = trusting(&[&publisher]);
        // Valid for A in every way; offered for B.
        let refusal = check(Some(&signed(CID_A, &publisher)), CID_B, &verifier).expect_err("for A");
        assert_eq!(
            refusal,
            BundleRefusal::SignatureNamesAnotherCid {
                file: CID_A.into(),
                computed: CID_B.into()
            }
        );
        assert_eq!(refusal.code(), "bundle_signature_names_another_cid");
    }

    #[test]
    fn a_signature_under_another_domain_is_not_accepted() {
        let publisher = key(1);
        let verifier = trusting(&[&publisher]);
        let other_domain = file_for(
            CID_A,
            &did(&publisher.verifying_key()),
            &sign_by_hand(&publisher, "elastos.capsule.record.v1", CID_A),
        );
        assert_eq!(
            check(Some(&other_domain), CID_A, &verifier),
            Err(BundleRefusal::SignatureNotAccepted)
        );
    }

    #[test]
    fn a_trusted_key_named_beside_a_signature_that_does_not_verify_is_not_accepted() {
        // The file names a key the Home trusts. The signature was made by
        // another key. Trust in the name must not admit it.
        let trusted = key(1);
        let verifier = trusting(&[&trusted]);
        let forged = file_for(
            CID_A,
            &did(&trusted.verifying_key()),
            &sign_by_hand(&key(9), BUNDLE_SIGNATURE_DOMAIN, CID_A),
        );
        assert_eq!(
            check(Some(&forged), CID_A, &verifier),
            Err(BundleRefusal::SignatureNotAccepted)
        );
    }

    #[test]
    fn a_valid_signature_by_a_key_that_is_not_trusted_is_not_accepted() {
        let stranger = key(7);
        let verifier = trusting(&[&key(1)]);
        assert_eq!(
            check(Some(&signed(CID_A, &stranger)), CID_A, &verifier),
            Err(BundleRefusal::SignatureNotAccepted)
        );
        // The control: the same file is accepted once that key is trusted.
        assert!(check(
            Some(&signed(CID_A, &stranger)),
            CID_A,
            &trusting(&[&stranger])
        )
        .is_ok());
    }

    #[test]
    fn a_bad_signer_a_bad_signature_and_an_untrusted_key_get_one_identical_refusal() {
        let trusted = key(1);
        let verifier = trusting(&[&trusted]);
        let signature = sign_by_hand(&trusted, BUNDLE_SIGNATURE_DOMAIN, CID_A);
        let bad_signer = file_for(CID_A, "did:web:example.org", &signature);
        let bad_signature = file_for(
            CID_A,
            &did(&trusted.verifying_key()),
            &sign_by_hand(&key(9), BUNDLE_SIGNATURE_DOMAIN, CID_A),
        );
        let untrusted = signed(CID_A, &key(7));
        let refusals: Vec<BundleRefusal> = [bad_signer, bad_signature, untrusted]
            .iter()
            .map(|file| check(Some(file), CID_A, &verifier).expect_err("not accepted"))
            .collect();
        for refusal in &refusals {
            assert_eq!(refusal, &refusals[0]);
            assert_eq!(refusal.to_string(), refusals[0].to_string());
            assert_eq!(refusal.code(), "bundle_signature_not_accepted");
        }
        assert_eq!(
            refusals[0].to_string(),
            "bundle_signature_not_accepted: the bundle's signature is not accepted"
        );
    }

    fn publisher_row(did: &str, fingerprint: &str, approved_at: u64) -> String {
        let mut row = String::from("[[trusted_publishers]]\n");
        row.push_str(&format!("did = {did:?}\n"));
        row.push_str(&format!("fingerprint = {fingerprint:?}\n"));
        row.push_str(&format!("approved_at = {approved_at}\n"));
        row
    }

    async fn configure_home(
        runtime: &crate::runtime::Runtime,
        dir: &std::path::Path,
        config: &str,
    ) {
        std::fs::write(dir.join("config.toml"), config).unwrap();
        let (loaded, _) = elastos_runtime::bootstrap::RuntimeConfig::load(dir);
        runtime
            .configure_capsule_admission(dir, &loaded.trusted_keys, loaded.dev_mode)
            .await
            .unwrap();
    }

    async fn open_home(config: &str) -> (crate::runtime::Runtime, tempfile::TempDir) {
        let (runtime, dir) = crate::runtime::tests::test_runtime().await;
        configure_home(&runtime, dir.path(), config).await;
        (runtime, dir)
    }

    async fn offered_signer(
        runtime: &crate::runtime::Runtime,
        dir: &std::path::Path,
        signer: &SigningKey,
    ) -> Result<String, BundleRefusal> {
        let path = dir.join("offered.sig.json");
        std::fs::write(&path, signed(CID_A, signer)).unwrap();
        let accepted = runtime.check_bundle_signature(&path, &cid(CID_A)).await?;
        Ok(accepted.signer_did)
    }

    #[tokio::test]
    async fn approved_row_accepts_the_signer() {
        let publisher = key(4);
        let publisher_did = did(&publisher.verifying_key());
        let fingerprint = crate::publisher_key::fingerprint(&publisher.verifying_key());
        let config = publisher_row(&publisher_did, &fingerprint, 1_700_000_000);
        let (runtime, dir) = crate::runtime::tests::test_runtime().await;
        std::fs::write(dir.path().join("config.toml"), &config).unwrap();
        let (loaded, first_run) = elastos_runtime::bootstrap::RuntimeConfig::load(dir.path());
        assert!(!first_run);
        assert!(
            loaded.trusted_keys.is_empty(),
            "the bare key list is not this approval"
        );
        assert_eq!(loaded.trusted_publishers.len(), 1);
        assert_eq!(loaded.trusted_publishers[0].did, publisher_did);
        assert_eq!(loaded.trusted_publishers[0].fingerprint, fingerprint);
        assert_eq!(loaded.trusted_publishers[0].approved_at, 1_700_000_000);
        runtime
            .configure_capsule_admission(dir.path(), &loaded.trusted_keys, loaded.dev_mode)
            .await
            .unwrap();
        let signer = offered_signer(&runtime, dir.path(), &publisher)
            .await
            .expect("an approved fingerprint accepts the signer");
        assert_eq!(signer, publisher_did);
        assert_eq!(
            TRUST_INPUT_LINE,
            "Trust follows the fingerprint you approved."
        );
        assert!(
            include_str!("runtime.rs").contains("TRUST_INPUT_LINE"),
            "the runtime tells the person the line"
        );
    }

    #[tokio::test]
    async fn an_unapproved_or_revoked_fingerprint_is_still_refused() {
        let approved = key(4);
        let stranger = key(5);
        let anchor = key(6);
        let approved_did = did(&approved.verifying_key());
        let stranger_did = did(&stranger.verifying_key());
        let fingerprint = crate::publisher_key::fingerprint(&approved.verifying_key());
        let stranger_fingerprint = crate::publisher_key::fingerprint(&stranger.verifying_key());
        let anchor_line = format!(
            "trusted_keys = [\"{}\"]\n",
            hex::encode(anchor.verifying_key().to_bytes())
        );
        let matching = format!(
            "{anchor_line}{}",
            publisher_row(&approved_did, &fingerprint, 1_700_000_000)
        );
        let (runtime, dir) = open_home(&matching).await;

        let unapproved = offered_signer(&runtime, dir.path(), &stranger)
            .await
            .expect_err("a fingerprint this Home did not approve");
        assert_eq!(unapproved, BundleRefusal::SignatureNotAccepted);

        configure_home(
            &runtime,
            dir.path(),
            &format!(
                "{anchor_line}{}",
                publisher_row(&approved_did, &stranger_fingerprint, 1_700_000_000)
            ),
        )
        .await;
        let wrong_fingerprint = offered_signer(&runtime, dir.path(), &approved)
            .await
            .expect_err("the row's fingerprint is not this key's");
        assert_eq!(wrong_fingerprint, BundleRefusal::SignatureNotAccepted);

        configure_home(
            &runtime,
            dir.path(),
            &format!(
                "{anchor_line}{}",
                publisher_row(&stranger_did, &fingerprint, 1_700_000_000)
            ),
        )
        .await;
        let wrong_did = offered_signer(&runtime, dir.path(), &approved)
            .await
            .expect_err("the row names another publisher");
        assert_eq!(wrong_did, BundleRefusal::SignatureNotAccepted);

        configure_home(
            &runtime,
            dir.path(),
            &format!(
                "{anchor_line}{}",
                publisher_row(&approved_did, &fingerprint, 0)
            ),
        )
        .await;
        let unset_time = offered_signer(&runtime, dir.path(), &approved)
            .await
            .expect_err("a row with no approval time");
        assert_eq!(unset_time, BundleRefusal::SignatureNotAccepted);

        configure_home(&runtime, dir.path(), &matching).await;
        let signer = offered_signer(&runtime, dir.path(), &approved)
            .await
            .expect("the approved row accepts the signer");
        assert_eq!(signer, approved_did);

        configure_home(&runtime, dir.path(), &anchor_line).await;
        let revoked = offered_signer(&runtime, dir.path(), &approved)
            .await
            .expect_err("a removed row is not an approval");
        assert_eq!(revoked, BundleRefusal::SignatureNotAccepted);
    }

    /// This file's code without its tests.
    fn production() -> &'static str {
        let source = include_str!("bundle_admission.rs");
        &source[..source.find("#[cfg(test)]").expect("the tests module")]
    }

    #[test]
    fn trust_is_asked_once_in_the_server_and_after_the_signature_check() {
        let code = production();
        assert_eq!(
            code.matches(".trusts(").count(),
            1,
            "one call site in this file"
        );
        let verify = code
            .find("verify_digest_uncached(")
            .expect("the verify call");
        let trusts = code.find(".trusts(").expect("the trust question");
        assert!(
            verify < trusts,
            "trust is asked before the signature is checked"
        );
        // The three failures form one refusal, which holds the one log line.
        assert_eq!(code.matches("Err(not_accepted(&computed))").count(), 1);
        assert_eq!(code.matches("tracing::").count(), 1, "one log line");
        // Outside its comments this file never names `dev_mode`: the check
        // takes no such input, so no setting can relax it.
        let named: Vec<&str> = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//") && line.contains("dev_mode"))
            .collect();
        assert!(named.is_empty(), "dev_mode named in code: {named:?}");

        // No other file of the server asks the question.
        fn rust_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for item in std::fs::read_dir(dir).expect("list") {
                let path = item.expect("entry").path();
                if path.is_dir() {
                    rust_files(&path, found);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(
            files.len() > 50,
            "the walk of the server's sources found {} files",
            files.len()
        );
        let askers: Vec<String> = files
            .iter()
            .filter(|path| {
                std::fs::read_to_string(path)
                    .expect("read")
                    .contains(".trusts(")
            })
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            askers,
            ["bundle_admission.rs"],
            "who asks whether a key is trusted"
        );
    }

    #[test]
    fn the_server_does_not_build_with_the_labs_refusals() {
        // The assertion itself cannot be run as a test: with the feature on
        // this crate does not compile. This holds that it is still here, in
        // the code and not under a test cfg.
        let code = production().replace("\r\n", "\n");
        assert!(
            code.contains("const _: () = assert!(\n    !elastos_bundle_identity::LAB_REFUSALS,")
        );
    }

    #[test]
    fn signed_archives_cover_the_file_leaf_limit_and_total_byte_limit() {
        let info: crate::setup::PlatformInfo = serde_json::from_value(serde_json::json!({
            "size":123, "checksum":format!("sha256:{}", "ab".repeat(32))
        }))
        .unwrap();
        let row = crate::capsule_record::AdmittedRow::for_test("python3", &info);
        let error = walk_refusal(Refusal::FileOverLeafLimit {
            path: "python3".into(),
            length: 46 * 1024 * 1024,
        });
        assert!(row_past_walk_uses_archive(&error, &row));
        let empty: crate::setup::PlatformInfo =
            serde_json::from_value(serde_json::json!({})).unwrap();
        let unsigned = crate::capsule_record::AdmittedRow::for_test("python3", &empty);
        assert!(!row_past_walk_uses_archive(&error, &unsigned));
        assert!(!row_past_walk_uses_archive(
            &walk_refusal(Refusal::OverBudget {
                limit: "depth",
                path: "tree".into(),
            }),
            &row
        ));
    }

    // Include the manifest and directory entries in the exact entry total.
    // Each directory stays small enough for the identity directory block limit.
    fn release_entry_tree(entries: usize, large: bool) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join(MANIFEST_FILE),
            br#"{"schema":"elastos.capsule/v1","name":"python3","version":"1.0.0","role":"app","type":"data","entrypoint":"d000/f00"}"#,
        )
        .unwrap();
        assert_eq!((entries - 1) % 64, 0);
        for directory in 0..(entries - 1) / 64 {
            let path = folder.path().join(format!("d{directory:03}"));
            std::fs::create_dir(&path).unwrap();
            for file in 0..63 {
                std::fs::File::create(path.join(format!("f{file:02}"))).unwrap();
            }
        }
        if large {
            std::fs::File::options()
                .write(true)
                .open(folder.path().join("d000/f00"))
                .unwrap()
                .set_len(65 * 1024 * 1024)
                .unwrap();
        }
        folder
    }

    fn release_archive_info() -> crate::setup::PlatformInfo {
        serde_json::from_value(serde_json::json!({
            "cid": CID_A, "size": 65 * 1024 * 1024,
            "checksum": format!("sha256:{}", "ab".repeat(32))
        }))
        .unwrap()
    }

    #[test]
    fn release_admission_accepts_4097_entries_while_staging_refuses() {
        let folder = release_entry_tree(4_097, false);
        let info = release_archive_info();
        let row = crate::capsule_record::AdmittedRow::for_test("python3", &info);
        let expected =
            elastos_bundle_identity::folder_cid_within(folder.path(), BUNDLE_WALK_BUDGET).unwrap();
        assert!(matches!(
            folder_or_archive_cid(folder.path(), &row).unwrap(),
            NamedBundleCid::Folder(cid) if cid == expected.to_string()
        ));
        let error = crate::stage_cmd::bundle_cid(folder.path()).unwrap_err();
        assert_eq!(error.code(), "bundle_walk_over_budget");
        assert!(error.to_string().contains("entries"));
    }

    #[test]
    fn release_admission_uses_archive_for_4097_entries_over_64_mib() {
        let folder = release_entry_tree(4_097, true);
        let info = release_archive_info();
        let row = crate::capsule_record::AdmittedRow::for_test("python3", &info);
        assert!(matches!(
            folder_or_archive_cid(folder.path(), &row).unwrap(),
            NamedBundleCid::Archive(cid) if cid == CID_A
        ));
    }

    #[test]
    fn release_admission_refuses_16385_entries_even_over_64_mib() {
        for large in [false, true] {
            let folder = release_entry_tree(16_385, large);
            let info = release_archive_info();
            let row = crate::capsule_record::AdmittedRow::for_test("python3", &info);
            let error = folder_or_archive_cid(folder.path(), &row)
                .err()
                .expect("entry overflow must refuse the release");
            assert!(matches!(
                error,
                BundleRefusal::Walk {
                    code: "bundle_walk_over_budget",
                    ..
                }
            ));
            assert!(error.to_string().contains("entries"), "{error}");
        }
    }

    #[test]
    fn a_walk_refusal_keeps_its_own_name_and_text() {
        let refusal = walk_refusal(Refusal::OverBudget {
            limit: "depth",
            path: "a/b".into(),
        });
        assert_eq!(refusal.code(), "bundle_walk_over_budget");
        assert_eq!(
            refusal.to_string(),
            "bundle_walk_over_budget: a/b passes the walk's limit on depth"
        );
        assert!(matches!(refusal, BundleRefusal::Walk { .. }));
        let total = walk_refusal(Refusal::OverBudget {
            limit: "total bytes",
            path: "payload.bin".into(),
        });
        assert!(matches!(total, BundleRefusal::WalkOverTotalBytes { .. }));
        assert_eq!(total.code(), "bundle_walk_over_budget");
        assert_eq!(
            total.to_string(),
            "bundle_walk_over_budget: payload.bin passes the walk's limit on total bytes"
        );
        assert_eq!(
            walk_refusal(Refusal::NoManifest).code(),
            "bundle_walk_no_manifest"
        );
        let refusal = walk_refusal(Refusal::PinRefused {
            code: "pin_form_invalid",
            requirement: "content".into(),
        });
        assert_eq!(refusal.code(), "bundle_walk_pin_refused");
        assert_eq!(
            refusal.to_string(),
            "bundle_walk_pin_refused: the Runtime refuses the pinned manifest capsule.json (pin_form_invalid): requirement \"content\""
        );
    }

    #[test]
    fn the_walk_budget_uses_the_shared_capsule_entry_bound() {
        assert_eq!(
            BUNDLE_WALK_BUDGET,
            Budget {
                max_entries: elastos_bundle_identity::RELEASE_CAPSULE_MAX_ENTRIES,
                max_total_bytes: 67_108_864,
                max_depth: 16,
                max_path_bytes: 1_024,
            }
        );
    }
}

/// Records one step of the signature check for a test; the product keeps
/// none. It sits after the tests module so the source pin above reads the
/// check itself and not this.
#[cfg(test)]
fn record_work(step: &'static str) {
    SIGNATURE_CHECK_WORK.with(|work| work.borrow_mut().push(step));
}

#[cfg(not(test))]
fn record_work(_step: &'static str) {}

#[cfg(test)]
thread_local! {
    /// A test's window onto the signature check: one step per line, in the
    /// order the check took them. It is not part of the product.
    pub(crate) static SIGNATURE_CHECK_WORK: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
