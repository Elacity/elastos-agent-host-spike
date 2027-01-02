use crate::object_store::LibraryContext;
mod quorum_listing;
#[cfg(test)]
pub(crate) use quorum_listing::record_runtime_custody_publication_for_test;
use quorum_listing::{listing_confirmation_pending, record_listing};
pub(crate) use quorum_listing::{
    listing_publication_recorded, quorum_listing_publication_recorded,
    quorum_listing_recovery_recorded,
};

use std::collections::BTreeSet;
#[cfg(not(test))]
use std::fs;
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context as _};
use base64::Engine as _;
use elastos_common::held_path::{FileMark, HeldEntry, HeldName, NameKind};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderInvocation, ProviderInvocationTransport, ProviderRegistry,
    ProviderTransfer, ResourceRequest, ResourceResponse,
};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use zip::{ZipArchive, ZipWriter};

mod kept_for;
pub(crate) use kept_for::{forget_what_is_not_here, may_read_here, store_for_person, ComesFor};
pub(crate) mod browsers_files;
pub(crate) mod person_share;
pub(crate) mod search;

/// Test builds record every read through this facade, so a row sees a raw
/// `fs::read`, `fs::read_dir`, `fs::metadata` or `fs::symlink_metadata`
/// (including one a plant inserts before a refusal). Production builds keep
/// `std::fs` and do not record.
#[cfg(test)]
mod fs {
    use std::io;
    use std::path::Path;

    #[cfg(unix)]
    pub use std::fs::write;
    pub use std::fs::{create_dir, create_dir_all, remove_file, Metadata};

    fn note_read(path: &Path) {
        crate::auth::principal_object_io::record_raw_read(path);
    }

    pub fn read<P: AsRef<Path>>(path: P) -> io::Result<Vec<u8>> {
        note_read(path.as_ref());
        std::fs::read(path)
    }

    pub fn read_to_string<P: AsRef<Path>>(path: P) -> io::Result<String> {
        note_read(path.as_ref());
        std::fs::read_to_string(path)
    }

    pub fn read_dir<P: AsRef<Path>>(path: P) -> io::Result<std::fs::ReadDir> {
        note_read(path.as_ref());
        std::fs::read_dir(path)
    }

    pub fn metadata<P: AsRef<Path>>(path: P) -> io::Result<std::fs::Metadata> {
        note_read(path.as_ref());
        std::fs::metadata(path)
    }

    pub fn symlink_metadata<P: AsRef<Path>>(path: P) -> io::Result<std::fs::Metadata> {
        note_read(path.as_ref());
        std::fs::symlink_metadata(path)
    }
}

#[cfg(unix)]
pub(crate) mod photos;

#[path = "library_redaction.rs"]
mod redaction;

#[cfg(test)]
use redaction::text_names_a_local_path;
pub(crate) use redaction::{hides_a_local_path, is_full_disk, is_raw_fault};
use redaction::{
    redact_account_addresses, redact_evm_address_runs, FULL_DISK_MESSAGE, PART_IN_TRASH_MESSAGE,
    TRASH_ON_A_FULL_DISK_MESSAGE,
};

pub(crate) const LIBRARY_OBJECT_SCHEMA: &str = "elastos.library.object/v1";
const LIBRARY_ROOT_SCHEMA: &str = "elastos.library.root/v1";
const LIBRARY_EVENT_SCHEMA: &str = "elastos.library.event/v1";
const LIBRARY_ARCHIVE_ENTRIES_SCHEMA: &str = "elastos.library.archive-entries/v1";
const LIBRARY_ARCHIVE_EXTRACT_ENTRIES_SCHEMA: &str = "elastos.library.archive-extract-entries/v1";
const LIBRARY_ARCHIVE_PREVIEW_ENTRY_SCHEMA: &str = "elastos.library.archive-preview-entry/v1";
const LIBRARY_VISIBILITY_SCHEMA: &str = "elastos.library.visibility/v1";
const LIBRARY_TRASH_RECORD_SCHEMA: &str = "elastos.library.trash-record/v1";
const MAX_LIBRARY_EVENTS: usize = 256;
/// What a list of an archive has when nobody asks for more. One that does gets
/// at most [`MAX_ARCHIVE_EXTRACT_ENTRIES`], which is what can be extracted.
const MAX_ARCHIVE_LIST_ENTRIES: usize = 512;
/// The names in one list of an archive.
const MAX_ARCHIVE_LIST_NAME_BYTES: usize = 8 * 1024 * 1024;
const MAX_ARCHIVE_PREVIEW_BYTES: usize = 64 * 1024;
/// Entries in one archive that Library extracts (#449). Home's start check
/// reads every protected file, so one archive cannot add an unbounded number.
const MAX_ARCHIVE_EXTRACT_ENTRIES: usize = 10_000;
/// Bytes one archive entry may expand to when Library extracts it: the same
/// 100 MiB as one Library upload (`MAX_GATEWAY_FILE_SIZE`) (#449).
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 100 * 1024 * 1024;
/// Bytes one archive may expand to, counting every entry a reader passes
/// over, in one extraction, listing or preview (#449).
pub(crate) const MAX_ARCHIVE_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
/// Selected files a Spaces write-back holds in memory before it sends them.
pub(crate) const MAX_ARCHIVE_SPACES_WRITE_BACK_BYTES: u64 = 256 * 1024 * 1024;
/// The contract's own `MAX_RESELLER_CUT()`, asked on Base: 950 is 95%.
const RESELLER_CUT_MAX: u16 = 950;
const RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE: &str = "Runtime custody publish input invalid";
const RUNTIME_CUSTODY_SHARE_UNAVAILABLE_MESSAGE: &str =
    say!("server.runtime_custody_sharing_is_not_available_yet");
const RUNTIME_CUSTODY_PUBLISHED_PAYLOAD: &str = "runtime_custody_encrypted";
pub(crate) const RUNTIME_CUSTODY_PUBLISH_UNSUPPORTED_TYPE_MESSAGE: &str =
    say!("server.runtime_custody_publish_does_not_support_this");
/// Refusal for the three protected viewer operations on any route that does
/// not verify `executable_actor`. See [`LibraryRequestRoute`].
pub(crate) const RUNTIME_CUSTODY_VIEWER_ROUTE_DENIED_MESSAGE: &str =
    "Runtime custody viewer operations require the verified viewer gateway route";

mod listed_files;
use listed_files::{FileHead, ListedFiles};
mod moving;
pub(crate) use moving::*;

static LIBRARY_EVENT_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();

pub(crate) fn library_event_notifier() -> &'static tokio::sync::Notify {
    LIBRARY_EVENT_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryObject {
    schema: &'static str,
    uri: String,
    name: String,
    kind: &'static str,
    mime: String,
    size: u64,
    created_at: u64,
    modified_at: u64,
    revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    viewer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    viewers: Vec<LibraryViewerOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumbnail_uri: Option<String>,
    availability: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_cid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_cid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    /// Locked roots cannot supply publication or sharing records.
    published: Option<bool>,
    /// The active publication: its own CID, link, time and the file revision
    /// it shares, which can differ from the file's current bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication: Option<Value>,
    shared: Option<bool>,
    /// The people who can open it although it is not for all contacts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shared_with: Vec<String>,
    capabilities: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryViewerOption {
    id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    default: bool,
}

#[derive(Debug, Clone, Serialize)]
struct LibraryRoot {
    schema: &'static str,
    id: &'static str,
    label: &'static str,
    uri: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuorumListingConfirmationV1 {
    mint_id: String,
    listing_uri: String,
    provisioning_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryPublishRecord {
    schema: String,
    object_uri: String,
    cid: String,
    published_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unpublished_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    share_grants: Vec<LibraryShareGrant>,
    #[serde(default = "default_publish_content_security")]
    content_security: Value,
    receipt: Value,
    availability: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    listing_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quorum_listing_confirmation: Option<QuorumListingConfirmationV1>,
    /// The file revision this publication shares (plain publications).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    /// This publication's owner id in Content, stable across rename and move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_id: Option<String>,
    /// Private one-file directory, unique to this publication. Older pins have no owner proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stored_root: Option<String>,
    /// The size of the published bytes (plain publications).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryShareGrant {
    schema: String,
    grant_id: String,
    recipient: String,
    uri: String,
    cid: String,
    policy: String,
    #[serde(default = "default_share_key_release")]
    key_release: Value,
    created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryTrashRecord {
    schema: String,
    trash_uri: String,
    original_uri: String,
    original_name: String,
    trashed_at: u64,
    /// The links that this move left in the old folder, by their place in it,
    /// until the Runtime takes them along.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_links: Vec<String>,
    /// Where a restore puts this. It is written before anything moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_to: Option<String>,
    /// What this move put there, as [`moving::what_is_at`] tells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    put_there: Option<String>,
    /// The places of earlier tries that were stopped.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    stopped_in: BTreeSet<String>,
    /// Which file or folder this is: another one with its name later has a note of
    /// its own. What goes to Trash gets a random number, as a disk may give the
    /// number and the time of a deleted file to the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryEvent {
    schema: String,
    event_id: String,
    op: String,
    uri: String,
    at: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    details: Value,
}

/// Which route one Library request arrived on.
///
/// Only [`LibraryRequestRoute::VerifiedGatewayLaunchToken`] —
/// `api::gateway_provider_proxy::gateway_provider_proxy` — cryptographically
/// verifies the home launch token and then strips any client-supplied
/// `executable_actor` before inserting the verified
/// `required.launch_context.executable_actor`. Every other entry point
/// (`ObjectProvider::send_raw`, the capsule resource-bridge route, and
/// `handle_object_provider_runtime_request`) leaves that field exactly as the
/// caller wrote it, so the three protected viewer operations — whose session
/// binding is keyed on it — are refused there instead of trusting it.
///
/// The route records launch-token verification for all three viewer operations.
/// `open_viewer` also carries gateway Wallet authority to pin the verified
/// player bundle; `read_viewer` and `close_viewer` use the stored session binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryRequestRoute {
    /// The gateway provider proxy, after home-launch-token verification.
    VerifiedGatewayLaunchToken,
    /// Any route whose request fields are entirely caller-supplied.
    UnverifiedCaller,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
enum ObjectProviderRequest {
    Roots {
        principal_id: String,
    },
    /// With `max` only a part of the folder, from the place `from` on, and how
    /// many there are in all. Only the files of that part are read.
    List {
        principal_id: String,
        #[serde(default)]
        uri: Option<String>,
        #[serde(default)]
        from: usize,
        #[serde(default)]
        max: Option<usize>,
        /// Library lists its places before the person opens them. A folder
        /// that has to be read for longer is left for later then.
        #[serde(default)]
        ahead: bool,
        /// Only what a row of the list shows and offers. The long description
        /// comes with `stat`, for the one file that is looked at.
        #[serde(default)]
        rows: bool,
    },
    Stat {
        principal_id: String,
        uri: String,
    },
    /// Look for words in the names of all the person's files and in their
    /// texts. `look` first goes through the folders for what changed.
    Search {
        principal_id: String,
        #[serde(default)]
        query: String,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        look: bool,
    },
    Read {
        principal_id: String,
        uri: String,
    },
    Download {
        principal_id: String,
        uri: String,
    },
    ExtractArchive {
        principal_id: String,
        uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    ArchiveEntries {
        principal_id: String,
        uri: String,
        #[serde(default)]
        most: Option<usize>,
    },
    ArchivePreviewEntry {
        principal_id: String,
        uri: String,
        entry: String,
        #[serde(default)]
        entry_number: Option<usize>,
        #[serde(default)]
        if_revision: Option<String>,
    },
    ArchiveExtractEntries {
        principal_id: String,
        uri: String,
        destination_uri: String,
        #[serde(default)]
        entries: Vec<String>,
        #[serde(default)]
        entry_numbers: Option<BTreeSet<usize>>,
        #[serde(default)]
        conflict_policy: Option<String>,
        #[serde(default)]
        if_revision: Option<String>,
        #[serde(default)]
        cancel: bool,
        #[serde(default)]
        create_new_destination: bool,
        #[serde(default)]
        if_destination: Option<String>,
    },
    CompressArchive {
        principal_id: String,
        #[serde(default)]
        uri: Option<String>,
        #[serde(default)]
        uris: Vec<String>,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Write {
        principal_id: String,
        uri: String,
        data: String,
        #[serde(default)]
        mime: Option<String>,
        #[serde(default)]
        if_revision: Option<String>,
        #[serde(default)]
        create_only: bool,
    },
    Mkdir {
        principal_id: String,
        parent_uri: String,
        name: String,
    },
    Rename {
        principal_id: String,
        uri: String,
        name: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Move {
        principal_id: String,
        uri: String,
        target_parent_uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Copy {
        principal_id: String,
        uri: String,
        target_parent_uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Trash {
        principal_id: String,
        uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Restore {
        principal_id: String,
        uri: String,
        #[serde(default)]
        target_uri: Option<String>,
        #[serde(default)]
        if_revision: Option<String>,
    },
    DeletePermanently {
        principal_id: String,
        uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    EmptyTrash {
        principal_id: String,
        #[serde(default)]
        if_revision: Option<String>,
        /// The names of what the person was told stays.
        #[serde(default)]
        stays: Vec<String>,
    },
    Status {
        principal_id: String,
        uri: String,
    },
    Sync {
        principal_id: String,
        uri: String,
    },
    Events {
        principal_id: String,
        #[serde(default)]
        uri: Option<String>,
        #[serde(default)]
        since: Option<u64>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Publish {
        principal_id: String,
        uri: String,
        #[serde(default)]
        if_revision: Option<String>,
        #[serde(default)]
        /// Boxed because this one variant carries every term of a mint --
        /// channel, token, price scale, access method, royalty split, the
        /// whole listing -- and an enum is as large as its largest variant.
        /// Every other request here would otherwise pay for it.
        protection: Option<Box<LibraryPublishProtectionRequest>>,
    },
    /// Read-only: how far this object's publish has got. Takes no revision
    /// and no protection terms, because it changes nothing.
    PublishProgress {
        principal_id: String,
        uri: String,
        #[serde(default)]
        custody_mint_id: Option<String>,
    },
    Unpublish {
        principal_id: String,
        uri: String,
        #[serde(default)]
        if_revision: Option<String>,
    },
    Repair {
        principal_id: String,
        uri: String,
        /// Only what is shared now. Whoever asks for an app sets it: to share
        /// again is a question for the person.
        #[serde(default)]
        only_shared: bool,
    },
    /// Start over: set this object's unfinished protection attempt aside --
    /// archived, never deleted -- so protecting it again starts a new attempt.
    /// A settled and listed mint is refused beneath this request.
    DiscardProtection {
        principal_id: String,
        uri: String,
    },
    /// The unfinished mints of the files in one folder: the recoverable ones
    /// to offer back, while the unrecoverable ones are archived on the way.
    UnfinishedProtections {
        principal_id: String,
        uri: String,
    },
    Share {
        principal_id: String,
        uri: String,
        #[serde(default)]
        recipients: Vec<String>,
        #[serde(default)]
        policy: Option<String>,
        #[serde(default)]
        key_release_policy: Option<String>,
    },
    SharedAccess {
        principal_id: String,
        uri: String,
        recipient: String,
        #[serde(default)]
        recipient_proof: Option<Value>,
    },
    ListRuntimeCustody {
        principal_id: String,
    },
    ImportRuntimeCustody {
        principal_id: String,
        listing_uri: String,
    },
    Buy {
        principal_id: String,
        mint_id: String,
    },
    /// Buy one copy of a live market offer on the terms the buyer agreed to.
    /// The wire is exactly §5.2 (R20); `item`, `asset_uri` and `seller` are
    /// claims the purchase re-derives before trusting any of them.
    BuyOffer {
        principal_id: String,
        item: crate::protected_content_market::RuntimeMarketBuyItemClaim,
        asset_uri: String,
        seller: String,
        agreed: crate::protected_content_market::RuntimeMarketAgreedTerms,
    },
    /// Rebuild the local copy of an item this principal owns.
    ///
    /// A `.ddrm` capsule is made out of public material: the metadata document
    /// the token URI resolves to, and the content the listing names. Owning the
    /// access token is what makes the copy theirs, and that lives on the chain,
    /// so the local file can always be built again from those same sources.
    /// Buying and minting both write it as a side effect; this is how a person
    /// asks for it on its own, when that write never happened, when the file
    /// was deleted, or when they hold the token on a Home that never held it.
    ///
    /// Exactly one of `mint_id` and `item`: a copy bought on the market is
    /// named by its item (§5.2's shape), since until it is adopted there is
    /// no mint for it on this Home.
    DownloadOwnedCopy {
        principal_id: String,
        #[serde(default)]
        mint_id: Option<String>,
        #[serde(default)]
        item: Option<crate::protected_content_market::RuntimeMarketBuyItemClaim>,
    },
    OpenViewer {
        principal_id: String,
        mint_id: String,
        /// The verified viewer capsule (`elacity-player` or
        /// `elacity-reader`). Never trusted from the client: the gateway
        /// proxy overwrites this with `required.launch_context.executable_actor`
        /// before this request reaches here, exactly as it already does for
        /// `launch_id`/`session_id`/`grant_id`, and
        /// `handle_runtime_custody_library_request` refuses the viewer
        /// operations outright on every route that does not do that overwrite
        /// (see [`LibraryRequestRoute`]).
        #[serde(default)]
        executable_actor: Option<String>,
        #[serde(default)]
        launch_id: Option<String>,
        #[serde(default)]
        proof_binding_id: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        grant_id: Option<String>,
    },
    ReadViewer {
        principal_id: String,
        mint_id: String,
        viewer_session_handle: String,
        #[serde(default)]
        executable_actor: Option<String>,
        #[serde(default)]
        launch_id: Option<String>,
        #[serde(default)]
        proof_binding_id: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        grant_id: Option<String>,
        /// Media's part selector: absent means the init segment, `Some(n)`
        /// means segment `n`. Refused outright on an object session.
        #[serde(default)]
        segment_index: Option<u32>,
        /// The object's part selector: which framed chunk to decrypt.
        /// Required on an object session (an object has no init part, so
        /// there is nothing for "absent" to mean) and refused outright on a
        /// media session — never accepted and ignored.
        #[serde(default)]
        chunk_index: Option<u32>,
    },
    CloseViewer {
        principal_id: String,
        mint_id: String,
        viewer_session_handle: String,
        #[serde(default)]
        executable_actor: Option<String>,
        #[serde(default)]
        launch_id: Option<String>,
        #[serde(default)]
        proof_binding_id: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        grant_id: Option<String>,
    },
}
impl ObjectProviderRequest {
    fn principal_id(&self) -> &str {
        match self {
            Self::Roots { principal_id, .. }
            | Self::List { principal_id, .. }
            | Self::Stat { principal_id, .. }
            | Self::Search { principal_id, .. }
            | Self::Read { principal_id, .. }
            | Self::Download { principal_id, .. }
            | Self::ExtractArchive { principal_id, .. }
            | Self::ArchiveEntries { principal_id, .. }
            | Self::ArchivePreviewEntry { principal_id, .. }
            | Self::ArchiveExtractEntries { principal_id, .. }
            | Self::CompressArchive { principal_id, .. }
            | Self::Write { principal_id, .. }
            | Self::Mkdir { principal_id, .. }
            | Self::Rename { principal_id, .. }
            | Self::Move { principal_id, .. }
            | Self::Copy { principal_id, .. }
            | Self::Trash { principal_id, .. }
            | Self::Restore { principal_id, .. }
            | Self::DeletePermanently { principal_id, .. }
            | Self::EmptyTrash { principal_id, .. }
            | Self::Status { principal_id, .. }
            | Self::Sync { principal_id, .. }
            | Self::Events { principal_id, .. }
            | Self::Publish { principal_id, .. }
            | Self::PublishProgress { principal_id, .. }
            | Self::Unpublish { principal_id, .. }
            | Self::Repair { principal_id, .. }
            | Self::DiscardProtection { principal_id, .. }
            | Self::UnfinishedProtections { principal_id, .. }
            | Self::Share { principal_id, .. }
            | Self::SharedAccess { principal_id, .. }
            | Self::ListRuntimeCustody { principal_id, .. }
            | Self::ImportRuntimeCustody { principal_id, .. }
            | Self::Buy { principal_id, .. }
            | Self::BuyOffer { principal_id, .. }
            | Self::DownloadOwnedCopy { principal_id, .. }
            | Self::OpenViewer { principal_id, .. }
            | Self::ReadViewer { principal_id, .. }
            | Self::CloseViewer { principal_id, .. } => principal_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ObjectOpRoute {
    Coordinator,
    SpacesOnly,
    Helper,
}

impl ObjectProviderRequest {
    /// A buy the Marketplace page asks for (`buy`, `buy_offer`): its answers
    /// must never carry this Home's account (D14, R31).
    fn is_marketplace_buy(&self) -> bool {
        matches!(self, Self::Buy { .. } | Self::BuyOffer { .. })
    }

    fn require_helper_route(&self) -> anyhow::Result<()> {
        match self.route() {
            ObjectOpRoute::Coordinator => {
                bail!("library content operation requires Runtime content coordinator")
            }
            ObjectOpRoute::SpacesOnly => bail!("library sync is only supported for Spaces objects"),
            ObjectOpRoute::Helper => Ok(()),
        }
    }

    fn route(&self) -> ObjectOpRoute {
        match self {
            Self::Publish { .. }
            | Self::PublishProgress { .. }
            | Self::Unpublish { .. }
            | Self::Repair { .. }
            | Self::DiscardProtection { .. }
            | Self::UnfinishedProtections { .. }
            | Self::ListRuntimeCustody { .. }
            | Self::ImportRuntimeCustody { .. }
            | Self::Buy { .. }
            | Self::BuyOffer { .. }
            | Self::DownloadOwnedCopy { .. }
            | Self::OpenViewer { .. }
            | Self::ReadViewer { .. }
            | Self::CloseViewer { .. } => ObjectOpRoute::Coordinator,
            Self::Sync { .. } => ObjectOpRoute::SpacesOnly,
            Self::Roots { .. }
            | Self::List { .. }
            | Self::Stat { .. }
            | Self::Search { .. }
            | Self::Read { .. }
            | Self::Download { .. }
            | Self::ExtractArchive { .. }
            | Self::ArchiveEntries { .. }
            | Self::ArchivePreviewEntry { .. }
            | Self::ArchiveExtractEntries { .. }
            | Self::CompressArchive { .. }
            | Self::Write { .. }
            | Self::Mkdir { .. }
            | Self::Rename { .. }
            | Self::Move { .. }
            | Self::Copy { .. }
            | Self::Trash { .. }
            | Self::Restore { .. }
            | Self::DeletePermanently { .. }
            | Self::EmptyTrash { .. }
            | Self::Status { .. }
            | Self::Events { .. }
            | Self::Share { .. }
            | Self::SharedAccess { .. } => ObjectOpRoute::Helper,
        }
    }
}

#[cfg(unix)]
use elastos_runtime::provider::bridge::{ObjectLifecycle, ObjectLine};

// Non-Unix tests exercise routing and refusals without an operating bridge.
// The non-Unix lifecycle facade refuses content before dispatch.
#[cfg(all(test, not(unix)))]
struct ObjectLine {
    wire: Box<KeyText>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
enum LibraryPublishProtectionRequest {
    /// Boxed: the mint terms are large, and the resume variant carries none.
    RuntimeCustody(Box<RuntimeCustodyPublishTerms>),
    /// Resume the mint already recorded for this object, at its recorded
    /// terms. Carries no terms on purpose: the person types nothing, and a
    /// resume can only ever continue what was agreed.
    RuntimeCustodyResume {},
}

/// The terms of one runtime-custody mint.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
struct RuntimeCustodyPublishTerms {
    copies: String,
    /// What a buyer pays for one copy, as a decimal amount of the pay
    /// token below -- "0.001", not its base units.
    ///
    /// The amount rather than the integer, because an integer of some
    /// token's smallest unit says nothing about which token, and a caller
    /// that scaled for six decimals while the mint settles in eighteen
    /// agrees on the digits and disagrees by a factor of a million. The
    /// decimals live with the pay token in this Runtime's configuration,
    /// so the scaling happens where they are known and no caller has to
    /// declare what its number meant.
    price: String,
    /// The channel this mint publishes into.
    ///
    /// A mint term, beside copies and price, rather than part of the
    /// listing below: the listing is optional metadata a marketplace
    /// displays, while a mint without a channel has nowhere to settle.
    ///
    /// Defaulted so the field's absence is a clear refusal rather than a
    /// decode error, and required in `runtime_custody_listing_terms`.
    #[serde(default)]
    channel: String,
    /// The token the sale is priced in. Absent takes the mint source's
    /// first offered token, which is what a caller that does not choose
    /// means.
    #[serde(default)]
    pay_token: Option<String>,

    /// The listing a marketplace actually displays. Optional: absent means
    /// the pre-listing behaviour, a mint with no Elacity metadata folder,
    /// so an existing caller keeps working unchanged.
    #[serde(default)]
    listing: Option<LibraryPublishListingRequest>,
    /// A new mint of this file, as opposed to a retry or a poll of the one
    /// in flight: whatever attempt is unfinished is set aside first.
    #[serde(default)]
    new_attempt: bool,
    /// Plan B S7-lite T7.6: the pool to mint into, by DID. Absent takes
    /// this Home's own pool, else the only pool that admits this Home.
    #[serde(default)]
    pool_did: Option<String>,
}

/// Creator-supplied listing terms.
///
/// `deny_unknown_fields` on purpose: a caller that sends a field this build
/// does not understand is asking for something it will not get, and silently
/// dropping it is how a listing ends up claiming terms nobody applied.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
struct LibraryPublishListingRequest {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    thumbnail: Option<LibraryPublishThumbnailRequest>,
    /// Must total exactly `RUNTIME_CUSTODY_ROYALTY_TOTAL_UNITS`. The protocol's
    /// own 50 units are minted by the contracts and are not the creator's to
    /// set, so they never appear here.
    #[serde(default)]
    royalties: Vec<LibraryPublishRoyaltyRequest>,
    /// How people reach the asset: `free`, `buy_once` or `buy_and_resell`.
    /// Absent means buy once, which is what every caller written before
    /// creators could choose meant.
    #[serde(default)]
    access_method: Option<String>,
    /// The resale cut in deci-percent (900 is 90%), for `buy_and_resell` only.
    #[serde(default)]
    reseller_cut: Option<u16>,
    /// How many decimal places the caller scaled `price` by.
    ///
    /// The price crosses this boundary as an integer of the pay token's
    /// smallest unit, which says nothing about which token that is. A caller
    /// that scaled for a six-decimal token and a mint that settles in an
    /// eighteen-decimal one agree on the digits and disagree by a factor of a
    /// million, so the meaning has to travel with the number and be checked
    /// against the token the mint will actually use.
    ///

    #[serde(default)]
    adult: bool,
    #[serde(default)]
    licensing: Option<Value>,
    #[serde(default)]
    legal_attestation: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
struct LibraryPublishThumbnailRequest {
    mime: String,
    bytes_base64: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Serialize))]
struct LibraryPublishRoyaltyRequest {
    address: String,
    units: u32,
}

/// The creator's whole share of a primary sale, in ERC-1155 `ROYALTY_SHARE`
/// units. 1000 exist per asset and one unit is 0.1% of the sale: the creator
/// splits 950 and the protocol owner's 50 are minted by the contracts
/// themselves. A split that does not total this is not one the chain can
/// honour, and a listing showing it would describe a payout that will not
/// happen.
const RUNTIME_CUSTODY_ROYALTY_TOTAL_UNITS: u32 = 950;

/// Upper bound on a cover thumbnail, before base64. Large enough for a real
/// cover, small enough that a publish cannot be used to push arbitrary bulk
/// through the metadata directory.
pub(crate) const RUNTIME_CUSTODY_THUMBNAIL_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Validated listing terms. Distinct from the request type so nothing
/// downstream can reach an unvalidated field.
pub(crate) use crate::protected_content_runtime::pending_terms::{
    RuntimeCustodyListingRoyalty, RuntimeCustodyListingTerms, RuntimeCustodyListingThumbnail,
};

struct LoadedRuntimeCustodyPublishInput {
    copies: String,
    price: String,
    /// The channel this mint publishes into, lower-cased. Never empty: a
    /// publish that named none was refused before this was built.
    channel: String,
    /// The token the sale is priced in, lower-cased. Empty means the mint
    /// source's first offered token.
    pay_token: String,
    listing: Option<RuntimeCustodyListingTerms>,
    new_attempt: bool,
    /// Plan B S7-lite T7.6: the chosen pool's DID; `None` takes the default.
    pool_did: Option<String>,
}

/// When Home starts, it takes away what a stop left of a save in a person's
/// folders. A large Library does not hold up the start.
pub fn clear_cut_saves_at_start(data_dir: &Path) {
    let (data_dir, start) = (data_dir.to_owned(), SystemTime::now());
    tokio::task::spawn_blocking(move || {
        match crate::auth::reads::remove_cut_saves(&data_dir, start) {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "removed what a stop left of a save"),
            Err(error) => tracing::warn!(%error, "what a stop left of a save stays"),
        }
    });
}

/// Both the HTTP gateway and the resource bridge use this registration.
/// Keep file access in the confined helper and coordinate its record writes
/// with the Runtime's Publish, Repair, Chat attach and Unpublish.
pub fn installed_object_provider(
    bridge: Arc<elastos_runtime::provider::ProviderBridge>,
    data_dir: &Path,
) -> Arc<dyn Provider> {
    let helper = elastos_runtime::provider::CapsuleProvider::with_scheme(bridge, "object");
    installed_object_provider_through(Arc::new(helper), data_dir)
}

/// The same for a helper that is reached in another way, as through the
/// `OwnHelper` that starts it again when it has ended.
pub fn installed_object_provider_through(
    helper: Arc<dyn Provider>,
    data_dir: &Path,
) -> Arc<dyn Provider> {
    Arc::new(InstalledObject::new(helper, data_dir))
}

struct InstalledObject {
    helper: Arc<dyn Provider>,
    data_dir: PathBuf,
    /// The helper does one thing at a time. Every request shares this until the
    /// helper has answered; what Home asks for its own screens needs it alone.
    at_work: Arc<tokio::sync::RwLock<()>>,
}

impl InstalledObject {
    fn new(helper: Arc<dyn Provider>, data_dir: &Path) -> Self {
        Self {
            helper,
            data_dir: data_dir.to_owned(),
            at_work: Arc::default(),
        }
    }
}

tokio::task_local! {
    static ASKED_FOR_HOME: ();
}

const HELPER_AT_WORK: &str = "the file helper is at work";
/// Long enough for the short requests of an open page to end.
const HOME_WAITS_FOR_HELPER: std::time::Duration = std::time::Duration::from_millis(500);

/// Ask about files for Home's own screens. `None` means that the file helper is
/// at work on something longer; Home then goes on without the answer.
pub(crate) async fn ask_for_home(
    registry: &ProviderRegistry,
    data_dir: &Path,
    request: &Value,
) -> Option<Result<Value, ProviderError>> {
    let answer = ASKED_FOR_HOME.scope((), registry.send_raw("object", request));
    match answer.await {
        Err(ProviderError::Provider(why)) if why == HELPER_AT_WORK => None,
        answer => Some(answer.map(|mut answer| {
            fill_fenced_library_fields(data_dir, &mut answer);
            answer
        })),
    }
}

#[async_trait::async_trait]
impl Provider for InstalledObject {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.helper.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.helper.schemes()
    }

    fn name(&self) -> &'static str {
        self.helper.name()
    }

    fn scheme_refusal(&self) -> Option<&'static str> {
        self.helper.scheme_refusal()
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.helper.shutdown().await
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(
            request,
            elastos_runtime::provider::dispatch::DispatchFence::current(),
        )
        .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<elastos_runtime::provider::dispatch::DispatchFence>,
    ) -> Result<Value, ProviderError> {
        use tracing::{instrument::WithSubscriber as _, Instrument as _};
        let changes_records = matches!(
            request["op"].as_str(),
            Some(
                "share"
                    | "write"
                    | "copy"
                    | "compress_archive"
                    | "extract_archive"
                    | "archive_extract_entries"
                    | "rename"
                    | "move"
                    | "trash"
                    | "restore"
                    | "delete_permanently"
                    | "empty_trash"
            )
        );
        // PUBLICATIONS precedes bridge I/O and the dispatch fence. No nested
        // deadline. Only one admitted write can own the guard. If the caller
        // leaves, keep it until the helper has finished and the reply drains.
        let writer = match changes_records {
            true => Some(PUBLICATIONS.lock().await),
            false => None,
        };
        let at_work = self.at_work.clone();
        let alone = match ASKED_FOR_HOME.try_with(|_| ()) {
            Ok(()) => {
                let free = at_work.clone().write_owned();
                let free = tokio::time::timeout(HOME_WAITS_FOR_HELPER, free).await;
                Some(free.map_err(|_| ProviderError::Provider(HELPER_AT_WORK.into()))?)
            }
            Err(_) => None,
        };
        let (provider, data_dir) = (self.helper.clone(), self.data_dir.clone());
        let request = request.clone();
        let asked = async move {
            let _writer = writer;
            // The helper is at work until it has answered, also when the
            // caller has left.
            let _at_work = match alone {
                Some(alone) => alone.downgrade(),
                None => at_work.read_owned().await,
            };
            let asked = ObjectProviderRequest::deserialize(&request).ok();
            if let Some(Err(refusal)) = asked
                .as_ref()
                .map(|asked| refuse_moving_published_document(&data_dir, asked))
            {
                return Ok(provider_error_from("library_error", &refusal));
            }
            #[cfg(unix)]
            let photos = photos::Following::asked(&data_dir, &request).await;
            let mut answer = provider.send_raw_fenced(&request, fence).await?;
            log_failure_cause(&mut answer);
            if answer["data"].get(LEFT_LINKS).is_some() {
                let done = answer["status"] == "ok";
                let moves = asked.filter(|_| done).as_ref().and_then(LinksMove::asked);
                place_moved_links(&data_dir, moves, &mut answer["data"]);
            }
            let answer = Ok(answer);
            #[cfg(unix)]
            photos::end(photos, &answer).await;
            answer
        };
        let asked = asked.instrument(tracing::Span::current());
        tokio::spawn(asked.with_current_subscriber())
            .await
            .map_err(|err| ProviderError::Provider(format!("object provider task failed: {err}")))?
    }
}

pub struct ObjectProvider {
    data_dir: PathBuf,
    registry: Weak<ProviderRegistry>,
}

impl ObjectProvider {
    pub fn new(data_dir: PathBuf, registry: Weak<ProviderRegistry>) -> Self {
        Self { data_dir, registry }
    }
}

#[async_trait::async_trait]
impl Provider for ObjectProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "object provider does not support URI resource routing; use raw operations".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["object"]
    }

    fn name(&self) -> &'static str {
        "object-provider"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let request = match serde_json::from_value::<ObjectProviderRequest>(request.clone()) {
            Ok(request) => request,
            Err(err) => return Ok(provider_error("invalid_request", &err.to_string())),
        };

        let data_dir = self.data_dir.clone();
        let marketplace_buy = request.is_marketplace_buy();
        let result = match request {
            ObjectProviderRequest::PublishProgress {
                principal_id,
                uri,
                custody_mint_id,
            } => {
                if let Some(registry) = self.registry.upgrade() {
                    quorum_listing::publish_progress_with_holder_status(
                        &data_dir,
                        &registry,
                        &principal_id,
                        &uri,
                        custody_mint_id.as_deref(),
                    )
                    .await
                } else {
                    library_publish_progress(&data_dir, &principal_id, &uri)
                }
            }
            ObjectProviderRequest::Publish {
                principal_id,
                uri,
                if_revision,
                protection,
            } => {
                let context = match LibraryContext::existing(&data_dir, &principal_id) {
                    Ok(context) => context,
                    Err(err) => return Ok(provider_error_from("library_error", &err)),
                };
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "library_error",
                        "object provider registry unavailable",
                    ));
                };
                library_publish_in_context(
                    &data_dir,
                    registry,
                    &context,
                    &uri,
                    if_revision.as_deref(),
                    protection.map(|protection| *protection),
                    None,
                )
                .await
            }
            ObjectProviderRequest::Unpublish {
                principal_id,
                uri,
                if_revision,
            } => {
                let context = match LibraryContext::existing(&data_dir, &principal_id) {
                    Ok(context) => context,
                    Err(err) => return Ok(provider_error_from("library_error", &err)),
                };
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "library_error",
                        "object provider registry unavailable",
                    ));
                };
                library_unpublish_in_context(
                    &data_dir,
                    registry,
                    &context,
                    &uri,
                    if_revision.as_deref(),
                )
                .await
            }
            ObjectProviderRequest::Repair {
                principal_id,
                uri,
                only_shared,
            } => {
                let context = match LibraryContext::existing(&data_dir, &principal_id) {
                    Ok(context) => context,
                    Err(err) => return Ok(provider_error_from("library_error", &err)),
                };
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "library_error",
                        "object provider registry unavailable",
                    ));
                };
                library_repair_in_context(&data_dir, registry, &context, &uri, only_shared).await
            }
            request @ (ObjectProviderRequest::ListRuntimeCustody { .. }
            | ObjectProviderRequest::ImportRuntimeCustody { .. }
            | ObjectProviderRequest::DiscardProtection { .. }
            | ObjectProviderRequest::UnfinishedProtections { .. }
            | ObjectProviderRequest::Buy { .. }
            | ObjectProviderRequest::BuyOffer { .. }
            | ObjectProviderRequest::DownloadOwnedCopy { .. }
            | ObjectProviderRequest::OpenViewer { .. }
            | ObjectProviderRequest::ReadViewer { .. }
            | ObjectProviderRequest::CloseViewer { .. }) => {
                let Some(registry) = self.registry.upgrade() else {
                    return Ok(provider_error(
                        "library_error",
                        "object provider registry unavailable",
                    ));
                };
                handle_runtime_custody_library_request(
                    data_dir,
                    registry,
                    request,
                    None,
                    LibraryRequestRoute::UnverifiedCaller,
                )
                .await
            }
            request => match request.route() {
                ObjectOpRoute::Coordinator => Err(anyhow!(
                    "library content operation requires Runtime content coordinator"
                )),
                ObjectOpRoute::SpacesOnly => {
                    Err(anyhow!("library sync is only supported for Spaces objects"))
                }
                ObjectOpRoute::Helper => handle_library_request_serialized(data_dir, request).await,
            },
        };

        Ok(match result {
            Ok(data) => provider_ok(data),
            Err(err) => marketplace_buy_error_from(marketplace_buy, &err),
        })
    }
}

/// Bind the admitted object pipe to its own Home. The registry and trace
/// paths only see the caller's typed request. Admission runs at dispatch.
#[cfg(unix)]
pub fn bind_object_bridge(
    bridge: &elastos_runtime::provider::ProviderBridge,
    data_dir: &Path,
) -> Result<(), elastos_runtime::provider::bridge::BridgeError> {
    use elastos_runtime::provider::bridge::BridgeError;
    let dir = data_dir.to_owned();
    let admit = move |line: String| {
        object_line(&dir, &line).map_err(|e| provider_error_from("library_error", &e).to_string())
    };
    bridge
        .object_admission
        .set(Arc::new(admit))
        .map_err(|_| BridgeError::Refused("object bridge already bound".into()))
}

#[cfg(any(unix, test))]
fn object_line(data_dir: &Path, line: &str) -> anyhow::Result<ObjectLine> {
    use crate::auth::{self, ResolvedPrincipalRoot};
    use ObjectProviderRequest as Op;
    let mut request: Value = serde_json::from_str(line)?;
    let op = Op::deserialize(&request)?;
    // Coordinator ops stay in Runtime. Refuse before Auth or key unwrap.
    op.require_helper_route()?;
    let principal = op.principal_id();
    let resolved = ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal)?;
    let root = resolved.localhost_root();
    let mut key = None;
    let roots = matches!(op, Op::Roots { .. });
    let browse = matches!(op, Op::List { .. } | Op::Stat { .. });
    let snapshot = || -> anyhow::Result<_> {
        let protection = auth::load_principal_root_protection(data_dir, principal, root)?;
        let locked = if protection.is_some() {
            match auth::reads::archive_key_state(data_dir) {
                Ok(state) => state.locked,
                Err(error)
                    if browse
                        && [
                            crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING,
                            #[cfg(unix)]
                            auth::archive_custody::KEY_LOST,
                        ]
                        .contains(&error.to_string().as_str()) =>
                {
                    true
                }
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        Ok((protection, locked))
    };
    // Only metadata can use an unfenced snapshot. Content takes bridge I/O,
    // shared local lifecycle (0 ms), then shared parent lifecycle (0 ms).
    // Inspection takes the Auth directory flock without waiting for a Home transition.
    let mut local = None;
    let mut parent_lifecycle = None;
    let mut read_locked = || {
        local = Some(auth::reads::share_principal_root_lifecycle(data_dir, true)?);
        snapshot()
    };
    let (protection, locked) = if roots || browse {
        match snapshot()? {
            state if roots || state.1 => state,
            _ => read_locked()?,
        }
    } else {
        read_locked()?
    };
    let access = if roots || locked && browse {
        local = None;
        json!({"mode":"metadata"})
    } else if let Some(protection) = protection {
        if locked {
            return Err(crate::home_key_custody::HomeLockedError.into());
        }
        key = Some(auth::principal_root_data_key_from_protection(
            data_dir,
            &protection,
        )?);
        json!({"mode":"protected","data_key_id":protection.data_key_id})
    } else {
        parent_lifecycle = auth::reads::guard_child_root(data_dir, principal, root)?;
        json!({"mode":"stored_unprotected"})
    };
    request["_runtime_object_authority"] = json!({
        "schema":"elastos.object-authority/v1", "version":1,
        "principal_id":principal, "root":root, "access":access
    });
    // Append the fixed-size field last. Reserve before writing any secret so
    // reallocation cannot abandon an unwiped copy.
    let mut wire = zeroize::Zeroizing::new(request.to_string());
    if let Some(key) = key {
        use std::fmt::Write;
        wire.reserve(96);
        wire.pop();
        wire.push_str(r#","_runtime_object_dek":""#);
        for byte in key.here()?.iter() {
            write!(wire, "{byte:02x}")?;
        }
        wire.push_str(r#""}"#);
    }
    anyhow::ensure!(
        wire.len() <= MAX_OBJECT_LINE_BYTES,
        "object request too large"
    );
    #[cfg(not(unix))]
    let _ = (local, parent_lifecycle);
    Ok(ObjectLine {
        wire: Box::new(KeyText(wire)),
        #[cfg(unix)]
        lifecycle: match local {
            Some(local) => ObjectLifecycle::Content {
                local,
                parent: parent_lifecycle,
            },
            None => ObjectLifecycle::Metadata,
        },
    })
}

/// Bypass StdinLock's process-wide buffer. The Unix object fence permits
/// reading the inherited pipe but does not permit duplicating its descriptor.
pub fn read_object_stdin(
    dispatch: impl FnMut(serde_json::Result<Value>) -> bool,
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        struct Pipe;
        impl std::io::Read for Pipe {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                Ok(nix::unistd::read(std::io::stdin(), buf)?)
            }
        }
        read_object_pipe(Pipe, MAX_OBJECT_LINE_BYTES, dispatch)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        let handle = std::io::stdin().as_handle().try_clone_to_owned()?;
        read_object_pipe(std::fs::File::from(handle), MAX_OBJECT_LINE_BYTES, dispatch)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dispatch;
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

// Fits a base64-encoded 100 MiB Library upload plus its authority envelope.
#[cfg(any(unix, windows, test))]
const MAX_OBJECT_LINE_BYTES: usize = elastos_common::MAX_WHOLE_CONTENT_BYTES;

/// Read the private pipe without leaving consumed bytes in a buffered reader.
/// The callback returns false on shutdown or when the reply pipe closes.
#[cfg(any(unix, windows))]
fn read_object_pipe(
    mut input: impl std::io::Read,
    max_line: usize,
    mut dispatch: impl FnMut(serde_json::Result<Value>) -> bool,
) -> std::io::Result<()> {
    use zeroize::{Zeroize, Zeroizing};
    const INITIAL: usize = 8192;
    // One extra byte distinguishes a full valid line (newline or EOF) from overflow.
    let capacity = max_line + 1;
    let mut buffer = Zeroizing::new(vec![0u8; INITIAL.min(capacity)]);
    let mut used = 0;
    loop {
        if used == capacity {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "object request too large",
            ));
        }
        if used == 0 && buffer.len() > INITIAL {
            buffer = Zeroizing::new(vec![0; INITIAL]);
        } else if used == buffer.len() {
            // Growing in place could abandon a partially received key.
            let mut larger = Zeroizing::new(vec![0; (used * 2).min(capacity)]);
            larger[..used].copy_from_slice(&buffer);
            buffer = larger;
        }
        let n = match input.read(&mut buffer[used..]) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        // As with lines(), deliver a final record without a trailing newline.
        if n == 0 {
            buffer[used] = b'\n';
        }
        let end = used + n.max(1);
        let mut start = 0;
        for i in used..end {
            if buffer[i] == b'\n' {
                let line = &mut buffer[start..=i];
                let request = (!line.trim_ascii().is_empty()).then(|| serde_json::from_slice(line));
                line.zeroize();
                if request.is_some_and(|request| !dispatch(request)) {
                    return Ok(());
                }
                start = i + 1;
            }
        }
        if n == 0 {
            return Ok(());
        }
        used = end - start;
        if start != 0 {
            buffer.copy_within(start..end, 0);
            buffer[used..end].zeroize();
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) async fn register_test_object(registry: &Arc<ProviderRegistry>, dir: &Path) {
    let provider = ObjectProvider::new(dir.to_owned(), Arc::downgrade(registry));
    registry
        .register_sub_provider("object", Arc::new(provider))
        .await
        .unwrap();
}

/// Local callers borrow the original request until admission.
pub fn handle_object_provider_raw_request(data_dir: &Path, request: &Value) -> Value {
    dispatch_object_request(data_dir, std::borrow::Cow::Borrowed(request))
}

/// The pipe reader transfers its decoded message so the helper can erase
/// the key in the original allocation.
pub fn handle_owned_object_provider_request(data_dir: &Path, request: Value) -> Value {
    dispatch_object_request(data_dir, std::borrow::Cow::Owned(request))
}

/// Only the helper receives an admitted envelope. Runtime always resolves
/// its own authority, for both borrowed and owned input.
fn dispatch_object_request(data_dir: &Path, request: std::borrow::Cow<'_, Value>) -> Value {
    if elastos_identity::object_helper_process() {
        return handle_admitted_object_request(data_dir, request.into_owned());
    }
    #[cfg(unix)]
    {
        admitted_local_request(data_dir, &request)
    }
    #[cfg(not(unix))]
    {
        unsupported_object_request(&request)
    }
}

#[cfg(any(not(unix), test))]
fn unsupported_object_request(request: &Value) -> Value {
    let Ok(op) = ObjectProviderRequest::deserialize(request) else {
        return provider_error("invalid_request", say!("server.invalid_object_request"));
    };
    if let Err(error) = op.require_helper_route() {
        return provider_error_from("library_error", &error);
    }
    provider_error(
        "library_error",
        say!("server.object_storage_is_unavailable_on_this"),
    )
}

#[cfg(test)]
pub(crate) use admitted_local_request as test_object_request;

#[cfg(any(unix, test))]
pub(crate) fn admitted_local_request(data_dir: &Path, request: &Value) -> Value {
    match object_line(data_dir, &request.to_string()) {
        Ok(line) => {
            handle_admitted_object_request(data_dir, serde_json::from_str(&line.wire).unwrap())
        }
        Err(e) => provider_error_from("library_error", &e),
    }
}

struct KeyText(zeroize::Zeroizing<String>);

impl std::ops::Deref for KeyText {
    type Target = String;
    fn deref(&self) -> &String {
        &self.0
    }
}

impl Drop for KeyText {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.0.as_mut_str().zeroize();
        #[cfg(all(test, unix))]
        context_tests::observe_wipe(self.0.as_bytes());
    }
}

fn handle_admitted_object_request(data_dir: &Path, mut raw: Value) -> Value {
    #[cfg(debug_assertions)]
    let before = crate::auth::reads::AUTH_LOOKUPS.get();
    let key = match raw
        .as_object_mut()
        .and_then(|obj| obj.remove("_runtime_object_dek"))
    {
        None => None,
        Some(Value::String(encoded)) => {
            let encoded = KeyText(zeroize::Zeroizing::new(encoded));
            match crate::auth::RootDataKey::decode(encoded.as_bytes()) {
                Ok(key) => Some(key),
                Err(_) => return provider_error("invalid_request", "invalid object key"),
            }
        }
        _ => return provider_error("invalid_request", "invalid object key"),
    };
    let context = LibraryContext::from_envelope(&raw);
    if let Some(obj) = raw.as_object_mut() {
        obj.remove("_runtime_object_authority");
    }
    let request = match serde_json::from_value::<ObjectProviderRequest>(raw) {
        Ok(request) => request,
        Err(err) => return provider_error("invalid_request", &err.to_string()),
    };

    let result = match request.route() {
        ObjectOpRoute::Coordinator => Err(anyhow!(
            "library content operation requires Runtime content coordinator"
        )),
        ObjectOpRoute::SpacesOnly => {
            Err(anyhow!("library sync is only supported for Spaces objects"))
        }
        ObjectOpRoute::Helper => context.and_then(|mut context| {
            context.authority.bind(key)?;
            handle_library_request_in_context(data_dir, &context, request)
        }),
    };

    #[cfg(debug_assertions)]
    assert_eq!(
        crate::auth::reads::AUTH_LOOKUPS.get(),
        before,
        "object helper accessed Auth"
    );
    match result {
        Ok(data) => provider_ok(data),
        Err(err) => provider_error_from("library_error", &err),
    }
}

const DESTINATION_EXISTS: &str = "library destination already exists";

fn name_is_taken() -> anyhow::Error {
    library_refusal("name_taken", DESTINATION_EXISTS)
}

/// Another window or app was first: what this request looked at is not there
/// any more as it was.
fn changed_meanwhile() -> anyhow::Error {
    library_refusal(
        "stale_revision",
        "library object revision precondition failed",
    )
}

mod new_entries;
use new_entries::NewEntries;

/// Saves a new file. The disk says in the same step whether the name is free,
/// so what came there since Library looked stays.
fn create_library_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    bytes: &[u8],
) -> anyhow::Result<()> {
    withdraw_missing_publication(data_dir, context, &target.uri)?;
    let made = context.write(data_dir, &target.uri, &target.path, bytes, true);
    made.map_err(or_name_is_taken)
}

fn or_name_is_taken(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<std::io::Error>() {
        Some(io) if io.kind() == std::io::ErrorKind::AlreadyExists => name_is_taken(),
        _ => error,
    }
}

fn or_changed_meanwhile(error: anyhow::Error) -> anyhow::Error {
    match error.is::<crate::auth::PrincipalRootObjectWriteConflict>() {
        true => changed_meanwhile(),
        false => error,
    }
}

/// The same for a folder: it joins none that somebody else made.
fn create_library_folder(data_dir: &Path, target: &LibraryTarget) -> anyhow::Result<()> {
    make_parent_folders(data_dir, &target.path)?;
    held(data_dir, &target.path)?
        .make_folder()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => name_is_taken(),
            _ => error.into(),
        })
}

fn says_name_is_taken(error: &anyhow::Error) -> bool {
    find_library_refusal(error).is_some_and(|refusal| refusal.code == "name_taken")
}

/// The name was taken, or the file was changed: nothing of this move stays.
fn somebody_was_first(error: &anyhow::Error) -> bool {
    find_library_refusal(error)
        .is_some_and(|refusal| matches!(refusal.code, "name_taken" | "stale_revision"))
}

fn upload_name_is_taken(home: &str, uri: &str) -> anyhow::Error {
    let then = "nothing was uploaded. Rename one of them, then upload again.";
    name_is_there(home, uri, then)
}

fn name_is_there(home: &str, uri: &str, then: &str) -> anyhow::Error {
    let (folder, name) = uri.rsplit_once('/').unwrap_or_default();
    let folder = match folder {
        folder if folder == home => "Home",
        folder => folder.rsplit('/').next().unwrap_or_default(),
    };
    let (folder, name) = (
        crate::auth::printable_text(folder),
        crate::auth::printable_text(name),
    );
    anyhow!("A file or folder named \"{name}\" is already in \"{folder}\", so {then}")
}

/// An upload replaces a file only when it names the revision that it replaces.
fn upload_creates_only(if_revision: Option<&str>) -> bool {
    if_revision.is_none_or(|revision| revision.trim().is_empty())
}

pub fn handle_library_upload_bytes(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    mime: Option<&str>,
    if_revision: Option<&str>,
    bytes: &[u8],
) -> anyhow::Result<Value> {
    let create_only = upload_creates_only(if_revision);
    let written = write_library_file_bytes(
        data_dir,
        principal_id,
        uri,
        mime,
        if_revision,
        create_only,
        bytes,
    );
    let object = match written {
        Err(err) if create_only && err.to_string() == DESTINATION_EXISTS => {
            // The same file again, as in a second try, is there already.
            let context = LibraryContext::existing(data_dir, principal_id)?;
            let target = library_target_in_context(data_dir, &context, uri)?;
            match read_library_file_bytes_in_context(data_dir, &context, &target) {
                Ok(there) if there == bytes => {
                    library_file_response(data_dir, &context, &target.uri, bytes)?
                }
                _ => return Err(upload_name_is_taken(context.root(), &target.uri)),
            }
        }
        written => written?,
    };
    #[cfg(unix)]
    photos::news(data_dir, principal_id, &object.uri);
    Ok(provider_ok(json!({
        "object": object,
        "transport": "raw-body",
    })))
}

/// The object that a person chose in Library for a post, as it is now. `None`
/// when `uri` is no file of their Library: it came from somewhere else.
#[cfg(unix)]
pub(crate) fn chat_file_look(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<Option<Value>> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let Ok(target) = library_target_in_context(data_dir, &context, uri) else {
        return Ok(None);
    };
    match library_object_in_context(data_dir, &context, &target.uri) {
        Ok(object) if object.kind == "file" => Ok(Some(serde_json::to_value(object)?)),
        Ok(_) => Ok(None),
        Err(_) if !target.path.exists() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Puts a file that a person posts from their device into their Library, in
/// the folder for its kind and under a name that is free there.
#[cfg(unix)]
pub(crate) fn chat_file_keep(
    data_dir: &Path,
    principal_id: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
) -> anyhow::Result<Value> {
    /// How many names it tries before it gives up.
    const NAMES: usize = 100;
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let folder = format!("{}/{}", context.root(), library_folder_for_mime(mime));
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    for number in 1..=NAMES {
        let uri = match number {
            1 => format!("{folder}/{name}"),
            number => format!("{folder}/{stem}-{number}{ending}"),
        };
        // The same bytes under the same name are the same file.
        match handle_library_upload_bytes(data_dir, principal_id, &uri, Some(mime), None, bytes) {
            Ok(saved) => return Ok(saved["data"]["object"].clone()),
            Err(error) => {
                let taken = upload_name_is_taken(context.root(), &uri).to_string();
                if number == NAMES || error.to_string() != taken {
                    return Err(error);
                }
            }
        }
    }
    bail!("no name is free")
}

/// Why an upload was not saved. A disk that is full now, though there was room
/// a moment ago, has the code that Library knows: what arrived waits there.
pub(crate) fn upload_refusal(error: &anyhow::Error) -> Value {
    let mut refusal = provider_error_from("library_error", error);
    if is_full_disk(error) {
        refusal["code"] = json!("not_enough_space");
    }
    refusal
}

pub(crate) async fn handle_library_upload_bytes_runtime(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    principal_id: &str,
    uri: &str,
    mime: Option<&str>,
    if_revision: Option<&str>,
    bytes: &[u8],
) -> anyhow::Result<Value> {
    if is_webspace_uri(uri) {
        let uri = clean_webspace_uri(uri)?;
        let upload = async {
            let seen = webspace_seen(data_dir, &registry, &uri, if_revision).await?;
            let create_only = seen.is_none();
            let written = webspace_write_bytes(&registry, &uri, bytes, create_only, seen).await;
            let receipt = written.map_err(|error| match says_name_is_taken(&error) {
                true => upload_name_is_taken("", &uri),
                false => error,
            })?;
            let object = webspace_stat_object(data_dir, &registry, &uri).await?;
            Ok(provider_ok(json!({
                "object": object,
                "transport": "raw-body",
                "provider_receipt": receipt,
            })))
        };
        return crate::built_webspaces::asked_by(Some(principal_id), None, upload).await;
    }
    let _serialized = PUBLICATIONS.lock().await;
    handle_library_upload_bytes(data_dir, principal_id, uri, mime, if_revision, bytes)
}

pub(crate) struct LibraryDownloadBytes {
    pub(crate) filename: String,
    pub(crate) mime: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LibraryArchiveFormat {
    TarGz,
    Zip,
}

impl LibraryArchiveFormat {
    pub(crate) fn parse(value: Option<&str>) -> anyhow::Result<Self> {
        match value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("tar.gz")
            .to_ascii_lowercase()
            .as_str()
        {
            "tar.gz" | "tgz" | "gzip" | "gz" => Ok(Self::TarGz),
            "zip" => Ok(Self::Zip),
            other => bail!("unsupported Library archive format: {other}"),
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::TarGz => "application/gzip",
            Self::Zip => "application/zip",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::TarGz => "tar.gz",
            Self::Zip => "zip",
        }
    }
}

pub(crate) fn handle_library_download_bytes_with_format(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<LibraryDownloadBytes> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let (object, filename, bytes) =
        library_download_object_in_context(data_dir, &context, uri, archive_format)?;
    Ok(LibraryDownloadBytes {
        filename,
        mime: object.mime,
        bytes,
    })
}

pub(crate) fn handle_library_download_selection_bytes_with_format(
    data_dir: &Path,
    principal_id: &str,
    uris: &[String],
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<LibraryDownloadBytes> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let (filename, bytes) = archive_library_selection(data_dir, &context, uris, archive_format)?;
    Ok(LibraryDownloadBytes {
        filename,
        mime: archive_format.mime().to_string(),
        bytes,
    })
}

pub(crate) async fn handle_library_download_bytes_runtime(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    principal_id: &str,
    uri: &str,
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<LibraryDownloadBytes> {
    if is_webspace_uri(uri) {
        let download = webspace_download_bytes(data_dir, &registry, uri);
        return crate::built_webspaces::asked_by(Some(principal_id), None, download).await;
    }
    handle_library_download_bytes_with_format(data_dir, principal_id, uri, archive_format)
}

pub(crate) async fn handle_library_download_selection_bytes_runtime(
    data_dir: &Path,
    principal_id: &str,
    uris: &[String],
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<LibraryDownloadBytes> {
    if uris.iter().any(|uri| is_webspace_uri(uri)) {
        bail!("Spaces selections cannot be archived from Library yet");
    }
    handle_library_download_selection_bytes_with_format(
        data_dir,
        principal_id,
        uris,
        archive_format,
    )
}

/// Handle one Library request with Runtime coordination available.
///
/// This bridge keeps publish/share/status content effects Runtime-mediated so
/// Library never gains raw content, Carrier, Kubo/IPFS, or backend authority.
pub async fn handle_object_provider_runtime_request(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    request: &Value,
) -> Value {
    handle_object_provider_runtime_request_with_gateway(ObjectProviderRuntimeRequest {
        data_dir,
        registry,
        request,
        gateway_authority: None,
        route: LibraryRequestRoute::UnverifiedCaller,
    })
    .await
}

/// One object-provider request the Runtime mediates. A field added here leaves
/// every caller that builds it alone.
pub(crate) struct ObjectProviderRuntimeRequest<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) registry: Arc<ProviderRegistry>,
    pub(crate) request: &'a Value,
    pub(crate) gateway_authority: Option<(
        &'a crate::api::gateway::GatewayState,
        &'a crate::api::gateway::RuntimeWalletAuthority,
    )>,
    pub(crate) route: LibraryRequestRoute,
}

pub(crate) async fn handle_object_provider_runtime_request_with_gateway(
    runtime_request: ObjectProviderRuntimeRequest<'_>,
) -> Value {
    let ObjectProviderRuntimeRequest {
        data_dir,
        registry,
        request,
        gateway_authority,
        route,
    } = runtime_request;
    let raw = request;
    let request = match serde_json::from_value::<ObjectProviderRequest>(request.clone()) {
        Ok(request) => request,
        Err(err) => return provider_error("invalid_request", &err.to_string()),
    };

    let data_dir = data_dir.to_path_buf();
    let marketplace_buy = request.is_marketplace_buy();
    if library_request_touches_webspace(&request) {
        let result = handle_library_webspace_request(&data_dir, &registry, request).await;
        return match result {
            Ok(data) => provider_ok(data),
            Err(err) => provider_error_from("library_error", &err),
        };
    }

    if request.route() == ObjectOpRoute::SpacesOnly {
        return provider_error(
            "library_error",
            "library sync is only supported for Spaces objects",
        );
    }

    let result = match request {
        ObjectProviderRequest::Publish {
            principal_id,
            uri,
            if_revision,
            protection,
        } => {
            let context = match LibraryContext::existing(&data_dir, &principal_id) {
                Ok(context) => context,
                Err(err) => return provider_error_from("library_error", &err),
            };
            Box::pin(library_publish_in_context(
                &data_dir,
                registry,
                &context,
                &uri,
                if_revision.as_deref(),
                protection.map(|protection| *protection),
                gateway_authority,
            ))
            .await
        }
        ObjectProviderRequest::PublishProgress {
            principal_id,
            uri,
            custody_mint_id,
        } => {
            quorum_listing::publish_progress_with_holder_status(
                &data_dir,
                &registry,
                &principal_id,
                &uri,
                custody_mint_id.as_deref(),
            )
            .await
        }
        ObjectProviderRequest::Unpublish {
            principal_id,
            uri,
            if_revision,
        } => {
            let context = match LibraryContext::existing(&data_dir, &principal_id) {
                Ok(context) => context,
                Err(err) => return provider_error_from("library_error", &err),
            };
            library_unpublish_in_context(
                &data_dir,
                registry,
                &context,
                &uri,
                if_revision.as_deref(),
            )
            .await
        }
        ObjectProviderRequest::Repair {
            principal_id,
            uri,
            only_shared,
        } => {
            let context = match LibraryContext::existing(&data_dir, &principal_id) {
                Ok(context) => context,
                Err(err) => return provider_error_from("library_error", &err),
            };
            library_repair_in_context(&data_dir, registry, &context, &uri, only_shared).await
        }
        request @ (ObjectProviderRequest::ListRuntimeCustody { .. }
        | ObjectProviderRequest::ImportRuntimeCustody { .. }
        | ObjectProviderRequest::DiscardProtection { .. }
        | ObjectProviderRequest::UnfinishedProtections { .. }
        | ObjectProviderRequest::Buy { .. }
        | ObjectProviderRequest::BuyOffer { .. }
        | ObjectProviderRequest::DownloadOwnedCopy { .. }
        | ObjectProviderRequest::OpenViewer { .. }
        | ObjectProviderRequest::ReadViewer { .. }
        | ObjectProviderRequest::CloseViewer { .. }) => {
            // Boxed: the runtime custody operations are large futures, and
            // inlining them here would copy each one through every caller's
            // stack frame on the way down.
            Box::pin(handle_runtime_custody_library_request(
                data_dir,
                registry,
                request,
                gateway_authority,
                route,
            ))
            .await
        }
        ObjectProviderRequest::Sync { .. } => {
            Err(anyhow!("library sync is only supported for Spaces objects"))
        }
        _ => match registry.send_raw("object", raw).await {
            Ok(mut reply) => {
                fill_fenced_library_fields(&data_dir, &mut reply);
                return reply;
            }
            Err(ProviderError::NoProvider(_)) => {
                return provider_error("provider_unavailable", "object provider unavailable");
            }
            Err(err) => Err(err.into()),
        },
    };

    match result {
        Ok(data) => provider_ok(data),
        Err(err) => marketplace_buy_error_from(marketplace_buy, &err),
    }
}

/// File operations that move, check or retire publication records run under
/// `PUBLICATIONS`. Creating a file can retire a record at its destination.
async fn handle_library_request_serialized(
    data_dir: PathBuf,
    request: ObjectProviderRequest,
) -> anyhow::Result<Value> {
    let touches_records = matches!(
        request,
        ObjectProviderRequest::Rename { .. }
            | ObjectProviderRequest::Write { .. }
            | ObjectProviderRequest::Copy { .. }
            | ObjectProviderRequest::CompressArchive { .. }
            | ObjectProviderRequest::ExtractArchive { .. }
            | ObjectProviderRequest::ArchiveExtractEntries { .. }
            | ObjectProviderRequest::Share { .. }
            | ObjectProviderRequest::Move { .. }
            | ObjectProviderRequest::Trash { .. }
            | ObjectProviderRequest::Restore { .. }
            | ObjectProviderRequest::DeletePermanently { .. }
            | ObjectProviderRequest::EmptyTrash { .. }
    );
    let writer = match touches_records {
        true => Some(PUBLICATIONS.lock().await),
        false => None,
    };
    #[cfg(unix)]
    let photos = photos::Following::begin(&data_dir, &request).await;
    let answer = tokio::task::spawn_blocking(move || {
        let _writer = writer;
        handle_library_request(&data_dir, request)
    })
    .await
    .map_err(|err| anyhow!("object provider task failed: {err}"))
    .and_then(|result| result);
    #[cfg(unix)]
    photos.end(answer.as_ref().ok()).await;
    answer
}

async fn handle_library_webspace_request(
    data_dir: &Path,
    registry: &ProviderRegistry,
    request: ObjectProviderRequest,
) -> anyhow::Result<Value> {
    match request {
        ObjectProviderRequest::List {
            principal_id,
            uri,
            from,
            max,
            ..
        } => {
            let uri = clean_webspace_uri(uri.as_deref().unwrap_or("localhost://WebSpaces"))?;
            webspace_try_refresh_index_from_adapter(data_dir, registry, &uri).await?;
            let data = webspace_provider_data(
                registry,
                json!({
                    "op": "list",
                    "path": uri,
                    "token": "",
                }),
                "list",
            )
            .await?;
            let entries: Vec<WebSpaceDirEntry> = serde_json::from_value(data)
                .context("webspace-provider list response has invalid entries")?;
            let mut objects = {
                let offers = HomeOffers::new(data_dir);
                let object = |entry| webspace_entry_object(&offers, &uri, entry);
                let objects = entries.into_iter().map(object);
                objects.collect::<anyhow::Result<Vec<_>>>()?
            };
            if uri == "localhost://WebSpaces" {
                objects.push(localhost_space_pointer_object(data_dir, &principal_id)?);
                sort_spaces_root_objects(&mut objects);
            }
            let object = webspace_stat_object(data_dir, registry, &uri).await?;
            let total = objects.len();
            let mut answer = json!({ "uri": uri, "object": object });
            if let Some(max) = max {
                objects = objects.into_iter().skip(from).take(max).collect();
                answer["total"] = json!(total);
            }
            answer["objects"] = json!(objects);
            Ok(answer)
        }
        ObjectProviderRequest::Stat { uri, .. } => {
            let uri = clean_webspace_uri(&uri)?;
            Ok(json!({
                "object": webspace_stat_object(data_dir, registry, &uri).await?,
            }))
        }
        ObjectProviderRequest::Read { uri, .. } | ObjectProviderRequest::Download { uri, .. } => {
            let uri = clean_webspace_uri(&uri)?;
            let (object, content) = webspace_read_bytes(data_dir, registry, &uri).await?;
            Ok(json!({
                "object": object,
                "encoding": "base64",
                "data": base64::engine::general_purpose::STANDARD.encode(content),
            }))
        }
        ObjectProviderRequest::ArchiveEntries { uri, most, .. } => {
            let uri = clean_webspace_uri(&uri)?;
            let (object, bytes) = webspace_read_bytes(data_dir, registry, &uri).await?;
            let archive_name = object.name.clone();
            let object = webspace_archive_object(object);
            archive_entries_for_object(object, &uri, &archive_name, bytes, most)
        }
        ObjectProviderRequest::ArchivePreviewEntry {
            uri,
            entry,
            entry_number,
            if_revision,
            ..
        } => {
            let uri = clean_webspace_uri(&uri)?;
            let (object, bytes) = webspace_read_bytes(data_dir, registry, &uri).await?;
            check_object_revision(&object, if_revision.as_deref())?;
            let archive_name = object.name.clone();
            archive_preview_entry_for_object(
                data_dir,
                webspace_archive_object(object),
                &uri,
                &archive_name,
                bytes,
                ArchiveMember {
                    path: &entry,
                    number: entry_number,
                },
            )
        }
        ObjectProviderRequest::ArchiveExtractEntries {
            principal_id,
            uri,
            destination_uri,
            entries,
            entry_numbers,
            conflict_policy,
            if_revision,
            cancel,
            create_new_destination,
            if_destination,
        } => {
            let (source_uri, archive_name, bytes) = if is_webspace_uri(uri.as_str()) {
                let uri = clean_webspace_uri(&uri)?;
                let (object, bytes) = webspace_read_bytes(data_dir, registry, &uri).await?;
                check_object_revision(&object, if_revision.as_deref())?;
                let archive_name = object.name.clone();
                (uri, archive_name, bytes)
            } else {
                let target = library_target(data_dir, &principal_id, &uri)?;
                check_revision(data_dir, &principal_id, &target.uri, if_revision.as_deref())?;
                let archive_name = library_archive_name(&target, "selected extraction")?;
                let bytes = read_library_file_bytes(data_dir, &principal_id, &target)?;
                (target.uri.clone(), archive_name, bytes)
            };
            let request = ArchiveExtractRequest {
                source_uri: &source_uri,
                archive_name: &archive_name,
                destination_uri: &destination_uri,
                entries: ArchiveSelection {
                    paths: &entries,
                    numbers: entry_numbers,
                },
                conflict_policy: conflict_policy.as_deref(),
                cancel,
                create_new_destination,
                if_destination: if_destination.as_deref(),
            };
            if is_webspace_uri(destination_uri.as_str()) {
                extract_archive_entries_to_webspace_destination(
                    data_dir,
                    registry,
                    &principal_id,
                    bytes,
                    request,
                )
                .await
            } else {
                let _serialized = PUBLICATIONS.lock().await;
                extract_archive_entries_to_local_destination(
                    data_dir,
                    &principal_id,
                    bytes,
                    request,
                )
            }
        }
        ObjectProviderRequest::Sync { principal_id, uri } => {
            let _ = principal_id;
            let uri = clean_webspace_uri(&uri)?;
            let receipt = webspace_sync_bytes(data_dir, registry, &uri).await?;
            Ok(json!({
                "object": receipt.get("object").cloned().unwrap_or(Value::Null),
                "receipt": receipt,
            }))
        }
        ObjectProviderRequest::Status { uri, .. } => {
            let uri = clean_webspace_uri(&uri)?;
            Ok(json!({
                "object": webspace_stat_object(data_dir, registry, &uri).await?,
                "published": null,
            }))
        }
        ObjectProviderRequest::Write {
            uri,
            data,
            if_revision,
            create_only,
            ..
        } => {
            let uri = clean_webspace_uri(&uri)?;
            let seen = webspace_seen(data_dir, registry, &uri, if_revision.as_deref()).await?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .context("library WebSpace write data must be base64")?;
            let receipt = webspace_write_bytes(registry, &uri, &bytes, create_only, seen).await?;
            Ok(json!({
                "object": webspace_stat_object(data_dir, registry, &uri).await?,
                "receipt": receipt,
            }))
        }
        ObjectProviderRequest::Mkdir {
            parent_uri, name, ..
        } => {
            let parent_uri = clean_webspace_uri(&parent_uri)?;
            let uri = child_uri(&parent_uri, &name)?;
            let receipt = webspace_mkdir(registry, &uri).await?;
            Ok(json!({
                "object": webspace_stat_object(data_dir, registry, &uri).await?,
                "receipt": receipt,
            }))
        }
        ObjectProviderRequest::DeletePermanently {
            uri, if_revision, ..
        } => {
            let uri = clean_webspace_uri(&uri)?;
            let seen = webspace_seen(data_dir, registry, &uri, if_revision.as_deref()).await?;
            let receipt = webspace_delete_permanently(registry, &uri, seen).await?;
            Ok(json!({
                "deleted_uri": uri,
                "receipt": receipt,
            }))
        }
        _ => Err(anyhow!(
            "Spaces operation is not supported by the current resolver lifecycle model"
        )),
    }
}

fn handle_library_request(
    data_dir: &Path,
    request: ObjectProviderRequest,
) -> anyhow::Result<Value> {
    let context = LibraryContext::existing(data_dir, request.principal_id())?;
    let moves = LinksMove::asked(&request);
    let mut answer = handle_library_request_in_context(data_dir, &context, request)?;
    place_moved_links(data_dir, moves, &mut answer);
    Ok(answer)
}

/// Every arm uses this admitted context. Every arm that can change storage
/// asks the store's mutation guard before touching anything.
fn handle_library_request_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    request: ObjectProviderRequest,
) -> anyhow::Result<Value> {
    if request.principal_id() != context.principal_id() {
        bail!("Library context principal does not match the request");
    }
    match request {
        ObjectProviderRequest::Roots { principal_id: _ } => {
            Ok(json!({ "roots": library_roots_in_context(data_dir, context)? }))
        }
        ObjectProviderRequest::PublishProgress {
            principal_id: _,
            uri,
            custody_mint_id: _,
        } => library_publish_progress(data_dir, context.principal_id(), &uri),
        ObjectProviderRequest::List {
            principal_id: _,
            uri,
            from,
            max,
            ahead,
            rows,
        } => {
            let root = context.root().to_string();
            let uri = uri.unwrap_or_else(|| root.clone());
            // Only signing-key custody refusals surface their reason on the
            // list message; every other list refusal keeps the existing
            // wrapper and leaves its cause chain in the Runtime log.
            // Test `library_list_keeps_existing_wrapper_for_non_custody_refusals`
            // fails if non-custody errors are flattened into the message.
            let target = library_target_from_root(data_dir, &root, &uri).map_err(|err| {
                if let Some(custody) = err.downcast_ref::<AgentSigningCustodyRefusal>() {
                    anyhow!("Library list at {uri}: {custody}")
                } else {
                    err.context(format!("Library list at {uri}"))
                }
            })?;
            match object_kind(data_dir, &target)? {
                None if max.is_some() => {
                    return Ok(json!({ "uri": target.uri, "objects": [], "total": 0 }))
                }
                None => return Ok(json!({ "uri": target.uri, "objects": [] })),
                Some(NameKind::Folder) => {}
                Some(NameKind::Link) => return Err(linked_object_refusal()),
                Some(_) => bail!("library list target must be a directory"),
            }
            let entries = held_entries(data_dir, &target)?;
            let mut listing = Listing::begin(data_dir, context, &target, &entries);
            listing.rows = rows;
            if let Some(files) = listing
                .files
                .take_if(|files| ahead && files.takes_long(&entries))
            {
                files.leave_for_later();
                return Ok(json!({ "uri": target.uri, "objects": [], "later": true }));
            }
            let mut children = Vec::with_capacity(entries.len());
            for (name, entry) in &entries {
                if browsers_files::left_out(&target.uri, &target.path, name) {
                    continue;
                }
                let child_uri = format!("{}/{}", target.uri.trim_end_matches('/'), name);
                // Ancestors of the signing-key folder stay listable. The
                // custody child itself is omitted, the same way `.AppData`
                // is omitted from the principal root listing.
                // Test `library_refuses_archive_replace_and_mutations_on_agent_signing_custody_ancestors`
                // fails if this skip is removed.
                if crate::provider_resource::in_agent_signing_custody(&child_uri) {
                    continue;
                }
                // An app's folder is left out the same way.
                if crate::app_data::in_an_apps_folder(&child_uri, &target.path.join(name)) {
                    continue;
                }
                let kind = match entry.kind {
                    NameKind::Folder => 0,
                    NameKind::Link => 2,
                    _ => 1,
                };
                children.push((kind, name.to_lowercase(), child_uri, name, entry));
            }
            children.sort_by(|a, b| (a.0, &a.1, &a.2).cmp(&(b.0, &b.1, &b.2)));
            let total = children.len();
            let part = children.into_iter().skip(from).take(max.unwrap_or(total));
            let mut objects = Vec::new();
            for (_, _, child_uri, name, entry) in part {
                let one = Some((name.as_str(), entry));
                objects.push(library_object(
                    data_dir,
                    context,
                    &child_uri,
                    &mut listing,
                    one,
                    None,
                )?);
            }
            if let Some(mut files) = listing.files {
                if max.is_some() {
                    files.keep_the_rest(&entries);
                }
                files.close(data_dir, context);
            }
            let mut answer = json!({ "uri": target.uri, "objects": objects });
            if max.is_some() {
                answer["total"] = json!(total);
            }
            Ok(answer)
        }
        ObjectProviderRequest::Stat {
            principal_id: _,
            uri,
        } => Ok(json!({ "object": library_object_in_context(data_dir, context, &uri)? })),
        ObjectProviderRequest::Search {
            principal_id: _,
            query,
            limit,
            look,
        } => search::answer(data_dir, context, &query, limit, look),
        ObjectProviderRequest::Read {
            principal_id: _,
            uri,
        } => {
            let target = library_target_in_context(data_dir, context, &uri)?;
            if object_kind(data_dir, &target)? != Some(NameKind::File) {
                bail!("library read target must be a file");
            }
            let bytes = read_library_file_bytes_in_context(data_dir, context, &target)?;
            Ok(json!({
                "object": library_file_response(data_dir, context, &target.uri, &bytes)?,
                "encoding": "base64",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }))
        }
        ObjectProviderRequest::Download {
            principal_id: _,
            uri,
        } => {
            let (object, filename, bytes) = library_download_object_in_context(
                data_dir,
                context,
                &uri,
                LibraryArchiveFormat::TarGz,
            )?;
            Ok(json!({
                "object": object,
                "encoding": "base64",
                "filename": filename,
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }))
        }
        ObjectProviderRequest::ExtractArchive {
            principal_id: _,
            uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            let (extracted_uri, note) = extract_library_archive(data_dir, context, &target)?;
            let object = library_object_in_context(data_dir, context, &extracted_uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "extract_archive",
                &extracted_uri,
                json!({
                    "source_uri": target.uri,
                    "object": object.clone(),
                }),
            )?;
            Ok(json!({
                "object": object,
                "source_uri": target.uri,
                "note": note,
            }))
        }
        ObjectProviderRequest::ArchiveEntries {
            principal_id: _,
            uri,
            most,
        } => {
            let target = library_target_in_context(data_dir, context, &uri)?;
            library_archive_entries(data_dir, context, &target, most)
        }
        ObjectProviderRequest::ArchivePreviewEntry {
            principal_id: _,
            uri,
            entry,
            entry_number,
            if_revision,
        } => {
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            archive_preview_entry(
                data_dir,
                context,
                &target,
                ArchiveMember {
                    path: &entry,
                    number: entry_number,
                },
            )
        }
        ObjectProviderRequest::ArchiveExtractEntries {
            principal_id: _,
            uri,
            destination_uri,
            entries,
            entry_numbers,
            conflict_policy,
            if_revision,
            cancel,
            create_new_destination,
            if_destination,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            let mark = if_destination.as_deref();
            extract_library_archive_entries(
                data_dir,
                context,
                &target,
                (&destination_uri, create_new_destination, mark),
                ArchiveSelection {
                    paths: &entries,
                    numbers: entry_numbers,
                },
                conflict_policy.as_deref(),
                cancel,
            )
        }
        ObjectProviderRequest::CompressArchive {
            principal_id: _,
            uri,
            uris,
            if_revision,
        } => {
            context.guard_mutation()?;
            let object = compress_library_archive(
                data_dir,
                context,
                uri.as_deref(),
                &uris,
                if_revision.as_deref(),
            )?;
            Ok(json!({ "object": object }))
        }
        ObjectProviderRequest::Write {
            principal_id: _,
            uri,
            data,
            mime,
            if_revision,
            create_only,
        } => {
            context.guard_mutation()?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .context("library write data must be base64")?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            if is_trash_uri(&target.localhost_root, &target.uri) {
                bail!("library Trash accepts objects only through delete");
            }
            let object = write_library_file_bytes_in_context(
                data_dir,
                context,
                &target.uri,
                mime.as_deref(),
                if_revision.as_deref(),
                create_only,
                &bytes,
            )?;
            Ok(json!({ "object": object }))
        }
        ObjectProviderRequest::Mkdir {
            principal_id: _,
            parent_uri,
            name,
        } => {
            context.guard_mutation()?;
            let parent = library_target_in_context(data_dir, context, &parent_uri)?;
            if !is_folder_or_absent(data_dir, &parent)? {
                bail!("library mkdir parent must be a directory");
            }
            if is_trash_uri(&parent.localhost_root, &parent.uri) {
                bail!("library Trash accepts objects only through delete");
            }
            let child_uri = child_uri(&parent.uri, &name)?;
            let child = library_target_in_context(data_dir, context, &child_uri)?;
            StartWalkRule::new(data_dir, &child.localhost_root).folder(&child.uri)?;
            make_folders(data_dir, &child.path)?;
            let object = library_object_in_context(data_dir, context, &child.uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "mkdir",
                &child.uri,
                json!({
                    "object": object.clone(),
                }),
            )?;
            Ok(json!({ "object": object }))
        }
        ObjectProviderRequest::Rename {
            principal_id: _,
            uri,
            name,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            if is_trash_uri(&target.localhost_root, &target.uri) {
                bail!("library Trash objects can be restored or deleted permanently");
            }
            if crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri) {
                bail!(say!("server.this_folder_holds_an_agents_signing_key_and"));
            }
            let parent_uri = target
                .uri
                .rsplit_once('/')
                .map(|(parent, _)| parent)
                .ok_or_else(|| anyhow!("library rename target has no parent"))?;
            let new_uri = child_uri(parent_uri, &name)?;
            if crate::provider_resource::is_agent_signing_custody_ancestor(&new_uri) {
                bail!(say!("server.this_folder_holds_an_agents_signing_key_and"));
            }
            let note = move_note(data_dir, context, &target)?;
            let new_target = library_target_in_context(data_dir, context, &new_uri)?;
            let left = if moving::same_disk_entry(data_dir, &target, &new_target)? {
                rename_through_a_free_name(data_dir, context, &target, parent_uri, &new_uri, note)?
            } else {
                move_or_finish(data_dir, context, &target, &new_uri, note)?
            };
            let object = left.moved_object(data_dir, context, &target.uri, &new_uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "rename",
                &new_uri,
                json!({
                    "old_uri": target.uri,
                    "object": object.clone(),
                }),
            )?;
            Ok(left.answer(&object))
        }
        ObjectProviderRequest::Move {
            principal_id: _,
            uri,
            target_parent_uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            let parent = library_target_in_context(data_dir, context, &target_parent_uri)?;
            if !is_folder_or_absent(data_dir, &parent)? {
                bail!("library move target parent must be a directory");
            }
            if is_trash_uri(&target.localhost_root, &target.uri)
                || is_trash_uri(&parent.localhost_root, &parent.uri)
            {
                bail!("library Trash objects can be moved only through trash or restore");
            }
            if crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri) {
                bail!(say!("server.this_folder_holds_an_agents_signing_key_and_2"));
            }
            if parent.uri == target.uri || parent.uri.starts_with(&(target.uri.clone() + "/")) {
                bail!("library object cannot be moved inside itself");
            }
            let name = target
                .uri
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| anyhow!("library move target has no name"))?;
            let note = move_note(data_dir, context, &target)?;
            let new_uri = match begun_in(data_dir, context, note.as_ref(), &target, &parent)? {
                Some(begun) => begun,
                None => unique_child_uri_in_context(data_dir, context, &parent.uri, name)?,
            };
            refuse_signing_custody_library_destination(
                &new_uri,
                say!("server.this_folder_holds_an_agents_signing_key_and_2"),
            )?;
            let left = move_or_finish(data_dir, context, &target, &new_uri, note)?;
            let object = left.moved_object(data_dir, context, &target.uri, &new_uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "move",
                &new_uri,
                json!({
                    "old_uri": target.uri,
                    "target_uri": new_uri,
                    "object": object.clone(),
                }),
            )?;
            Ok(left.answer(&object))
        }
        ObjectProviderRequest::Copy {
            principal_id: _,
            uri,
            target_parent_uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            let parent = library_target_in_context(data_dir, context, &target_parent_uri)?;
            if !is_folder_or_absent(data_dir, &parent)? {
                bail!("library copy target parent must be a directory");
            }
            if is_trash_uri(&target.localhost_root, &target.uri)
                || is_trash_uri(&parent.localhost_root, &parent.uri)
            {
                bail!("library Trash objects cannot be copied directly");
            }
            if crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri) {
                bail!(say!("server.this_folder_holds_an_agents_signing_key_and_3"));
            }
            if parent.uri == target.uri || parent.uri.starts_with(&(target.uri.clone() + "/")) {
                bail!("library object cannot be copied inside itself");
            }
            let name = target
                .uri
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| anyhow!("library copy target has no name"))?;
            let new_uri = unique_child_uri_in_context(data_dir, context, &parent.uri, name)?;
            // The agent root is an ancestor because a recursive copy of that
            // folder would take the signing key. A file copied into the root,
            // `.AppData`, or `.AppData/ElastOS` lands beside the key folder.
            // Test `library_copy_still_allows_ordinary_files_into_the_agent_root`
            // fails if copy into the agent root is refused.
            // Test `library_ordinary_files_can_land_beside_signing_key_ancestors`
            // fails if a sibling file in `.AppData` is refused.
            refuse_signing_custody_library_destination(
                &new_uri,
                say!("server.this_folder_holds_an_agents_signing_key_and_3"),
            )?;
            if object_kind(data_dir, &target)? == Some(NameKind::Folder) {
                every_file_opens_in_context(data_dir, context, &target, ("copied", "copy"))?;
            }
            let left_out =
                copy_library_object_in_context(data_dir, context, &target.uri, &new_uri)?;
            let object = library_object_in_context(data_dir, context, &new_uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "copy",
                &new_uri,
                json!({
                    "source_uri": target.uri,
                    "target_uri": new_uri,
                    "object": object.clone(),
                }),
            )?;
            Ok(json!({ "object": object, "links_left_out": left_out }))
        }
        ObjectProviderRequest::Trash {
            principal_id: _,
            uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            if is_trash_uri(&target.localhost_root, &target.uri) {
                bail!("library object is already in Trash");
            }
            if is_runtime_private_uri(&target.localhost_root, &target.uri) {
                bail!("runtime-private Library objects cannot be moved to Trash");
            }
            if crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri) {
                bail!(say!("server.this_folder_holds_an_agents_signing_key_and_4"));
            }
            refuse_deleting_published_in_context(data_dir, context, &target.uri)?;
            let (_, name) = (target.uri.rsplit_once('/'))
                .ok_or_else(|| anyhow!("library trash target has no name"))?;
            let trash_root = format!("{}/.Trash", target.localhost_root);
            let trash_uri = unique_child_uri_in_context(data_dir, context, &trash_root, name)?;
            // A delete moves a folder file by file, and this helper moves no
            // link, so the record names the links that it will leave.
            let kind = object_kind(data_dir, &target)?;
            let words = ("moved to Trash", "delete");
            let left_links = match kind {
                Some(NameKind::Folder) => {
                    every_file_opens_in_context(data_dir, context, &target, words)?
                }
                Some(NameKind::Link) => vec![String::new()],
                _ => Vec::new(),
            };
            // The record is there before the first file moves: what a stopped
            // move left in Trash can be restored, a folder into what stayed of it.
            let mut record = LibraryTrashRecord {
                schema: LIBRARY_TRASH_RECORD_SCHEMA.to_string(),
                trash_uri: trash_uri.clone(),
                original_uri: target.uri.clone(),
                original_name: name.to_string(),
                trashed_at: now_ts(),
                left_links,
                // Until all of it is there, the note says so.
                restored_to: (kind == Some(NameKind::Folder)).then(|| target.uri.clone()),
                put_there: match kind {
                    Some(NameKind::Folder) => what_is_at(data_dir, &target)?,
                    _ => None,
                },
                stopped_in: BTreeSet::new(),
                folder: Some(hex::encode(rand::random::<[u8; 16]>())),
            };
            let says_what_helps = |error: anyhow::Error| match is_full_disk(&error) {
                true => error.context(TRASH_ON_A_FULL_DISK_MESSAGE),
                false => error,
            };
            write_trash_record_in_context(data_dir, context, &record).map_err(says_what_helps)?;
            let moved =
                move_library_object_in_context(data_dir, context, &target.uri, &trash_uri, None);
            let in_trash = library_target_in_context(data_dir, context, &trash_uri)?;
            if moved.is_err() && record.restored_to.is_some() {
                // Half a folder in Trash would go with the next Empty Trash.
                let (from, note) = (&trash_uri, Some(&record));
                let _ = move_library_object_in_context(data_dir, context, from, &target.uri, note);
            }
            if moved.is_err() && object_kind(data_dir, &in_trash)?.is_none() {
                remove_trash_record_in_context(data_dir, context, &trash_uri)?;
            }
            let left = moved.map_err(|error| {
                let note = trash_note(data_dir, context, &trash_uri);
                match is_a_part(data_dir, context, &in_trash, &note).unwrap_or(true) {
                    // Without its code: "try again" is no help here.
                    true => anyhow!("{error:#}").context(PART_IN_TRASH_MESSAGE),
                    false => says_what_helps(error),
                }
            })?;
            // All of it is there, and a link that came or went meanwhile.
            let links = left.places_in(&target.uri);
            if record.restored_to.take().is_some() || links != record.left_links {
                (record.left_links, record.put_there) = (links, None);
                write_trash_record_in_context(data_dir, context, &record)?;
            }
            let object = left.moved_object(data_dir, context, &target.uri, &trash_uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "trash",
                &trash_uri,
                json!({
                    "original_uri": target.uri,
                    "object": object.clone(),
                }),
            )?;
            let mut answer = left.answer(&object);
            answer["original_uri"] = json!(target.uri);
            Ok(answer)
        }
        ObjectProviderRequest::Restore {
            principal_id: _,
            uri,
            target_uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            if !is_trash_child_uri(&target.localhost_root, &target.uri) {
                bail!("library restore target must be in Trash");
            }
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            let trash_record = read_trash_record_in_context(data_dir, context, &target.uri).ok();
            let restore_uri = target_uri
                .as_deref()
                .filter(|uri| !uri.trim().is_empty())
                .map(|uri| clean_library_uri(&target.localhost_root, uri))
                .transpose()?
                .map(Ok)
                .unwrap_or_else(|| {
                    restore_uri_from_trash_record_in_context(
                        data_dir,
                        context,
                        &target,
                        trash_record.as_ref(),
                    )
                })?;
            let restore_target = library_target_in_context(data_dir, context, &restore_uri)?;
            if is_trash_uri(&restore_target.localhost_root, &restore_target.uri) {
                bail!("library restore target cannot be inside Trash");
            }
            refuse_signing_custody_library_destination(
                &restore_target.uri,
                say!("server.this_folder_holds_an_agents_signing_key_and_5"),
            )?;
            let restored = &restore_target.uri;
            let left = move_library_object_in_context(
                data_dir,
                context,
                &target.uri,
                restored,
                trash_record.as_ref(),
            )?;
            // The record is needed again when the links do not come along.
            if left.links.is_empty() {
                remove_trash_record_in_context(data_dir, context, &target.uri)?;
            }
            let object = left.moved_object(data_dir, context, &target.uri, restored)?;
            append_library_event_in_context(
                data_dir,
                context,
                "restore",
                &restore_target.uri,
                json!({
                    "trash_uri": target.uri,
                    "original_uri": trash_record.as_ref().map(|record| record.original_uri.clone()),
                    "object": object.clone(),
                }),
            )?;
            Ok(left.answer(&object))
        }
        ObjectProviderRequest::DeletePermanently {
            principal_id: _,
            uri,
            if_revision,
        } => {
            context.guard_mutation()?;
            let target = library_target_in_context(data_dir, context, &uri)?;
            if !is_trash_child_uri(&target.localhost_root, &target.uri) {
                bail!("library delete_permanently target must be in Trash");
            }
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            refuse_deleting_published_in_context(data_dir, context, &target.uri)?;
            held(data_dir, &target.path)?.remove()?;
            remove_trash_record_in_context(data_dir, context, &target.uri)?;
            append_library_event_in_context(
                data_dir,
                context,
                "delete_permanently",
                &target.uri,
                json!({}),
            )?;
            Ok(json!({ "deleted_uri": target.uri }))
        }
        ObjectProviderRequest::EmptyTrash {
            principal_id: _,
            if_revision,
            stays,
        } => {
            context.guard_mutation()?;
            let root = context.root().to_string();
            let trash_root = format!("{root}/.Trash");
            let target = library_target_from_root(data_dir, &root, &trash_root)
                .with_context(|| format!("Library empty Trash at {trash_root}"))?;
            // A yes covers what lay in Trash when the person was asked.
            check_revision_in_context(data_dir, context, &target.uri, if_revision.as_deref())?;
            refuse_deleting_published_in_context(data_dir, context, &target.uri)?;
            let (mut deleted_uris, mut kept) = (Vec::new(), Vec::new());
            if let Some(kind) = object_kind(data_dir, &target)? {
                if kind != NameKind::Folder {
                    bail!("library Trash root must be a directory");
                }
                for (name, _) in folder_entries(data_dir, &target)? {
                    let child_uri = format!("{}/{}", target.uri, name);
                    let child = library_target_from_root(data_dir, &root, &child_uri)?;
                    // What was promised to stay does, whatever Home can read by now.
                    let note = trash_note(data_dir, context, &child.uri);
                    if stays.contains(&name)
                        || is_a_part(data_dir, context, &child, &note).unwrap_or(true)
                    {
                        kept.push(name);
                        continue;
                    }
                    held(data_dir, &child.path)?.remove()?;
                    remove_trash_record_in_context(data_dir, context, &child.uri)?;
                    deleted_uris.push(child.uri);
                }
            }
            let deleted_count = deleted_uris.len();
            append_library_event_in_context(
                data_dir,
                context,
                "empty_trash",
                &target.uri,
                json!({
                    "deleted_count": deleted_uris.len(),
                    "deleted_uris": deleted_uris,
                }),
            )?;
            Ok(json!({ "deleted_count": deleted_count, "kept": kept }))
        }
        ObjectProviderRequest::Status {
            principal_id: _,
            uri,
        } => {
            let object = library_object_in_context(data_dir, context, &uri)?;
            let record = read_publish_record_in_context(data_dir, context, &uri).ok();
            Ok(json!({
                "object": object,
                "published": record,
            }))
        }
        ObjectProviderRequest::Sync { principal_id, .. } => {
            let _ = principal_id;
            bail!("library sync is only supported for Spaces objects")
        }
        ObjectProviderRequest::Events {
            principal_id: _,
            uri,
            since,
            limit,
        } => Ok(json!({
            "schema": "elastos.library.events/v1",
            "events": library_events_in_context(data_dir, context, uri.as_deref(), since, limit)?,
        })),
        ObjectProviderRequest::Share {
            principal_id: _,
            uri,
            recipients,
            policy,
            key_release_policy,
        } => {
            context.guard_mutation()?;
            let object = library_object_in_context(data_dir, context, &uri)?;
            let mut record = read_publish_record_in_context(data_dir, context, &uri)
                .context("library share requires a published object")?;
            if !record_is_published(&record) {
                bail!("library share requires an actively published object");
            }
            if record_is_runtime_custody(&record) {
                bail!(RUNTIME_CUSTODY_SHARE_UNAVAILABLE_MESSAGE);
            }
            let shared_at = now_ts();
            let recipients = normalized_share_recipients(&recipients)?;
            let share_policy = normalized_share_policy(policy.as_deref(), recipients.is_empty())?;
            let key_release = normalized_key_release_policy(key_release_policy.as_deref())?;
            let remote_enforcement = share_remote_enforcement_contract(&share_policy, &key_release);
            record.shared_at = Some(shared_at);
            record.share_policy = Some(share_policy.clone());
            record.share_grants = recipients
                .iter()
                .map(|recipient| {
                    share_grant(
                        recipient,
                        &record.cid,
                        &format!("elastos://{}", record.cid),
                        &share_policy,
                        key_release.clone(),
                        shared_at,
                    )
                })
                .collect();
            write_publish_record_in_context(data_dir, context, &record)?;
            append_library_event_in_context(
                data_dir,
                context,
                "share",
                &uri,
                json!({
                    "cid": record.cid,
                    "policy": share_policy,
                    "key_release": key_release.clone(),
                    "remote_enforcement": remote_enforcement.clone(),
                    "recipients": recipients,
                    "shared_at": record.shared_at,
                }),
            )?;
            Ok(json!({
                "schema": "elastos.library.share/v1",
                "object": library_object_in_context(data_dir, context, &uri)?,
                "uri": format!("elastos://{}", record.cid),
                "cid": record.cid,
                "policy": record.share_policy,
                "content_security": record.content_security,
                "key_release": key_release.clone(),
                "remote_enforcement": remote_enforcement,
                "recipients": recipients,
                "grants": record.share_grants,
                "availability": record.availability,
                "shared_at": record.shared_at,
                "object_uri": object.uri,
            }))
        }
        ObjectProviderRequest::SharedAccess {
            principal_id: _,
            uri,
            recipient,
            recipient_proof,
        } => {
            context.guard_mutation()?;
            let object = library_object_in_context(data_dir, context, &uri)?;
            let record = read_publish_record_in_context(data_dir, context, &uri)
                .context("library shared_access requires a published object")?;
            if !record_is_published(&record) || record.shared_at.is_none() {
                bail!("library shared_access requires an actively shared object");
            }
            if record_is_runtime_custody(&record) {
                bail!(RUNTIME_CUSTODY_SHARE_UNAVAILABLE_MESSAGE);
            }
            let access = match shared_access_receipt(&record, &recipient, recipient_proof.as_ref())
            {
                Ok(access) => access,
                Err(err) => {
                    append_library_event_in_context(
                        data_dir,
                        context,
                        "shared_access",
                        &uri,
                        json!({
                            "cid": record.cid,
                            "recipient": recipient,
                            "policy": record.share_policy,
                            "allowed": false,
                            "reason": err.to_string(),
                        }),
                    )?;
                    return Err(err);
                }
            };
            append_library_event_in_context(
                data_dir,
                context,
                "shared_access",
                &uri,
                json!({
                    "cid": record.cid,
                    "recipient": recipient,
                    "policy": record.share_policy,
                    "allowed": true,
                    "decision": access.get("decision").cloned().unwrap_or(Value::Null),
                    "open": access.get("open").cloned().unwrap_or(Value::Null),
                    "key_release": access.get("key_release").cloned().unwrap_or(Value::Null),
                }),
            )?;
            Ok(json!({
                "schema": "elastos.library.shared-access/v1",
                "object": object,
                "uri": format!("elastos://{}", record.cid),
                "cid": record.cid,
                "access": access,
                "availability": record.availability,
            }))
        }
        ObjectProviderRequest::Publish { .. }
        | ObjectProviderRequest::Unpublish { .. }
        | ObjectProviderRequest::Repair { .. }
        | ObjectProviderRequest::DiscardProtection { .. }
        | ObjectProviderRequest::UnfinishedProtections { .. }
        | ObjectProviderRequest::ListRuntimeCustody { .. }
        | ObjectProviderRequest::ImportRuntimeCustody { .. }
        | ObjectProviderRequest::Buy { .. }
        | ObjectProviderRequest::BuyOffer { .. }
        | ObjectProviderRequest::DownloadOwnedCopy { .. }
        | ObjectProviderRequest::OpenViewer { .. }
        | ObjectProviderRequest::ReadViewer { .. }
        | ObjectProviderRequest::CloseViewer { .. } => {
            // Publish, Unpublish and Repair are admitted by the coordinator
            // entries (`library_*_in_context`), never routed here.
            unreachable!("runtime custody library operations are handled asynchronously")
        }
    }
}

async fn handle_runtime_custody_library_request(
    data_dir: PathBuf,
    registry: Arc<ProviderRegistry>,
    request: ObjectProviderRequest,
    gateway_authority: Option<(
        &crate::api::gateway::GatewayState,
        &crate::api::gateway::RuntimeWalletAuthority,
    )>,
    route: LibraryRequestRoute,
) -> anyhow::Result<Value> {
    // Session binding v3 is keyed on `executable_actor`, and only the gateway
    // proxy verifies that field (it discards whatever the client sent and
    // re-inserts the value from the verified home launch token). Refuse the
    // three viewer operations on every other route rather than bind a session
    // to a caller-chosen actor. The route proves launch-token verification for
    // all three operations; `open_viewer` also uses `gateway_authority` to
    // bind its installed player bundle.
    if matches!(
        request,
        ObjectProviderRequest::OpenViewer { .. }
            | ObjectProviderRequest::ReadViewer { .. }
            | ObjectProviderRequest::CloseViewer { .. }
    ) && route != LibraryRequestRoute::VerifiedGatewayLaunchToken
    {
        anyhow::bail!(RUNTIME_CUSTODY_VIEWER_ROUTE_DENIED_MESSAGE);
    }
    match request {
        ObjectProviderRequest::ListRuntimeCustody { principal_id } => {
            crate::protected_content_runtime::list_runtime_custody_listings(
                &data_dir,
                &principal_id,
            )
        }
        ObjectProviderRequest::DiscardProtection { principal_id, uri } => {
            library_discard_protection(&data_dir, &principal_id, &uri, gateway_authority).await
        }
        ObjectProviderRequest::UnfinishedProtections { principal_id, uri } => {
            library_unfinished_protections(&data_dir, &principal_id, &uri, gateway_authority).await
        }
        ObjectProviderRequest::ImportRuntimeCustody {
            principal_id,
            listing_uri,
        } => {
            Box::pin(
                crate::protected_content_runtime::import_runtime_custody_listing(
                    &data_dir,
                    registry,
                    &principal_id,
                    &listing_uri,
                ),
            )
            .await
        }
        ObjectProviderRequest::DownloadOwnedCopy {
            principal_id,
            mint_id,
            item,
        } => {
            let Some((state, authority)) = gateway_authority else {
                anyhow::bail!(
                    crate::protected_content_runtime::RUNTIME_CUSTODY_DOWNLOAD_DENIED_MESSAGE
                );
            };
            let copy = match (mint_id, item) {
                (Some(mint_id), None) => {
                    crate::protected_content_runtime::RuntimeCustodyOwnedCopy::Mint(mint_id)
                }
                (None, Some(item)) => {
                    crate::protected_content_runtime::RuntimeCustodyOwnedCopy::MarketItem(item)
                }
                _ => anyhow::bail!(
                    crate::protected_content_runtime::RUNTIME_CUSTODY_DOWNLOAD_DENIED_MESSAGE
                ),
            };
            Box::pin(
                crate::api::gateway::runtime_custody_download_owned_copy_via_gateway(
                    state,
                    authority,
                    registry,
                    crate::protected_content_runtime::RuntimeCustodyDownloadInput {
                        principal_id,
                        copy,
                    },
                ),
            )
            .await
        }
        ObjectProviderRequest::Buy {
            principal_id,
            mint_id,
        } => {
            let Some((state, authority)) = gateway_authority else {
                anyhow::bail!(
                    crate::protected_content_runtime::RUNTIME_CUSTODY_PURCHASE_DENIED_MESSAGE
                );
            };
            Box::pin(crate::api::gateway::runtime_custody_buy_via_gateway(
                state,
                authority,
                registry,
                crate::protected_content_runtime::RuntimeCustodyBuyInput {
                    principal_id,
                    mint_id,
                },
            ))
            .await
        }
        ObjectProviderRequest::BuyOffer {
            principal_id,
            item,
            asset_uri,
            seller,
            agreed,
        } => {
            let Some((state, authority)) = gateway_authority else {
                anyhow::bail!(
                    crate::protected_content_runtime::RUNTIME_CUSTODY_PURCHASE_DENIED_MESSAGE
                );
            };
            Box::pin(crate::api::gateway::runtime_custody_buy_offer_via_gateway(
                state,
                authority,
                registry,
                crate::protected_content_market::RuntimeMarketBuyInput {
                    principal_id,
                    item,
                    asset_uri,
                    seller,
                    agreed,
                },
            ))
            .await
        }
        ObjectProviderRequest::OpenViewer {
            principal_id,
            mint_id,
            executable_actor,
            launch_id,
            proof_binding_id,
            session_id,
            grant_id,
        } => {
            let (_, authority) =
                gateway_authority.ok_or_else(|| anyhow::anyhow!("play_receipt_player_unbound"))?;
            let player_pin = crate::protected_content_runtime::runtime_viewer_player_pin(
                &data_dir,
                authority.verified_context().actor(),
            )
            .await?;
            Box::pin(
                crate::protected_content_runtime::open_runtime_custody_viewer(
                    &data_dir,
                    registry,
                    crate::protected_content_runtime::RuntimeCustodyViewerOpenInput {
                        player_pin: Some(player_pin),
                        principal_id,
                        mint_id,
                        executable_actor: executable_actor.unwrap_or_default(),
                        launch_id,
                        proof_binding_id,
                        session_id,
                        grant_id,
                    },
                ),
            )
            .await
        }
        ObjectProviderRequest::ReadViewer {
            principal_id,
            mint_id,
            viewer_session_handle,
            executable_actor,
            launch_id,
            proof_binding_id,
            session_id,
            grant_id,
            segment_index,
            chunk_index,
        } => {
            Box::pin(
                crate::protected_content_runtime::read_runtime_custody_viewer(
                    &data_dir,
                    registry,
                    &principal_id,
                    &mint_id,
                    &viewer_session_handle,
                    executable_actor.as_deref().unwrap_or_default(),
                    launch_id.as_deref(),
                    proof_binding_id.as_deref(),
                    session_id.as_deref(),
                    grant_id.as_deref(),
                    segment_index,
                    chunk_index,
                ),
            )
            .await
        }
        ObjectProviderRequest::CloseViewer {
            principal_id,
            mint_id,
            viewer_session_handle,
            executable_actor,
            launch_id,
            proof_binding_id,
            session_id,
            grant_id,
        } => {
            Box::pin(
                crate::protected_content_runtime::close_runtime_custody_viewer(
                    &data_dir,
                    registry,
                    &principal_id,
                    &mint_id,
                    &viewer_session_handle,
                    executable_actor.as_deref().unwrap_or_default(),
                    launch_id.as_deref(),
                    proof_binding_id.as_deref(),
                    session_id.as_deref(),
                    grant_id.as_deref(),
                ),
            )
            .await
        }
        _ => anyhow::bail!("runtime custody library operation is invalid"),
    }
}

/// Start over: set the unfinished attempt to protect one object aside, so
/// protecting it again starts a new attempt with an identity of its own.
///
/// Only an attempt that sent nothing on chain is archived (never deleted), and
/// one with a Wallet approval out only once the decline is confirmed. An
/// attempt whose transaction was sent or mined, or that is listed, is refused
/// with its terms and finished by Resume.
async fn library_discard_protection(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    gateway_authority: Option<(
        &crate::api::gateway::GatewayState,
        &crate::api::gateway::RuntimeWalletAuthority,
    )>,
) -> anyhow::Result<Value> {
    let Some((state, authority)) = gateway_authority else {
        bail!("Runtime custody creator mint requires verified gateway Wallet authority");
    };
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let target = library_target_in_context(data_dir, &context, uri)?;
    let source_storage = published_source_storage(data_dir, &context)?;
    let source = crate::protected_content_runtime::runtime_custody_source_lock(
        data_dir,
        principal_id,
        &target.uri,
        source_storage,
    )?;
    let _source = source.lock().await;
    let outcome = crate::api::gateway::archive_runtime_custody_creator_attempt(
        state,
        authority,
        principal_id,
        &target.uri,
        source_storage,
        crate::protected_content_runtime::RuntimeCustodyAttemptArchiveReason::StartOver,
    )
    .await?;
    // A transaction that was sent or mined keeps its attempt: Resume, not
    // Start over.
    if let Some(refusal) = outcome.kept_refusal(None) {
        return Err(refusal);
    }
    let archived = match outcome {
        crate::api::gateway::RuntimeCustodyAttemptArchiveOutcome::Archived(archived) => {
            Some(archived)
        }
        _ => None,
    };
    Ok(json!({
        "schema": "elastos.library.protection-discarded/v1",
        "uri": target.uri,
        "discarded": archived.is_some(),
        // Which attempt was set aside; the next protect is a new one.
        "archived_attempt": archived.as_ref().map(|archived| archived.attempt()),
    }))
}

/// How many entries of one folder a single look for unfinished mints reads.
/// Creator's folder holds what a person protected by hand; past this the rest
/// waits for the next open rather than making one open slow.
const UNFINISHED_PROTECTIONS_MAX_ENTRIES: usize = 512;

/// The unfinished mints of the files directly in one folder.
///
/// Each one is classified by the single rule in
/// `RuntimeCustodyUnfinishedMintStage::recoverable`: a recoverable attempt is
/// listed for the creator to resume or start over, an unrecoverable one is
/// archived here without asking, and a finished one is not mentioned. One
/// object that cannot be read is skipped rather than failing the whole answer.
async fn library_unfinished_protections(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    gateway_authority: Option<(
        &crate::api::gateway::GatewayState,
        &crate::api::gateway::RuntimeWalletAuthority,
    )>,
) -> anyhow::Result<Value> {
    let Some((state, authority)) = gateway_authority else {
        bail!("Runtime custody creator mint requires verified gateway Wallet authority");
    };
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let folder = library_target_in_context(data_dir, &context, uri)?;
    // An archive a crash interrupted is finished before anything is classified.
    if let Err(error) = crate::protected_content_runtime::runtime_mint_journal(data_dir)
        .finish_interrupted_archives()
    {
        tracing::warn!(error = ?error, "runtime custody creator mint: an interrupted archive could not be finished");
    }
    let mut unfinished = Vec::new();
    let mut archived = 0usize;
    if object_kind(data_dir, &folder)? == Some(NameKind::Folder) {
        let mut names = folder_entries(data_dir, &folder)?
            .into_iter()
            .filter(|(_, kind)| *kind == NameKind::File)
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        names.sort();
        names.truncate(UNFINISHED_PROTECTIONS_MAX_ENTRIES);
        for name in names {
            let object_uri = format!("{}/{}", folder.uri.trim_end_matches('/'), name);
            // A finished publish is answered from the Library's own record,
            // without reading the mint journal at all.
            if read_publish_record_in_context(data_dir, &context, &object_uri).is_ok_and(|record| {
                record.listing_uri.is_some() && !listing_confirmation_pending(&record)
            }) {
                continue;
            }
            let outcome = match library_target_in_context(data_dir, &context, &object_uri)
                .and_then(|_target| published_source_storage(data_dir, &context))
            {
                Ok(source_storage) => {
                    match crate::protected_content_runtime::runtime_custody_source_lock(
                        data_dir,
                        principal_id,
                        &object_uri,
                        source_storage,
                    ) {
                        // A file whose publish is running right now is in
                        // progress, not unfinished.
                        Ok(source) => match source.try_lock() {
                            Ok(_source) => {
                                crate::api::gateway::runtime_custody_unfinished_mint_via_gateway(
                                    state,
                                    authority,
                                    principal_id,
                                    &object_uri,
                                    source_storage,
                                )
                                .await
                            }
                            Err(_) => continue,
                        },
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error),
            };
            match outcome {
                Ok(crate::api::gateway::RuntimeCustodyUnfinishedMintOutcome::Unfinished(
                    mut entry,
                )) => {
                    entry["uri"] = json!(object_uri);
                    entry["name"] = json!(name);
                    unfinished.push(entry);
                }
                Ok(crate::api::gateway::RuntimeCustodyUnfinishedMintOutcome::Archived) => {
                    archived += 1;
                }
                Ok(crate::api::gateway::RuntimeCustodyUnfinishedMintOutcome::Nothing) => {}
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "runtime custody creator mint: skipped an object whose mint could not be read"
                    );
                }
            }
        }
    }
    Ok(json!({
        "schema": "elastos.library.unfinished-protections/v1",
        "uri": folder.uri,
        "unfinished": unfinished,
        "archived": archived,
    }))
}

/// One runtime-custody publish: the target, its type, its terms and where
/// they come from.
struct RuntimeCustodyPublishRun<'a> {
    principal_id: &'a str,
    target: &'a LibraryTarget,
    content_type: &'a str,
    loaded: &'a LoadedRuntimeCustodyPublishInput,
    terms_source: crate::protected_content_runtime::RuntimeCustodyCreatorTermsSource,
    source_storage: &'a str,
}

/// Bind the creator's account and run one runtime-custody publish of `target`:
/// protect, escrow, publish, then the creator tail.
async fn run_runtime_custody_publish(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    (state, authority): (
        &crate::api::gateway::GatewayState,
        &crate::api::gateway::RuntimeWalletAuthority,
    ),
    run: RuntimeCustodyPublishRun<'_>,
) -> anyhow::Result<crate::protected_content_runtime::RuntimeCustodyLibraryPublishFacts> {
    let RuntimeCustodyPublishRun {
        principal_id,
        target,
        content_type,
        loaded,
        terms_source,
        source_storage,
    } = run;
    // Plan B S7-lite T7.6: a Home with no pool to mint into is told so
    // before any media is processed.
    crate::protected_content_runtime::load_runtime_custody_mint_pool_with_renewal(
        data_dir,
        Arc::clone(&registry),
        loaded.pool_did.as_deref(),
        Some((principal_id, &target.uri, source_storage)),
    )
    .await?;
    let creator_binding = crate::api::gateway::resolve_runtime_custody_creator_publish_binding(
        state,
        authority,
        principal_id,
        &target.uri,
        source_storage,
    )
    .await?;
    // Video/audio keep the existing media-provider transcode path
    // unchanged (D5: audio also transcodes to fMP4). Every other type
    // takes the EPC1 object path, which now runs the SAME creator tail
    // (chain mint, metadata document, portable listing) so an object mint
    // can be bought and opened exactly like a media one.
    if content_type.starts_with("video/") || content_type.starts_with("audio/") {
        let runtime_input = crate::protected_content_runtime::RuntimeCustodyLibrarySourceInput {
            object_uri: target.uri.clone(),
            principal_id: principal_id.to_string(),
            source_file_path: target.path.clone(),
            wallet_account_id: creator_binding.account_id,
            wallet_account_address: creator_binding.address,
            creator_mint_source_digest: creator_binding.source_digest,
            copies: loaded.copies.clone(),
            price: loaded.price.clone(),
            channel: loaded.channel.clone(),
            pay_token: loaded.pay_token.clone(),
            listing: loaded.listing.clone(),
            source_storage: source_storage.to_string(),
            pool_did: loaded.pool_did.clone(),
        };
        crate::api::gateway::runtime_custody_publish_via_gateway(
            state,
            authority,
            registry,
            runtime_input,
            terms_source,
        )
        .await
    } else {
        let clear_plaintext = crate::protected_content_runtime::read_runtime_object_source(
            data_dir,
            principal_id,
            &target.uri,
            &target.path,
        )?;
        let runtime_input =
            crate::protected_content_runtime::RuntimeCustodyLibraryPublishObjectInput {
                object_uri: target.uri.clone(),
                principal_id: principal_id.to_string(),
                content_type: content_type.to_string(),
                wallet_account_id: creator_binding.account_id,
                wallet_account_address: creator_binding.address,
                creator_mint_source_digest: creator_binding.source_digest,
                copies: loaded.copies.clone(),
                price: loaded.price.clone(),
                channel: loaded.channel.clone(),
                pay_token: loaded.pay_token.clone(),
                listing: loaded.listing.clone(),
                clear_plaintext,
                source_storage: source_storage.to_string(),
                pool_did: loaded.pool_did.clone(),
            };

        crate::api::gateway::runtime_custody_publish_object_via_gateway(
            state,
            authority,
            registry,
            runtime_input,
            terms_source,
        )
        .await
    }
}

/// The caller admits `context` once, before the registry, the publications
/// lock and any content call. Library reads no Auth below; the store
/// reauthorizes its own reads and writes. Records use the admitted root, so a
/// root change while waiting is the store's to refuse, as before this slice.
async fn library_publish_in_context(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
    if_revision: Option<&str>,
    protection: Option<LibraryPublishProtectionRequest>,
    gateway_authority: Option<(
        &crate::api::gateway::GatewayState,
        &crate::api::gateway::RuntimeWalletAuthority,
    )>,
) -> anyhow::Result<Value> {
    context.guard_mutation()?;
    let principal_id = context.principal_id();
    let target = library_target_in_context(data_dir, context, uri)?;
    if let Some(protection) = protection {
        check_revision_in_context(data_dir, context, &target.uri, if_revision)?;
        anyhow::ensure!(
            crate::protected_content_runtime::protected_content_enabled(data_dir),
            "protected content is not available in this release"
        );
        // Resume must select its current attempt while holding the source
        // lock. The background finality watcher enters through this same
        // Library path, so a foreground retry cannot select the same mint and
        // then wait outside the critical section while the watcher advances it.
        let (loaded, terms_source) = match protection {
            LibraryPublishProtectionRequest::RuntimeCustodyResume {} => (
                None,
                crate::protected_content_runtime::RuntimeCustodyCreatorTermsSource::Recorded,
            ),
            protection => (
                Some(validate_runtime_custody_publish_input(
                    data_dir, context, &target, protection,
                )?),
                crate::protected_content_runtime::RuntimeCustodyCreatorTermsSource::Requested,
            ),
        };
        let filename = target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("object.bin");
        let content_type = mime_for_name(filename);
        // Fail closed on an unrecognised type, before any Wallet or custody
        // work. `mime_for_name` returns `application/octet-stream` for
        // everything its table does not know, and minting that as an EPC1
        // object would produce content nothing can open (the object open/read
        // path is deferred) while also burning the source's `same_authority_as`
        // shape, so a later retry as media would be refused as "conflicts with
        // existing authority". A clear refusal before any mint is the only safe
        // answer until object open lands.
        //
        // This refusal set has exactly one member, and Library's "Protect and
        // List" predicate depends on that: it decides whether to offer the
        // action by testing the object's type against this same one value
        // rather than restating the `mime_for_name` table, so that a new
        // extension added above needs no capsule change. Adding a SECOND
        // refused type here therefore silently makes Library offer an action
        // this function will reject. If that ever happens, widen
        // `isRuntimeCustodyProtectable` in
        // `scripts/fixtures/former-pages/library/browser/src/model.js` in the same change.
        if content_type == "application/octet-stream" {
            anyhow::bail!(RUNTIME_CUSTODY_PUBLISH_UNSUPPORTED_TYPE_MESSAGE);
        }
        let source_storage = published_source_storage(data_dir, context)?.to_string();
        let Some((state, authority)) = gateway_authority else {
            anyhow::bail!(
                "Runtime custody creator mint requires verified gateway Wallet authority"
            );
        };
        {
            let _serialized = PUBLICATIONS.lock().await;
            prepare_publication_replacement(data_dir, context, &target.uri)?;
        }
        // A new mint of a file never waits on an earlier attempt at it: Creator
        // asks for one explicitly, and whatever attempt is unfinished is set
        // aside first so this one starts with an identity of its own.
        // One publish of a source at a time, and never beside a Start over of
        // it: a request still running after a reload must not write into an
        // attempt that is being moved aside.
        let source = crate::protected_content_runtime::runtime_custody_source_lock(
            data_dir,
            principal_id,
            &target.uri,
            &source_storage,
        )?;
        let _source = source.lock().await;
        let loaded = match loaded {
            Some(loaded) => loaded,
            None => resumed_runtime_custody_publish_input(data_dir, context, &target)?,
        };
        // An attempt that was sent or mined is not set aside: the publish goes
        // on, and the tail refuses other terms against it, naming them.
        // Boxed: the custody futures are large, and a plain publish shares
        // this function's state machine.
        if loaded.new_attempt {
            Box::pin(crate::api::gateway::archive_runtime_custody_creator_attempt(
                state, authority, principal_id, &target.uri, &source_storage,
                crate::protected_content_runtime::RuntimeCustodyAttemptArchiveReason::NewAttempt,
            )).await?;
        } else if terms_source
            == crate::protected_content_runtime::RuntimeCustodyCreatorTermsSource::Recorded
        {
            Box::pin(crate::api::gateway::advance_aborted_escrow_for_resume(
                state,
                authority,
                principal_id,
                &target.uri,
                &source_storage,
            ))
            .await?;
        }
        let publish = || {
            Box::pin(run_runtime_custody_publish(
                data_dir,
                Arc::clone(&registry),
                (state, authority),
                RuntimeCustodyPublishRun {
                    principal_id,
                    target: &target,
                    content_type,
                    loaded: &loaded,
                    terms_source,
                    source_storage: &source_storage,
                },
            ))
        };
        let facts = match publish().await {
            // The earlier attempt met other terms and was set aside; this
            // publish runs again as the new attempt it now is.
            Err(error)
                if error
                    .downcast_ref::<crate::protected_content_runtime::RuntimeCustodyCreatorAttemptArchived>()
                    .is_some() =>
            {
                publish().await
            }
            result => result,
        };
        let facts = match facts {
            Ok(facts) => facts,
            Err(mut error) => {
                // A fail-closed refusal is answered by Start over only when
                // Start over could set the attempt aside.
                if let Some(conflict) = error
                    .downcast_mut::<crate::protected_content_runtime::RuntimeCustodyAttemptConflict>()
                {
                    if conflict.answered_by_start_over() {
                        conflict.set_can_start_over(
                            crate::api::gateway::runtime_custody_attempt_may_start_over(
                                state,
                                authority,
                                principal_id,
                                &target.uri,
                                &source_storage,
                            )
                            .await,
                        );
                    }
                }
                return Err(error);
            }
        };
        let record = record_listing(
            data_dir,
            &registry,
            context,
            (&target.uri, &source_storage),
            &facts,
        )
        .await?;
        // The capsule the tail filed for this mint is the openable item, so it
        // is what the publish answers with. The source keeps its own record --
        // which is what stops the Library offering to mint the same bytes a
        // second time -- and stays exactly where the creator put it.
        let capsule_uri = facts.capsule_uri.clone();
        let object = library_object_in_context(
            data_dir,
            context,
            capsule_uri.as_deref().unwrap_or(&target.uri),
        )?;
        append_library_event_in_context(
            data_dir,
            context,
            "publish",
            &target.uri,
            json!({
                "cid": facts.content_cid,
                "content_id": facts.content_id,
                "mint_id": hex::encode(facts.mint_id.as_bytes()),
                "capsule_uri": capsule_uri,
                "listing_uri": record.listing_uri,
                "availability": record.availability,
                "object": object,
            }),
        )?;
        let mut security = record.content_security;
        if crate::api::gateway::creator_publish_continuation_completed(
            facts.mint_id,
            authority,
            loaded.new_attempt,
        ) {
            security["settled_before_this_request"] = json!(false);
        }
        return Ok(json!({
            "object": object,
            "uri": format!("elastos://{}", record.cid),
            "cid": record.cid,
            "receipt": record.receipt,
            "availability": record.availability,
            "content_security": security,
            "listing_uri": record.listing_uri,
            "published_at": record.published_at,
        }));
    }
    Ok(
        publish_plain_library_file(data_dir, &registry, context, &target, if_revision)
            .await?
            .data,
    )
}

/// Library Publish and Chat attach share one size cap. An unencrypted file is
/// refused from its size before it is read. An encrypted file's plaintext size
/// is known only once it is decrypted, so its read is bounded by the size an
/// 8 MiB file takes on disk (about 10.7 MiB) and the exact cap is checked
/// right after.
pub(crate) const LIBRARY_PUBLISH_MAX_BYTES: u64 = 8 * 1024 * 1024;
#[cfg(test)]
const LIBRARY_PUBLISH_MAX_STORED_BYTES: u64 = stored_bytes_of(LIBRARY_PUBLISH_MAX_BYTES);
/// The most a file of this size takes on disk: an encrypted Library file is
/// a small JSON envelope around its base64 AES-GCM ciphertext and 16-byte tag.
const fn stored_bytes_of(max_bytes: u64) -> u64 {
    (max_bytes + 16).div_ceil(3) * 4 + 64 * 1024
}
const PUBLISH_UNAVAILABLE: &str = say!("server.publishing_isnt_available_right_now_try_again");
const PUBLISH_CHANGED_SINCE_PUBLISH: &str = say!("server.this_file_changed_after_it_was_published");
const PUBLISH_NOT_ALLOWED_HERE: &str = say!("server.only_files_in_your_library_places_can_be");
const LIBRARY_RUNTIME_DIR: &str = ".AppData/LocalHost/.Runtime/Library";

/// One Library file published publicly: the Library publish response, and the
/// name, size and CID a Chat post shows.
pub(crate) struct LibraryFilePublication {
    pub(crate) data: Value,
    pub(crate) cid: String,
    pub(crate) name: String,
    pub(crate) size_bytes: u64,
    publication_id: String,
}

/// One lock for every publication record on this Home: publish, unpublish,
/// repair, Chat attach, and the rename, move and delete steps that move or
/// check records never interleave, whoever makes them. A record therefore
/// always follows its file, and the published-CID index always matches the
/// records.
pub(crate) static PUBLICATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The one Library publish operation, shared by Library Publish and Chat
/// attach: a file in one of the principal's Library places is pinned on this
/// Home only and recorded with the revision it shares. A new record takes
/// `publication_id` when given. Caller holds `PUBLICATIONS`.
async fn publish_library_uri_locked(
    data_dir: &Path,
    registry: &ProviderRegistry,
    context: &LibraryContext<'_>,
    uri: &str,
    if_revision: Option<&str>,
    publication_id: Option<String>,
) -> anyhow::Result<LibraryFilePublication> {
    if !uri.trim().starts_with("localhost://") {
        return Err(library_unsupported(
            "not_allowed_here",
            PUBLISH_NOT_ALLOWED_HERE,
        ));
    }
    let target = library_target_in_context(data_dir, context, uri)?;
    publish_plain_locked(
        data_dir,
        registry,
        context,
        &target,
        if_revision,
        publication_id,
    )
    .await
}

async fn publish_plain_library_file(
    data_dir: &Path,
    registry: &ProviderRegistry,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    if_revision: Option<&str>,
) -> anyhow::Result<LibraryFilePublication> {
    let _serialized = PUBLICATIONS.lock().await;
    publish_plain_locked(data_dir, registry, context, target, if_revision, None).await
}

/// Save pending cleanup outside the served index before a new pin, mint or move.
fn prepare_publication_replacement(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<Option<LibraryPublishRecord>> {
    let previous = match read_publish_record_in_context(data_dir, context, uri) {
        Ok(record) => Some(record),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            None
        }
        Err(_) => {
            return Err(library_refusal(
                "copy_record_unreadable",
                say!("server.home_could_not_read_the_previous_publication"),
            ))
        }
    };
    if let Some(old) = previous.as_ref().filter(|r| !record_is_published(r)) {
        if let Some(root) = old
            .stored_root
            .as_ref()
            .filter(|_| old.availability["copy_released"] != true)
        {
            note_stored_copy(data_dir, context, &retained_note_uri(context, root), old)?;
        }
    }
    Ok(previous)
}

/// Notes of stored copies that no active record names, or not yet: `Retained`
/// for a copy whose place is known, `Storing` for one that is being made. Each
/// start releases what is left here.
#[cfg(unix)]
const COPY_NOTE_FOLDERS: [&str; 2] = ["Retained", "Storing"];

fn retained_note_uri(context: &LibraryContext<'_>, stored_root: &str) -> String {
    let key = hex::encode(Sha256::digest(stored_root.as_bytes()));
    format!(
        "{}/{LIBRARY_RUNTIME_DIR}/Retained/{key}.json",
        context.root()
    )
}

/// `copy_id` is the publication, or the share with one person, that pins the copy.
fn storing_note_uri(context: &LibraryContext<'_>, copy_id: &str) -> String {
    format!(
        "{}/{LIBRARY_RUNTIME_DIR}/Storing/{copy_id}.json",
        context.root()
    )
}

fn note_stored_copy(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    note_uri: &str,
    record: &LibraryPublishRecord,
) -> anyhow::Result<()> {
    write_runtime_json_with_root_in_context(data_dir, context, note_uri, record).map_err(|_| {
        library_refusal(
            "copy_record_failed",
            say!("server.home_could_not_save_the_previous_stored_copy"),
        )
    })
}

/// An active record names the copy again. A note that cannot be removed now is
/// removed at the next start.
fn drop_copy_note(data_dir: &Path, note_uri: &str) {
    if let Err(error) = remove_runtime_file(data_dir, note_uri) {
        tracing::warn!(%error, "library: the note of a stored copy stays until the next start");
    }
}

async fn publish_plain_locked(
    data_dir: &Path,
    registry: &ProviderRegistry,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    if_revision: Option<&str>,
    publication_id: Option<String>,
) -> anyhow::Result<LibraryFilePublication> {
    let (bytes, revision) = read_publish_source(data_dir, context, target, if_revision)?;
    let name = target
        .uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("object.bin")
        .to_string();
    let size_bytes = bytes.len() as u64;
    let previous = prepare_publication_replacement(data_dir, context, &target.uri)?;
    if let Some(record) = previous.filter(record_is_published) {
        if record_is_runtime_custody(&record) {
            return Err(library_unsupported(
                "protected",
                say!("server.this_file_is_protected_unpublish_it_first"),
            ));
        }
        if record.revision.as_deref() != Some(revision.as_str()) {
            return Err(library_refusal(
                "changed_since_publish",
                PUBLISH_CHANGED_SINCE_PUBLISH,
            ));
        }
        let object = library_object_in_context(data_dir, context, &target.uri)?;
        return Ok(LibraryFilePublication {
            data: publication_response(&record, object),
            publication_id: record_publication_id(&record),
            cid: record.cid,
            name,
            size_bytes,
        });
    }
    let publication_id = publication_id.unwrap_or_else(|| hex::encode(rand::random::<[u8; 16]>()));
    let mut record = LibraryPublishRecord {
        schema: "elastos.library.publish-record/v1".to_string(),
        object_uri: target.uri.clone(),
        cid: String::new(),
        published_at: now_ts(),
        unpublished_at: None,
        shared_at: None,
        share_policy: None,
        share_grants: Vec::new(),
        content_security: published_content_security(data_dir, context, target)?,
        receipt: Value::Null,
        availability: json!({"status": "storing"}),
        listing_uri: None,
        quorum_listing_confirmation: None,
        revision: Some(revision),
        publication_id: Some(publication_id.clone()),
        stored_root: None,
        size_bytes: Some(size_bytes),
    };
    // Pin first, then record. Peers are served only CIDs an active record
    // lists, so a crash in between leaves a pinned CID that is not served,
    // even when the same bytes were published and withdrawn before. The note
    // names that copy until the record does, and the next start releases it.
    let note_uri = storing_note_uri(context, &publication_id);
    write_runtime_json_with_root_in_context(data_dir, context, &note_uri, &record)
        .map_err(|_| library_refusal("unavailable", PUBLISH_UNAVAILABLE))?;
    let request = local_pin_request(context, &name, &publication_id, &bytes);
    drop(bytes);
    // M0R3-F6: the pin and its record are one step for a pool's Stop, which
    // takes the same host lock, so it never unpins between them.
    let pin_and_record = crate::protected_content_runtime::lock_host_share_writes().await;
    let copy = pin_on_this_home(registry, request).await?;
    let cid = copy.cid.clone();
    record.cid = copy.cid;
    record.receipt = copy.receipt;
    record.availability = copy.availability;
    record.stored_root = copy.stored_root;
    record.published_at = now_ts();
    write_publish_record_in_context(data_dir, context, &record)?;
    drop_copy_note(data_dir, &note_uri);
    drop(pin_and_record);
    let object = library_object_in_context(data_dir, context, &target.uri)?;
    append_library_event_in_context(
        data_dir,
        context,
        "publish",
        &target.uri,
        json!({
            "cid": cid,
            "availability": record.availability,
            "object": object,
        }),
    )?;
    Ok(LibraryFilePublication {
        data: publication_response(&record, object),
        cid,
        name,
        size_bytes,
        publication_id,
    })
}

/// One stored copy that Content pinned on this Home only.
struct PinnedCopy {
    cid: String,
    receipt: Value,
    availability: Value,
    stored_root: Option<String>,
}

/// Pin first, then record. Peers are served only CIDs an active record lists,
/// so a crash in between leaves a pinned CID that is not served, even when the
/// same bytes were published and withdrawn before.
fn local_pin_request(
    context: &LibraryContext<'_>,
    name: &str,
    copy_id: &str,
    bytes: &[u8],
) -> Value {
    json!({
        "op": "publish",
        "kind": "file",
        "filename": name,
        "copy_id": copy_id,
        "mime": mime_for_name(name),
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        "pin": true,
        "availability_policy": crate::content::LOCAL_PIN_AVAILABILITY_POLICY,
        "publisher_did": context.principal_id(),
    })
}

async fn pin_on_this_home(
    registry: &ProviderRegistry,
    request: Value,
) -> anyhow::Result<PinnedCopy> {
    let response = registry.send_raw("content", &request).await;
    drop(request);
    let data = match response {
        Ok(response) if response.get("status").and_then(Value::as_str) != Some("error") => {
            response.get("data").cloned()
        }
        Ok(response) => {
            tracing::warn!(response = %response, "library publish: content publish refused");
            None
        }
        Err(err) => {
            tracing::warn!(error = %err, "library publish: content provider unavailable");
            None
        }
    };
    let Some((data, cid)) = data.and_then(|data| {
        let cid = data
            .get("cid")
            .and_then(Value::as_str)
            .filter(|cid| !cid.trim().is_empty())?
            .to_string();
        Some((data, cid))
    }) else {
        return Err(library_refusal("unavailable", PUBLISH_UNAVAILABLE));
    };
    let receipt = data
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| json!({"status": "not_provided"}));
    let availability = data
        .get("availability")
        .cloned()
        .unwrap_or_else(|| json!({"status": "unknown"}));
    Ok(PinnedCopy {
        cid,
        receipt,
        availability,
        stored_root: data["stored_root"].as_str().map(str::to_owned),
    })
}

fn publication_response(record: &LibraryPublishRecord, object: LibraryObject) -> Value {
    json!({
        "object": object,
        "uri": format!("elastos://{}", record.cid),
        "cid": record.cid,
        "receipt": record.receipt,
        "availability": record.availability,
        "content_security": record.content_security,
        "published_at": record.published_at,
    })
}

/// Whether `uri` is in one of the person's visible Library places: under
/// their own root, with no hidden or system folder (`.AppData`, `.Trash`, any
/// segment starting with a dot) on the way.
fn is_publishable_place(localhost_root: &str, uri: &str) -> bool {
    uri.strip_prefix(localhost_root)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|rest| {
            rest.split('/')
                .all(|segment| !segment.is_empty() && !segment.starts_with('.'))
        })
}

/// The file about to be published and its revision, refused in plain words
/// before any oversized read, and when its revision is stale.
fn read_publish_source(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    if_revision: Option<&str>,
) -> anyhow::Result<(Vec<u8>, String)> {
    read_source_up_to(
        data_dir,
        context,
        target,
        if_revision,
        LIBRARY_PUBLISH_MAX_BYTES,
    )
}

/// One file of the person's own Library for a chat with a friend, by the same
/// rules as a file that is published, but larger. It is copied into the chat
/// and published nowhere. Gives its name and its bytes.
pub(crate) fn file_for_a_friend(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    if_revision: Option<&str>,
    max_bytes: u64,
) -> anyhow::Result<(String, Vec<u8>)> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let target = library_target_in_context(data_dir, &context, uri.trim())?;
    let (bytes, _) = read_source_up_to(data_dir, &context, &target, if_revision, max_bytes)?;
    let name = target.uri.rsplit('/').next().unwrap_or_default();
    Ok((name.to_string(), bytes))
}

fn read_source_up_to(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    if_revision: Option<&str>,
    max_bytes: u64,
) -> anyhow::Result<(Vec<u8>, String)> {
    if !is_publishable_place(&target.localhost_root, &target.uri) {
        return Err(library_unsupported(
            "not_allowed_here",
            PUBLISH_NOT_ALLOWED_HERE,
        ));
    }
    if crate::auth::ensure_no_symlink_components(data_dir, &target.path).is_err() {
        return Err(library_unsupported(
            "not_allowed_here",
            say!("server.links_and_files_in_linked_folders_cant_be"),
        ));
    }
    let metadata = match fs::symlink_metadata(&target.path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(library_refusal(
                "not_found",
                say!("server.this_file_is_no_longer_in_your_library"),
            ));
        }
        Err(err) => return Err(err.into()),
    };
    if metadata.is_dir() {
        return Err(library_unsupported(
            "folder",
            say!("server.folders_cant_be_published"),
        ));
    }
    if !metadata.is_file() {
        return Err(library_unsupported(
            "not_allowed_here",
            say!("server.only_files_can_be_published"),
        ));
    }
    if metadata.len() > stored_bytes_of(max_bytes) {
        return Err(library_refusal(
            "too_large",
            say!("server.this_file_is_too_large_to_publish"),
        ));
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    let revision = format!("rev:{}", hex::encode(Sha256::digest(&bytes)));
    if if_revision.is_some_and(|expected| !expected.trim().is_empty() && expected != revision) {
        return Err(library_refusal(
            "stale_revision",
            say!("server.this_file_changed_reload_and_try_again"),
        ));
    }
    if bytes.len() as u64 > max_bytes {
        return Err(library_refusal(
            "too_large",
            say!("server.this_file_is_too_large_to_publish"),
        ));
    }
    if bytes.is_empty() {
        return Err(library_refusal(
            "empty_file",
            say!("server.empty_files_cant_be_published"),
        ));
    }
    Ok((bytes, revision))
}

fn record_publication_id(record: &LibraryPublishRecord) -> String {
    record
        .publication_id
        .clone()
        .unwrap_or_else(|| format!("legacy-{}-{}", record.published_at, record.cid))
}

fn remove_runtime_file(data_dir: &Path, uri: &str) -> anyhow::Result<()> {
    let path =
        rooted_localhost_fs_path(data_dir, uri).ok_or_else(|| anyhow!("invalid Library path"))?;
    // A removal mutates the path, so tests record it as a write.
    #[cfg(test)]
    crate::auth::principal_object_io::record_write(data_dir, &path);
    remove_if_there(data_dir, &path)
}

#[cfg(all(test, unix))]
fn write_runtime_json(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    value: &impl Serialize,
) -> anyhow::Result<()> {
    let root = crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?
        .localhost_root()
        .to_string();
    write_runtime_json_with_root(data_dir, principal_id, &root, uri, value)
}

fn write_runtime_json_with_root_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    value: &impl Serialize,
) -> anyhow::Result<()> {
    let path =
        rooted_localhost_fs_path(data_dir, uri).ok_or_else(|| anyhow!("invalid Library path"))?;
    make_parent_folders(data_dir, &path)?;
    context.write(
        data_dir,
        uri,
        &path,
        &serde_json::to_vec_pretty(value)?,
        false,
    )?;
    #[cfg(all(test, unix))]
    if (uri.contains("/Library/Published/") || uri.contains("/Library/SharedWith/"))
        && take_move_gap(4)
    {
        assert_withdrawal_locked(data_dir)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
fn read_runtime_json<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<T> {
    let root = crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?
        .localhost_root()
        .to_string();
    read_runtime_json_with_root(data_dir, principal_id, &root, uri)
}

fn read_runtime_json_with_root_in_context<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<T> {
    let path =
        rooted_localhost_fs_path(data_dir, uri).ok_or_else(|| anyhow!("invalid Library path"))?;
    let bytes = context.read(data_dir, uri, &path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// A locked record makes the whole scan incomplete. Other unreadable
/// records retain the existing policy of excluding them from service.
fn read_runtime_json_dir_in_context<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    dir_uri: &str,
) -> anyhow::Result<Vec<T>> {
    let Some(dir) = rooted_localhost_fs_path(data_dir, dir_uri) else {
        return Ok(Vec::new());
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    #[cfg(test)]
    r5a_tests::record_runtime_json_dir_read(data_dir, dir_uri);
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".json"))
        .filter_map(|name| {
            let uri = format!("{dir_uri}/{name}");
            match read_runtime_json_with_root_in_context(data_dir, context, &uri) {
                Ok(record) => Some(Ok(record)),
                #[cfg(unix)]
                Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => {
                    Some(Err(error))
                }
                Err(_) => None,
            }
        })
        .collect()
}

/// Every publish record of this person, active or not.
fn publish_records_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<LibraryPublishRecord>> {
    let root = context.root();
    read_runtime_json_dir_in_context::<LibraryPublishRecord>(
        data_dir,
        context,
        &format!("{root}/{LIBRARY_RUNTIME_DIR}/Published"),
    )
}

/// Every plain (not protected) publish record of this person, active or not.
fn plain_publish_records_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<LibraryPublishRecord>> {
    Ok(publish_records_in_context(data_dir, context)?
        .into_iter()
        .filter(|record| !record_is_runtime_custody(record))
        .collect())
}

/// One Chat attach request, saved before anything is published: its
/// `request_id` stays bound to this file and to the publication id it
/// publishes under (or the publication it reused).
#[derive(Serialize, Deserialize)]
struct ChatAttachBinding {
    schema: String,
    request_id: String,
    uri: String,
    #[serde(default)]
    if_revision: Option<String>,
    publication_id: String,
    bound_at: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    size_bytes: Option<u64>,
}

fn chat_attach_binding_uri(context: &LibraryContext<'_>, request_id: &str) -> String {
    let root = context.root();
    let digest = hex::encode(Sha256::digest(request_id.as_bytes()));
    format!("{root}/{LIBRARY_RUNTIME_DIR}/ChatAttach/{digest}.json")
}

/// The publication for one Chat attach request, under the publications lock
/// from the first look at its binding to the last write:
/// - the same `request_id` with another file or revision is refused before
///   anything happens;
/// - the request is bound to its file and to a publication id before
///   anything is published, so a retry always finds what it made;
/// - a publication made or reused by this request is posted as it was,
///   wherever the file is now, and one withdrawn since answers `withdrawn`
///   and is never published again;
/// - a new request passes `check_send_allowed` (the send rate limit) first.
///
/// The caller admits `context` before the lock; the store's mutation guard
/// runs before any binding, record or index changes.
pub(crate) async fn chat_attach_publication(
    data_dir: &Path,
    registry: &ProviderRegistry,
    context: &LibraryContext<'_>,
    request_id: &str,
    uri: &str,
    if_revision: Option<&str>,
    check_send_allowed: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<LibraryFilePublication> {
    context.guard_mutation()?;
    let _serialized = PUBLICATIONS.lock().await;
    let uri = uri.trim();
    let binding_uri = chat_attach_binding_uri(context, request_id);
    let saved = read_runtime_json_with_root_in_context::<ChatAttachBinding>(
        data_dir,
        context,
        &binding_uri,
    )
    .ok();
    if let Some(mut binding) = saved {
        if binding.uri != uri || binding.if_revision.as_deref() != if_revision {
            return Err(library_refusal(
                "request_id_reused",
                say!("server.this_request_was_already_used_for_another"),
            ));
        }
        let by_id = plain_publish_records_in_context(data_dir, context)?
            .into_iter()
            .find(|record| record_publication_id(record) == binding.publication_id);
        // Interrupted after reusing the file's existing publication, before
        // its id was saved here: that publication is the one for this file
        // and revision, withdrawn since this request began or still active.
        let reused = || {
            read_publish_record_in_context(data_dir, context, &binding.uri)
                .ok()
                .filter(|record| !record_is_runtime_custody(record))
                .filter(|record| {
                    if_revision.is_none_or(|revision| record.revision.as_deref() == Some(revision))
                })
                .filter(|record| {
                    record_is_published(record)
                        || record
                            .unpublished_at
                            .is_some_and(|at| at >= binding.bound_at)
                })
        };
        match by_id.or_else(reused) {
            Some(record) if record_is_published(&record) => {
                let publication_id = record_publication_id(&record);
                if binding.publication_id != publication_id || binding.name.is_none() {
                    binding.publication_id = publication_id.clone();
                    binding.name = binding
                        .name
                        .or_else(|| binding.uri.rsplit('/').next().map(str::to_string));
                    binding.size_bytes = binding.size_bytes.or(record.size_bytes);
                    write_runtime_json_with_root_in_context(
                        data_dir,
                        context,
                        &binding_uri,
                        &binding,
                    )?;
                }
                let object = library_object_in_context(data_dir, context, &record.object_uri)?;
                return Ok(LibraryFilePublication {
                    data: publication_response(&record, object),
                    name: binding.name.unwrap_or_default(),
                    size_bytes: binding.size_bytes.unwrap_or_default(),
                    cid: record.cid,
                    publication_id,
                });
            }
            Some(_) => return Err(chat_attach_withdrawn()),
            // Bound, but nothing was recorded: publish as a new request.
            None => {}
        }
    }
    check_send_allowed()?;
    let mut binding = ChatAttachBinding {
        schema: "elastos.library.chat-attach/v1".to_string(),
        request_id: request_id.to_string(),
        uri: uri.to_string(),
        if_revision: if_revision.map(str::to_string),
        publication_id: hex::encode(rand::random::<[u8; 16]>()),
        bound_at: now_ts(),
        name: None,
        size_bytes: None,
    };
    write_runtime_json_with_root_in_context(data_dir, context, &binding_uri, &binding)?;
    let publication = match publish_library_uri_locked(
        data_dir,
        registry,
        context,
        uri,
        if_revision,
        Some(binding.publication_id.clone()),
    )
    .await
    {
        Ok(publication) => publication,
        Err(err) => {
            // A record this request wrote keeps its binding; otherwise
            // nothing was published and nothing stays bound to this id.
            let recorded = plain_publish_records_in_context(data_dir, context)?
                .iter()
                .any(|record| record_publication_id(record) == binding.publication_id);
            if !recorded {
                if let Err(unbind) = remove_runtime_file(data_dir, &binding_uri) {
                    tracing::warn!(error = %unbind, "chat attach: binding not removed");
                }
            }
            return Err(err);
        }
    };
    binding.publication_id = publication.publication_id.clone();
    binding.name = Some(publication.name.clone());
    binding.size_bytes = Some(publication.size_bytes);
    write_runtime_json_with_root_in_context(data_dir, context, &binding_uri, &binding)?;
    Ok(publication)
}

fn chat_attach_withdrawn() -> anyhow::Error {
    library_refusal(
        "withdrawn",
        say!("server.this_file_is_no_longer_shared_publish_it"),
    )
}

/// What the object list and stat report for an active publication.
fn publication_projection(record: &LibraryPublishRecord) -> Value {
    json!({
        "cid": record.cid,
        "uri": format!("elastos://{}", record.cid),
        "published_at": record.published_at,
        "revision": record.revision,
    })
}

/// A Library refusal with a stable code, an optional reason, and a message
/// that is safe to show.
#[derive(Debug)]
pub(crate) struct LibraryRefusal {
    pub(crate) code: &'static str,
    pub(crate) reason: Option<&'static str>,
    message: &'static str,
}

impl std::fmt::Display for LibraryRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for LibraryRefusal {}

fn library_refusal(code: &'static str, message: &'static str) -> anyhow::Error {
    anyhow::Error::new(LibraryRefusal {
        code,
        reason: None,
        message,
    })
}

/// An `unsupported` refusal; `reason` is `folder`, `protected` or
/// `not_allowed_here`.
fn library_unsupported(reason: &'static str, message: &'static str) -> anyhow::Error {
    anyhow::Error::new(LibraryRefusal {
        code: "unsupported",
        reason: Some(reason),
        message,
    })
}

/// The Library refusal anywhere in `error`'s chain.
pub(crate) fn find_library_refusal(error: &anyhow::Error) -> Option<&LibraryRefusal> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<LibraryRefusal>())
}

/// The files that this person shares with all their contacts now, by address.
pub(crate) fn files_open_to_contacts(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Vec<String>> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let shared = publish_records_in_context(data_dir, &context)?.into_iter();
    Ok(shared
        .filter(|record| record_is_published(record) && !record_is_runtime_custody(record))
        .map(|record| record.object_uri)
        .collect())
}

/// Stops sharing them, one after the other, as Library does for one file. The
/// answer is how many are still shared.
pub(crate) async fn stop_sharing_with_contacts(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    principal_id: &str,
) -> anyhow::Result<usize> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let mut left = 0;
    for uri in files_open_to_contacts(data_dir, principal_id)? {
        let registry = registry.clone();
        let stopped = library_unpublish_in_context(data_dir, registry, &context, &uri, None).await;
        if let Err(error) = stopped {
            tracing::warn!(error = %format!("{error:#}"), "a file is still shared");
            left += 1;
        }
    }
    Ok(left)
}

/// Whether all contacts of this person can open the file at `uri`.
pub(crate) fn shared_with_contacts(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> bool {
    read_publish_record_in_context(data_dir, context, uri)
        .is_ok_and(|record| record_is_published(&record) && !record_is_runtime_custody(&record))
}

/// Takes a file back from all contacts, as Unpublish does. What is sold stays.
pub(crate) async fn stop_sharing_one_with_contacts(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<()> {
    if shared_with_contacts(data_dir, context, uri) {
        library_unpublish_in_context(data_dir, registry, context, uri, None).await?;
    }
    Ok(())
}

/// Admitted like `library_publish_in_context`.
async fn library_unpublish_in_context(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
    if_revision: Option<&str>,
) -> anyhow::Result<Value> {
    context.guard_mutation()?;
    let _serialized = PUBLICATIONS.lock().await;
    let target = library_target_in_context(data_dir, context, uri)?;
    check_revision_in_context(data_dir, context, &target.uri, if_revision)?;
    let mut record = read_publish_record_in_context(data_dir, context, &target.uri)
        .context("library unpublish requires a published object")?;
    if !record_is_published(&record) {
        bail!("library object is not actively published");
    }
    // Sharing follows the record: once it is withdrawn (and out of the
    // published-CID index), peers are no longer served this CID from here.
    // Protected content keeps its existing withdrawal. For ordinary files,
    // commit the withdrawal before releasing this publication's own storage.
    let data = if record_is_runtime_custody(&record) {
        let response = registry
            .send_raw(
                "content",
                &json!({
                    "op": "unpublish",
                    "cid": record.cid,
                    "object_did": target.uri,
                    "publisher_did": context.principal_id(),
                }),
            )
            .await
            .map_err(|err| anyhow!("content provider unavailable: {err}"))?;
        if response.get("status").and_then(Value::as_str) == Some("error") {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("content unpublish failed");
            bail!("content unpublish failed: {message}");
        }
        response
            .get("data")
            .cloned()
            .ok_or_else(|| anyhow!("content unpublish response missing data"))?
    } else {
        json!({
            "availability": {
                "status": "withdrawn",
                "note": say!("server.home_could_not_confirm_deletion_of_the_stored"),
            },
        })
    };
    record.unpublished_at = Some(now_ts());
    record.shared_at = None;
    record.receipt = data
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| json!({"status": "not_provided"}));
    record.availability = data
        .get("availability")
        .cloned()
        .unwrap_or_else(|| json!({"status": "local_unpinned"}));
    write_publish_record_in_context(data_dir, context, &record)?;
    if !record_is_runtime_custody(&record) {
        let note = stored_copy_result(data_dir, &registry, context, &mut record).await;
        record.availability["note"] = json!(note);
        write_publish_record_in_context(data_dir, context, &record)?;
    }
    // It is done, also when the file itself is gone.
    let object = library_object_in_context(data_dir, context, &target.uri).ok();
    append_library_event_in_context(
        data_dir,
        context,
        "unpublish",
        &target.uri,
        json!({
            "cid": record.cid,
            "availability": record.availability,
            "object": object,
        }),
    )?;
    Ok(json!({
        "object": object,
        "uri": format!("elastos://{}", record.cid),
        "cid": record.cid,
        "receipt": record.receipt,
        "availability": record.availability,
        "unpublished_at": record.unpublished_at,
    }))
}

/// Each publication pins its own directory. Other Library directories, received
/// files, models, apps and replicas retain their own pins. Kubo checks reachability
/// at block removal, including pins outside this Home's publication index.
async fn stored_copy_result(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    record: &mut LibraryPublishRecord,
) -> &'static str {
    let copy = StoredCopy {
        object_uri: &record.object_uri,
        cid: &record.cid,
        root: record.stored_root.as_deref(),
        id: record.publication_id.as_deref(),
    };
    let (released, note) = release_stored_copy(data_dir, registry, context, copy).await;
    if let Some(released) = released {
        record.availability["copy_released"] = json!(released);
    }
    note
}

/// The copy that one publication, or one share with a person, has pinned.
struct StoredCopy<'a> {
    object_uri: &'a str,
    cid: &'a str,
    root: Option<&'a str>,
    id: Option<&'a str>,
}

/// Whether Home released this copy (`None`: it did not try), and what it says
/// about the copy.
async fn release_stored_copy(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    copy: StoredCopy<'_>,
) -> (Option<bool>, &'static str) {
    const SHARED: &str = say!("server.home_kept_the_stored_copy_because_another");
    const OLDER: &str = say!("server.an_older_copy_of_this_file_stays_on_this");
    const UNVERIFIED: &str = say!("server.home_kept_the_stored_copy_because_it_could");
    const UNKNOWN: &str = say!("server.home_could_not_confirm_deletion_of_the_stored");
    let Ok(active) = published_cids(data_dir) else {
        return (None, UNKNOWN);
    };
    let cid = copy.cid;
    let shared = active.contains(cid);
    let content =
        crate::content::ContentProvider::new(data_dir.to_owned(), Arc::downgrade(registry));
    let (Some(root), Some(id)) = (copy.root, copy.id) else {
        let note = if shared {
            SHARED
        } else if content.pinned_by_an_older_share(cid).await == Some(true) {
            OLDER
        } else {
            UNVERIFIED
        };
        return (None, note);
    };
    let alone = kept_for::nobody_stores().await;
    let _guard = crate::content::RESTORE_OR_WITHDRAW.lock().await;
    let released = registry.remove_stored_copy(root, cid, id, shared).await;
    let note = match released {
        Ok(true) => {
            if let Some(alone) = alone {
                kept_for::forget(data_dir, cid, alone).await;
            }
            let owner = context.principal_id();
            let request = json!({"object_did": copy.object_uri, "publisher_did": owner});
            if let Err(error) = content.record_withdrawal(&request, cid) {
                tracing::warn!(%error, "stored copy deleted but receipt unavailable");
            }
            say!("server.home_deleted_the_stored_copy")
        }
        Ok(false) if shared => SHARED,
        Ok(false) => match content.pinned_by_an_older_share(cid).await {
            Some(true) => OLDER,
            Some(false) => SHARED,
            None => UNVERIFIED,
        },
        Err(_) => UNKNOWN,
    };
    (Some(released.is_ok()), note)
}

/// Removes, at start, the records of shares whose file is gone, and releases
/// the stored copies that no active record names: those a stop left before
/// their record, and those an earlier Stop sharing could not release. A Home
/// that is locked does it once it is open.
#[cfg(unix)]
pub fn release_leftover_copies(data_dir: &Path, registry: &Arc<ProviderRegistry>) {
    let runtime = tokio::runtime::Handle::current();
    let registry = Arc::downgrade(registry);
    let result = crate::home_key_custody::HomeKeyVault::run_startup(
        data_dir,
        crate::home_key_custody::StartupTask::LeftoverCopies,
        move |data_dir| {
            if matches!(
                crate::HomeKeyVault::inspect(data_dir)?,
                crate::home_key_custody::HomeKeyState::LockedWrapped(_)
            ) {
                return Err(crate::home_key_custody::HomeLockedError.into());
            }
            if let Some(registry) = registry.upgrade() {
                let data_dir = data_dir.to_path_buf();
                runtime.spawn(async move { settle_copy_notes(&data_dir, &registry).await });
            }
            Ok(())
        },
    );
    if let Err(error) = result {
        tracing::warn!(%error, "library: leftover stored copies not released");
    }
}

/// Starts no store while there is no note.
#[cfg(unix)]
async fn settle_copy_notes(data_dir: &Path, registry: &Arc<ProviderRegistry>) {
    let principals = match crate::auth::list_passkey_principals(data_dir) {
        Ok(principals) => principals,
        Err(error) => {
            tracing::warn!(%error, "library: leftover stored copies not released");
            return;
        }
    };
    for principal in principals {
        let Ok(context) = LibraryContext::existing(data_dir, &principal.principal_id) else {
            continue;
        };
        {
            // No share and no move comes between the look and the removal.
            let _serialized = PUBLICATIONS.lock().await;
            if let Err(error) = remove_records_without_a_file(data_dir, &context) {
                tracing::warn!(%error, "library: the record of an ended share stays for now");
            }
        }
        for folder in COPY_NOTE_FOLDERS {
            let folder = format!("{}/{LIBRARY_RUNTIME_DIR}/{folder}", context.root());
            for name in runtime_json_names(data_dir, &folder).unwrap_or_default() {
                let note_uri = format!("{folder}/{name}");
                // One lock per note: a share or a move never waits for all.
                let _serialized = PUBLICATIONS.lock().await;
                match copy_note_is_settled(data_dir, registry, &context, &note_uri).await {
                    Ok(true) => drop_copy_note(data_dir, &note_uri),
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(%error, "library: a leftover stored copy stays for now")
                    }
                }
            }
        }
    }
}

/// Whether nothing is left to do for the note at `note_uri`: an active record
/// names its copy, or the copy is released. It waits while the record of an
/// ended share is still there. Caller holds `PUBLICATIONS`.
#[cfg(unix)]
async fn copy_note_is_settled(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    note_uri: &str,
) -> anyhow::Result<bool> {
    let mut note: LibraryPublishRecord =
        read_runtime_json_with_root_in_context(data_dir, context, note_uri)?;
    let id = record_publication_id(&note);
    // One record that cannot be read could be the one that names the copy.
    let records = format!("{}/{LIBRARY_RUNTIME_DIR}/Published", context.root());
    for name in runtime_json_names(data_dir, &records)? {
        let record: LibraryPublishRecord =
            read_runtime_json_with_root_in_context(data_dir, context, &format!("{records}/{name}"))
                .context("a publication record is unreadable")?;
        if record_is_published(&record) && record_publication_id(&record) == id {
            return Ok(!share_lost_its_file(data_dir, &record)?);
        }
    }
    // The record of a share with one person looks after its own copy.
    if person_share::names_copy(data_dir, context, &id, note.unpublished_at.is_none())? {
        return Ok(true);
    }
    let Some(root) = note.stored_root.clone() else {
        // Home stopped before the store answered. The store looks the copy up
        // by its publication, and answers also when it never got one.
        return Ok(registry
            .remove_stored_copy("", "", &id, false)
            .await
            .is_ok());
    };
    stored_copy_result(data_dir, registry, context, &mut note).await;
    if note.availability["copy_released"] == true {
        return Ok(true);
    }
    // Gone already: Home stopped between the release and this note.
    Ok(crate::carrier::local_cid_pinned(registry, &root).await == Some(false))
}

/// The names of the `.json` files in one of Library's own folders.
fn runtime_json_names(data_dir: &Path, dir_uri: &str) -> anyhow::Result<Vec<String>> {
    let dir = rooted_localhost_fs_path(data_dir, dir_uri)
        .ok_or_else(|| anyhow!("invalid Library path"))?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") {
            names.push(name);
        }
    }
    Ok(names)
}

/// Admitted like `library_publish_in_context`.
async fn library_repair_in_context(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    context: &LibraryContext<'_>,
    uri: &str,
    only_shared: bool,
) -> anyhow::Result<Value> {
    context.guard_mutation()?;
    let _serialized = PUBLICATIONS.lock().await;
    let target = library_target_in_context(data_dir, context, uri)?;
    let mut record = read_publish_record_in_context(data_dir, context, &target.uri)
        .context("library repair requires a published object")?;
    if only_shared && !record_is_published(&record) {
        return Err(library_refusal(
            "withdrawn",
            say!("server.this_file_is_not_shared_any_more"),
        ));
    }
    if record.stored_root.is_some() && !record_is_published(&record) {
        let revision = record.revision.as_deref();
        let published =
            publish_plain_locked(data_dir, &registry, context, &target, revision, None).await?;
        return Ok(published.data);
    }
    let mut request = json!({
        "op": "repair",
        "cid": record.cid,
        "object_did": target.uri,
        "publisher_did": context.principal_id(),
    });
    if !record_is_runtime_custody(&record) {
        // A plain publication stays on this Home: Repair pins it here again.
        request["availability_policy"] =
            Value::String(crate::content::LOCAL_PIN_AVAILABILITY_POLICY.to_string());
    }
    let response = crate::content::LIBRARY_REPAIR_ROOT
        .scope(
            record.stored_root.clone(),
            registry.send_raw("content", &request),
        )
        .await
        .map_err(|err| anyhow!("content provider unavailable: {err}"))?;
    if response.get("status").and_then(Value::as_str) == Some("error") {
        if record.stored_root.is_some() {
            return Err(library_refusal(
                "copy_repair_failed",
                say!("server.home_could_not_repair_the_stored_copy"),
            ));
        }
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("content repair failed");
        bail!("content repair failed: {message}");
    }
    let data = response
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow!("content repair response missing data"))?;
    record.unpublished_at = None;
    record.receipt = data
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| json!({"status": "not_provided"}));
    record.availability = data
        .get("availability")
        .cloned()
        .unwrap_or_else(|| json!({"status": "unknown"}));
    write_publish_record_in_context(data_dir, context, &record)?;
    // It is done, also when the file itself is gone.
    let object = library_object_in_context(data_dir, context, &target.uri).ok();
    append_library_event_in_context(
        data_dir,
        context,
        "repair",
        &target.uri,
        json!({
            "cid": record.cid,
            "availability": record.availability,
            "object": object,
        }),
    )?;
    Ok(json!({
        "object": object,
        "uri": format!("elastos://{}", record.cid),
        "cid": record.cid,
        "receipt": record.receipt,
        "availability": record.availability,
    }))
}

struct LibraryTarget {
    localhost_root: String,
    uri: String,
    path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct WebSpaceDirEntry {
    name: String,
    is_file: bool,
    is_dir: bool,
    size: u64,
    #[serde(default)]
    target_uri: Option<String>,
    #[serde(default)]
    resolver_state: Option<String>,
    #[serde(default)]
    resolver: Option<String>,
    #[serde(default)]
    cache_policy: Option<String>,
    #[serde(default)]
    sync_policy: Option<String>,
    #[serde(default, rename = "kind")]
    webspace_kind: Option<String>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    head_id: Option<String>,
    #[serde(default)]
    cache_state: Option<String>,
    #[serde(default)]
    sync_state: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    readonly: Option<bool>,
    #[serde(default)]
    access_policy: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebSpaceFileStat {
    path: String,
    is_file: bool,
    is_dir: bool,
    size: u64,
    #[serde(default)]
    modified: Option<u64>,
    #[serde(default)]
    created: Option<u64>,
    #[serde(default)]
    target_uri: Option<String>,
    #[serde(default)]
    resolver_state: Option<String>,
    #[serde(default)]
    resolver: Option<String>,
    #[serde(default)]
    cache_policy: Option<String>,
    #[serde(default)]
    sync_policy: Option<String>,
    #[serde(default, rename = "kind")]
    webspace_kind: Option<String>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    head_id: Option<String>,
    #[serde(default)]
    cache_state: Option<String>,
    #[serde(default)]
    sync_state: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    readonly: Option<bool>,
    #[serde(default)]
    access_policy: Option<String>,
}

async fn webspace_provider_data(
    registry: &ProviderRegistry,
    request: Value,
    op: &str,
) -> anyhow::Result<Value> {
    let response = registry
        .send_raw("webspace", &request)
        .await
        .map_err(|err| anyhow!("webspace-provider unavailable: {err}"))?;
    if let Some(words) = crate::built_webspaces::words_for_person(&response) {
        bail!("{words}");
    }
    if response.get("status").and_then(Value::as_str) == Some("error") {
        let code = response
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("webspace_error");
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("webspace-provider request failed");
        match code {
            "name_taken" => return Err(name_is_taken()),
            "stale_object" => return Err(changed_meanwhile()),
            "disk_full" => {
                let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
                return Err(anyhow::Error::from(full).context(FULL_DISK_MESSAGE));
            }
            _ => bail!("webspace-provider {op} failed [{code}]: {message}"),
        }
    }
    response
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow!("webspace-provider {op} response missing data"))
}

async fn webspace_stat_object(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<LibraryObject> {
    let data = webspace_provider_data(
        registry,
        json!({
            "op": "stat",
            "path": uri,
            "token": "",
        }),
        "stat",
    )
    .await?;
    let stat: WebSpaceFileStat =
        serde_json::from_value(data).context("webspace-provider stat response is invalid")?;
    webspace_stat_to_object(&HomeOffers::new(data_dir), uri, stat)
}

async fn webspace_download_bytes(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<LibraryDownloadBytes> {
    let uri = clean_webspace_uri(uri)?;
    let (object, bytes) = webspace_read_bytes(data_dir, registry, &uri).await?;
    Ok(LibraryDownloadBytes {
        filename: object.name,
        mime: object.mime,
        bytes,
    })
}

async fn webspace_read_bytes(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<(LibraryObject, Vec<u8>)> {
    let object = webspace_stat_object(data_dir, registry, uri).await?;
    if object.kind != "file" {
        bail!("library read target must be a file");
    }
    if let Some((object, bytes)) =
        webspace_try_cache_bytes_from_adapter(data_dir, registry, &object).await?
    {
        return Ok((object, bytes));
    }
    let content = webspace_read_provider_bytes(registry, uri).await?;
    Ok((object, content))
}

async fn webspace_sync_bytes(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<Value> {
    let object = webspace_stat_object(data_dir, registry, uri).await?;
    if object.kind != "file" {
        bail!("Spaces byte sync target must be a file");
    }
    if webspace_metadata_str(&object, "sync_state") == Some("manual_pending")
        || (webspace_metadata_bool(&object, "readonly") == Some(false)
            && webspace_metadata_str(&object, "sync_state") != Some("manual_synced"))
    {
        return webspace_sync_mutable_file_to_resolver(data_dir, registry, object).await;
    }
    if webspace_metadata_str(&object, "cache_state") == Some("content_cached")
        || webspace_metadata_str(&object, "webspace_kind") == Some("materialized-file")
    {
        let availability_hint = webspace_object_availability_hint(&object);
        return Ok(json!({
            "schema": "elastos.webspace.byte-sync-receipt/v1",
            "action": "already_content_cached",
            "handle_uri": object.uri,
            "content_synced": true,
            "foreground_read": false,
            "bytes_exposed": false,
            "availability_hint": availability_hint,
            "object": object,
            "note": say!("server.resolver_bytes_are_already_present_in_the")
        }));
    }
    let Some((cached_object, bytes)) =
        webspace_try_cache_bytes_from_adapter(data_dir, registry, &object).await?
    else {
        bail!("Spaces byte sync requires a connected resolver adapter with read_bytes");
    };
    let availability_hint = webspace_object_availability_hint(&cached_object);
    Ok(json!({
        "schema": "elastos.webspace.byte-sync-receipt/v1",
        "action": "bytes_cached_from_adapter",
        "handle_uri": cached_object.uri,
        "content_synced": true,
        "foreground_read": false,
        "bytes_exposed": false,
        "bytes_cached": bytes.len(),
        "availability_hint": availability_hint,
        "object": cached_object,
        "note": say!("server.runtime_invoked_the_resolver_adapter_and")
    }))
}

async fn webspace_sync_mutable_file_to_resolver(
    data_dir: &Path,
    registry: &ProviderRegistry,
    object: LibraryObject,
) -> anyhow::Result<Value> {
    let bytes = webspace_read_provider_bytes(registry, &object.uri).await?;
    let Some(adapter) = webspace_adapter_target(registry, &object).await? else {
        return Ok(webspace_resolver_sync_failed_receipt(
            &object,
            "resolver_write_unavailable",
            say!("server.no_connected_resolver_adapter_is_available"),
            None,
            None,
        ));
    };
    if !adapter.capabilities.contains("write_bytes") {
        return Ok(webspace_resolver_sync_failed_receipt(
            &object,
            "resolver_write_unavailable",
            say!("server.the_connected_resolver_adapter_does_not"),
            Some(adapter.provider),
            None,
        ));
    }
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "webspace-provider".to_string(),
            target: adapter.provider.clone(),
            op: "write_bytes".to_string(),
            request: json!({
                "op": "write_bytes",
                "schema": "elastos.webspace.adapter.write-bytes-request/v1",
                "mount": adapter.mount.clone(),
                "resolver": adapter.resolver.clone(),
                "handle_uri": object.uri.clone(),
                "target_uri": adapter.target_uri.clone(),
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "if_head": webspace_metadata_str(&object, "head_id"),
            }),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await
        .map_err(|err| anyhow!("WebSpace adapter write_bytes failed: {err}"))?;
    if response.get("status").and_then(Value::as_str) == Some("error") {
        let code = response
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("adapter_write_failed")
            .to_string();
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("resolver adapter write_bytes failed")
            .to_string();
        return Ok(webspace_resolver_sync_failed_receipt(
            &object,
            if code == "conflict" {
                "resolver_write_conflict"
            } else {
                "resolver_write_failed"
            },
            &message,
            Some(adapter.provider),
            Some(response),
        ));
    }
    let data = response_data_object(&response, "write_bytes")?;
    if data.get("schema").and_then(Value::as_str) != Some("elastos.webspace.adapter.write-bytes/v1")
    {
        bail!("WebSpace adapter write_bytes response schema mismatch");
    }
    let provider_sync_receipt = webspace_provider_data(
        registry,
        json!({
            "op": "sync",
            "path": object.uri.clone(),
            "token": "",
        }),
        "sync",
    )
    .await?;
    let synced_object = webspace_stat_object(data_dir, registry, &object.uri).await?;
    let availability_hint = webspace_object_availability_hint(&synced_object);
    Ok(json!({
        "schema": "elastos.webspace.resolver-sync-receipt/v1",
        "action": "resolver_write_synced",
        "handle_uri": synced_object.uri.clone(),
        "target_uri": adapter.target_uri,
        "resolver": adapter.resolver,
        "provider": adapter.provider,
        "resolver_synced": true,
        "content_synced": true,
        "fail_closed": false,
        "conflict": false,
        "bytes_exposed": false,
        "bytes_synced": bytes.len(),
        "availability_hint": availability_hint,
        "object": synced_object,
        "provider_sync_receipt": provider_sync_receipt,
        "adapter_receipt": data.get("receipt").cloned(),
        "runtime_transfer": response.get("_runtime_transfer").cloned(),
    }))
}

fn webspace_resolver_sync_failed_receipt(
    object: &LibraryObject,
    action: &str,
    message: &str,
    provider: Option<String>,
    adapter_response: Option<Value>,
) -> Value {
    json!({
        "schema": "elastos.webspace.resolver-sync-receipt/v1",
        "action": action,
        "handle_uri": object.uri.clone(),
        "target_uri": webspace_metadata_str(object, "target_uri"),
        "resolver": webspace_metadata_str(object, "resolver"),
        "provider": provider,
        "resolver_synced": false,
        "content_synced": false,
        "fail_closed": true,
        "conflict": action == "resolver_write_conflict",
        "bytes_exposed": false,
        "object": object,
        "adapter_response": adapter_response,
        "message": message,
    })
}

#[derive(Debug)]
struct WebSpaceAdapterTarget {
    mount: String,
    resolver: String,
    target_uri: String,
    provider: String,
    capabilities: BTreeSet<String>,
}

async fn webspace_try_refresh_index_from_adapter(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<()> {
    let object = match webspace_stat_object(data_dir, registry, uri).await {
        Ok(object) => object,
        Err(_) => return Ok(()),
    };
    let Some(adapter) = webspace_adapter_target(registry, &object).await? else {
        return Ok(());
    };
    if !adapter.capabilities.contains("metadata_index") {
        return Ok(());
    }
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "webspace-provider".to_string(),
            target: adapter.provider.clone(),
            op: "metadata_index".to_string(),
            request: json!({
                "op": "metadata_index",
                "schema": "elastos.webspace.adapter.metadata-index-request/v1",
                "mount": adapter.mount.clone(),
                "resolver": adapter.resolver.clone(),
                "handle_uri": object.uri,
                "target_uri": adapter.target_uri.clone(),
            }),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await
        .map_err(|err| anyhow!("WebSpace adapter metadata_index failed: {err}"))?;
    let data = response_data_object(&response, "metadata_index")?;
    if data.get("schema").and_then(Value::as_str)
        != Some("elastos.webspace.adapter.metadata-index/v1")
    {
        bail!("WebSpace adapter metadata_index response schema mismatch");
    }
    let entries = data
        .get("entries")
        .cloned()
        .ok_or_else(|| anyhow!("WebSpace adapter metadata_index response missing entries"))?;
    webspace_provider_data(
        registry,
        json!({
            "op": "refresh",
            "path": format!("localhost://WebSpaces/{}", adapter.mount),
            "entries": entries,
            "token": "",
        }),
        "refresh",
    )
    .await?;
    Ok(())
}

async fn webspace_try_cache_bytes_from_adapter(
    data_dir: &Path,
    registry: &ProviderRegistry,
    object: &LibraryObject,
) -> anyhow::Result<Option<(LibraryObject, Vec<u8>)>> {
    if webspace_metadata_str(object, "cache_state") == Some("content_cached")
        || webspace_metadata_str(object, "webspace_kind") == Some("materialized-file")
    {
        return Ok(None);
    }
    let Some(adapter) = webspace_adapter_target(registry, object).await? else {
        return Ok(None);
    };
    if !adapter.capabilities.contains("read_bytes") {
        return Ok(None);
    }
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "webspace-provider".to_string(),
            target: adapter.provider.clone(),
            op: "read_bytes".to_string(),
            request: json!({
                "op": "read_bytes",
                "schema": "elastos.webspace.adapter.read-bytes-request/v1",
                "mount": adapter.mount.clone(),
                "resolver": adapter.resolver.clone(),
                "handle_uri": object.uri,
                "target_uri": adapter.target_uri.clone(),
            }),
            transfer: ProviderTransfer::Bytes,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await
        .map_err(|err| anyhow!("WebSpace adapter read_bytes failed: {err}"))?;
    let data = response_data_object(&response, "read_bytes")?;
    if data.get("schema").and_then(Value::as_str) != Some("elastos.webspace.adapter.read-bytes/v1")
    {
        bail!("WebSpace adapter read_bytes response schema mismatch");
    }
    let encoded = data
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("WebSpace adapter read_bytes response missing data"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .context("WebSpace adapter read_bytes response has invalid base64 data")?;
    let mime = data
        .get("mime")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream");
    let source_receipt = json!({
        "schema": "elastos.webspace.adapter-cache-source/v1",
        "provider": adapter.provider.clone(),
        "resolver": adapter.resolver.clone(),
        "target_uri": adapter.target_uri.clone(),
        "runtime_transfer": response.get("_runtime_transfer").cloned(),
        "adapter_receipt": data.get("receipt").cloned(),
    });
    webspace_provider_data(
        registry,
        json!({
            "op": "cache",
            "path": object.uri,
            "content": bytes,
            "mime": mime,
            "source_receipt": source_receipt,
            "token": "",
        }),
        "cache",
    )
    .await?;
    let cached_object = webspace_stat_object(data_dir, registry, &object.uri).await?;
    Ok(Some((cached_object, bytes)))
}

async fn webspace_adapter_target(
    registry: &ProviderRegistry,
    object: &LibraryObject,
) -> anyhow::Result<Option<WebSpaceAdapterTarget>> {
    let Some(mount) = webspace_metadata_string(object, "mount") else {
        return Ok(None);
    };
    let Some(resolver) = webspace_metadata_string(object, "resolver") else {
        return Ok(None);
    };
    if resolver == "builtin" {
        return Ok(None);
    }
    let Some(target_uri) = webspace_metadata_string(object, "target_uri") else {
        return Ok(None);
    };
    let health = match webspace_provider_data(
        registry,
        json!({
            "op": "health",
            "moniker": mount.clone(),
            "token": "",
        }),
        "health",
    )
    .await
    {
        Ok(health) => health,
        Err(_) => return Ok(None),
    };
    let adapter = health
        .get("mounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|mount_health| {
            mount_health.get("moniker").and_then(Value::as_str)
                == webspace_metadata_str(object, "mount")
        })
        .and_then(|mount_health| mount_health.get("adapter"))
        .and_then(Value::as_object);
    let Some(adapter) = adapter else {
        return Ok(None);
    };
    if adapter.get("live").and_then(Value::as_bool) != Some(true)
        || adapter.get("state").and_then(Value::as_str) != Some("connected")
    {
        return Ok(None);
    }
    let Some(provider) = adapter.get("provider").and_then(Value::as_str) else {
        return Ok(None);
    };
    let capabilities = adapter
        .get("capabilities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    Ok(Some(WebSpaceAdapterTarget {
        mount,
        resolver,
        target_uri,
        provider: provider.to_string(),
        capabilities,
    }))
}

fn response_data_object<'a>(response: &'a Value, op: &str) -> anyhow::Result<&'a Value> {
    if response.get("status").and_then(Value::as_str) == Some("error") {
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("provider request failed");
        bail!("WebSpace adapter {op} failed: {message}");
    }
    response
        .get("data")
        .ok_or_else(|| anyhow!("WebSpace adapter {op} response missing data"))
}

fn webspace_metadata_string(object: &LibraryObject, key: &str) -> Option<String> {
    webspace_metadata_str(object, key).map(str::to_string)
}

fn webspace_metadata_str<'a>(object: &'a LibraryObject, key: &str) -> Option<&'a str> {
    object
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get(key))
        .and_then(Value::as_str)
}

fn webspace_metadata_bool(object: &LibraryObject, key: &str) -> Option<bool> {
    object
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get(key))
        .and_then(Value::as_bool)
}

async fn webspace_read_provider_bytes(
    registry: &ProviderRegistry,
    uri: &str,
) -> anyhow::Result<Vec<u8>> {
    let data = webspace_provider_data(
        registry,
        json!({
            "op": "read",
            "path": uri,
            "token": "",
            "offset": null,
            "length": null,
        }),
        "read",
    )
    .await?;
    data.get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("webspace-provider read response missing content"))?
        .iter()
        .map(|value| {
            value
                .as_u64()
                .filter(|byte| *byte <= u8::MAX as u64)
                .map(|byte| byte as u8)
                .ok_or_else(|| anyhow!("webspace-provider read response has invalid byte"))
        })
        .collect()
}

/// Which object the caller looked at, by the revision it was shown. The Space
/// changes that one or none.
async fn webspace_seen(
    data_dir: &Path,
    registry: &ProviderRegistry,
    uri: &str,
    if_revision: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let Some(shown) = if_revision.filter(|shown| !shown.trim().is_empty()) else {
        return Ok(None);
    };
    let object = webspace_stat_object(data_dir, registry, uri).await?;
    let id = webspace_metadata_string(&object, "object_id");
    if object.revision != shown || id.is_none() {
        return Err(changed_meanwhile());
    }
    Ok(id)
}

/// All files of a writable Space lie in one table, which is written whole at
/// each change.
const MAX_SPACE_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Whether a file of this size can go to this place. Said before it is sent.
pub(crate) fn refuse_large_space_file(uri: &str, size: u64) -> anyhow::Result<()> {
    if is_webspace_uri(uri) && size > MAX_SPACE_FILE_BYTES {
        bail!(say!("server.files_up_to_8_mb_can_be_saved_in_a_space_this"));
    }
    Ok(())
}

async fn webspace_write_bytes(
    registry: &ProviderRegistry,
    uri: &str,
    bytes: &[u8],
    create_only: bool,
    seen: Option<String>,
) -> anyhow::Result<Value> {
    refuse_large_space_file(uri, bytes.len() as u64)?;
    webspace_provider_data(
        registry,
        json!({
            "op": "write",
            "path": uri,
            "token": "",
            "content": bytes,
            "append": false,
            "create_only": create_only,
            "if_object": seen,
        }),
        "write",
    )
    .await
}

async fn webspace_mkdir(registry: &ProviderRegistry, uri: &str) -> anyhow::Result<Value> {
    webspace_provider_data(
        registry,
        json!({
            "op": "mkdir",
            "path": uri,
            "token": "",
            "parents": false,
        }),
        "mkdir",
    )
    .await
}

/// One file, or a folder with nothing in it: no page offers more.
async fn webspace_delete_permanently(
    registry: &ProviderRegistry,
    uri: &str,
    seen: Option<String>,
) -> anyhow::Result<Value> {
    webspace_provider_data(
        registry,
        json!({
            "op": "delete",
            "path": uri,
            "token": "",
            "recursive": false,
            "if_object": seen,
        }),
        "delete",
    )
    .await
}

fn webspace_entry_object(
    offers: &HomeOffers<'_>,
    parent_uri: &str,
    entry: WebSpaceDirEntry,
) -> anyhow::Result<LibraryObject> {
    let uri = child_uri(parent_uri, &entry.name)?;
    webspace_stat_to_object(
        offers,
        &uri,
        WebSpaceFileStat {
            path: uri.clone(),
            is_file: entry.is_file,
            is_dir: entry.is_dir,
            size: entry.size,
            modified: None,
            created: None,
            target_uri: entry.target_uri,
            resolver_state: entry.resolver_state,
            resolver: entry.resolver,
            cache_policy: entry.cache_policy,
            sync_policy: entry.sync_policy,
            webspace_kind: entry.webspace_kind,
            object_id: entry.object_id,
            head_id: entry.head_id,
            cache_state: entry.cache_state,
            sync_state: entry.sync_state,
            provider: entry.provider,
            readonly: entry.readonly,
            access_policy: entry.access_policy,
        },
    )
}

fn webspace_stat_to_object(
    offers: &HomeOffers<'_>,
    uri: &str,
    stat: WebSpaceFileStat,
) -> anyhow::Result<LibraryObject> {
    let uri = clean_webspace_uri(uri)?;
    let is_dir = stat.is_dir && !stat.is_file;
    let name = if uri == "localhost://WebSpaces" {
        "Spaces".to_string()
    } else {
        uri.rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("Space")
            .to_string()
    };
    let revision = format!(
        "rev:webspace:{}",
        hex::encode(Sha256::digest(format!(
            "{}:{}:{}",
            stat.path,
            stat.size,
            stat.object_id.as_deref().unwrap_or_default()
        )))
    );
    let metadata = webspace_object_metadata(&uri, &stat);
    let availability = webspace_availability_label(&metadata);
    let readonly = stat.readonly.unwrap_or(true);
    let viewers = if is_dir {
        Vec::new()
    } else {
        offers.viewers(&name)
    };
    let viewer = viewers.first().map(|viewer| viewer.id.clone());
    let mime = if is_dir {
        "inode/directory".to_string()
    } else if stat.webspace_kind.as_deref() == Some("file-endpoint") {
        "application/json".to_string()
    } else {
        mime_for_name(&name).to_string()
    };
    let capabilities = if is_dir {
        if readonly {
            vec!["open", "list", "properties"]
        } else {
            vec!["open", "list", "new_folder", "write", "properties"]
        }
    } else if readonly {
        vec!["open", "read", "download", "properties"]
    } else {
        vec![
            "open",
            "read",
            "download",
            "write",
            "delete_permanently",
            "properties",
        ]
    };
    let content_cid = if is_dir {
        None
    } else {
        webspace_content_cid_from_metadata(&metadata)
    };
    Ok(LibraryObject {
        schema: LIBRARY_OBJECT_SCHEMA,
        uri,
        name,
        kind: if is_dir { "directory" } else { "file" },
        mime,
        size: stat.size,
        created_at: stat.created.unwrap_or(0),
        modified_at: stat.modified.unwrap_or(0),
        revision,
        viewer,
        viewers,
        thumbnail_uri: None,
        availability,
        blocked_reason: None,
        content_cid,
        published_cid: None,
        metadata: Some(metadata),
        published: Some(false),
        publication: None,
        shared: Some(false),
        shared_with: Vec::new(),
        capabilities,
    })
}

fn localhost_space_pointer_object(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<LibraryObject> {
    let uri = crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?
        .localhost_root()
        .to_string();
    let target = library_target_from_root(data_dir, &uri, &uri)?;
    let metadata = fs::metadata(&target.path).ok();
    let modified_at = metadata
        .as_ref()
        .and_then(|metadata| system_time_secs(metadata.modified().ok()))
        .unwrap_or_else(now_ts);
    let created_at = metadata
        .as_ref()
        .and_then(|metadata| system_time_secs(metadata.created().ok()))
        .unwrap_or(modified_at);
    Ok(LibraryObject {
        schema: LIBRARY_OBJECT_SCHEMA,
        uri: uri.clone(),
        name: "Localhost".to_string(),
        kind: "directory",
        mime: "inode/directory".to_string(),
        size: 0,
        created_at,
        modified_at,
        revision: format!("rev:space:{}", hex::encode(Sha256::digest(uri.as_bytes()))),
        viewer: None,
        viewers: Vec::new(),
        thumbnail_uri: None,
        availability: "local-principal".to_string(),
        blocked_reason: None,
        content_cid: None,
        published_cid: None,
        metadata: Some(json!({
            "schema": "elastos.library.space-pointer/v1",
            "space": "localhost",
            "label": "Localhost",
            "target_uri": uri,
            "provider": "object-provider",
            "authority": "signed-principal-root",
            "writable": true,
            "note": say!("server.this_opens_the_signed_principals_mutable")
        })),
        published: Some(false),
        publication: None,
        shared: Some(false),
        shared_with: Vec::new(),
        capabilities: vec!["open", "list", "properties"],
    })
}

fn sort_spaces_root_objects(objects: &mut [LibraryObject]) {
    objects.sort_by(|left, right| {
        spaces_root_rank(left)
            .cmp(&spaces_root_rank(right))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
}

fn spaces_root_rank(object: &LibraryObject) -> u8 {
    match object.name.as_str() {
        "Localhost" => 0,
        "Elastos" => 1,
        _ => 2,
    }
}

fn webspace_content_cid_from_metadata(metadata: &Value) -> Option<String> {
    metadata
        .get("target_uri")
        .and_then(Value::as_str)
        .and_then(|target| target.strip_prefix("elastos://"))
        .map(str::trim)
        .filter(|cid| cid::Cid::try_from(*cid).is_ok())
        .map(str::to_string)
}

fn webspace_object_metadata(uri: &str, stat: &WebSpaceFileStat) -> Value {
    let mount = uri
        .strip_prefix("localhost://WebSpaces/")
        .and_then(|rest| rest.split('/').next())
        .filter(|segment| !segment.is_empty());
    let target_uri = stat
        .target_uri
        .clone()
        .or_else(|| inferred_webspace_target_uri(uri));
    let mut metadata = json!({
        "schema": "elastos.library.webspace-object/v1",
        "handle_uri": uri,
        "mount": mount,
        "resolver_state": stat.resolver_state.as_deref().unwrap_or("resolved"),
        "resolver": stat.resolver.as_deref().unwrap_or("builtin"),
        "cache_policy": stat.cache_policy.as_deref().unwrap_or("metadata-only"),
        "sync_policy": stat.sync_policy.as_deref().unwrap_or("manual"),
        "cache_state": stat.cache_state.as_deref().unwrap_or("metadata_cached"),
        "sync_state": stat.sync_state.as_deref().unwrap_or("manual_idle"),
        "webspace_kind": stat.webspace_kind.as_deref().unwrap_or("webspace-object"),
        "readonly": stat.readonly.unwrap_or(true),
        "access_policy": stat.access_policy.as_deref().unwrap_or("resolver-readonly"),
        "provider": stat.provider.as_deref().unwrap_or("webspace-provider"),
    });
    if let Some(object_id) = stat.object_id.as_deref() {
        metadata["object_id"] = Value::String(object_id.to_string());
    }
    if let Some(head_id) = stat.head_id.as_deref() {
        metadata["head_id"] = Value::String(head_id.to_string());
    }
    if let Some(target_uri) = target_uri {
        metadata["target_uri"] = Value::String(target_uri);
    }
    if let Some(hint) = webspace_availability_hint(uri, stat, metadata.get("target_uri")) {
        metadata["availability_hint"] = hint;
    }
    metadata
}

fn webspace_availability_hint(
    uri: &str,
    stat: &WebSpaceFileStat,
    target_uri: Option<&Value>,
) -> Option<Value> {
    if !stat.is_file {
        return None;
    }
    let resolver = stat.resolver.as_deref().unwrap_or("builtin");
    if resolver == "builtin" || resolver == "local-materialized" {
        return None;
    }
    let target_uri = target_uri.and_then(Value::as_str)?;
    let webspace_kind = stat.webspace_kind.as_deref().unwrap_or("webspace-object");
    let cache_state = stat.cache_state.as_deref().unwrap_or("metadata_cached");
    let sync_state = stat.sync_state.as_deref().unwrap_or("manual_idle");
    let readonly = stat.readonly.unwrap_or(true);
    let status = if !readonly && sync_state == "manual_synced" {
        "resolver_synced"
    } else if readonly && webspace_kind == "materialized-file" && cache_state == "content_cached" {
        "resolver_cached"
    } else {
        return None;
    };
    Some(json!({
        "schema": "elastos.webspace.availability-hint/v1",
        "scope": "resolver",
        "status": status,
        "handle_uri": uri,
        "target_uri": target_uri,
        "resolver": resolver,
        "cache_state": cache_state,
        "sync_state": sync_state,
        "not_content_availability": true,
        "note": say!("server.this_is_a_resolver_cache_hint_only_it_is_not")
    }))
}

fn webspace_availability_label(metadata: &Value) -> String {
    match metadata
        .get("availability_hint")
        .and_then(|hint| hint.get("status"))
        .and_then(Value::as_str)
    {
        Some("resolver_synced") => "resolver-synced",
        Some("resolver_cached") => "resolver-cached",
        _ => "resolver-owned",
    }
    .to_string()
}

fn webspace_object_availability_hint(object: &LibraryObject) -> Option<Value> {
    object
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("availability_hint"))
        .cloned()
}

fn inferred_webspace_target_uri(uri: &str) -> Option<String> {
    let cid = uri.strip_prefix("localhost://WebSpaces/Elastos/content/")?;
    let cid = cid.split('/').next()?.trim();
    if cid.is_empty() {
        None
    } else {
        Some(format!("elastos://{cid}"))
    }
}

// Upload still uses `write_library_file_bytes`. Slice 4b: the WebSpace/local
// mixed arm keeps `library_target`, `read_library_file_bytes`,
// `check_revision`, `append_library_event` and
// `extract_archive_entries_to_local_destination`. Every other operation
// passes its admitted context.
fn library_target(data_dir: &Path, principal_id: &str, uri: &str) -> anyhow::Result<LibraryTarget> {
    library_target_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        uri,
    )
}

fn read_library_file_bytes(
    data_dir: &Path,
    principal_id: &str,
    target: &LibraryTarget,
) -> anyhow::Result<Vec<u8>> {
    read_library_file_bytes_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        target,
    )
}

fn write_library_file_bytes(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    _mime: Option<&str>,
    if_revision: Option<&str>,
    create_only: bool,
    bytes: &[u8],
) -> anyhow::Result<LibraryObject> {
    write_library_file_bytes_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        uri,
        _mime,
        if_revision,
        create_only,
        bytes,
    )
}

#[cfg(all(test, unix))]
fn copy_library_directory(
    data_dir: &Path,
    principal_id: &str,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<()> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    copy_library_directory_in_context(data_dir, &context, rule, from, to, &NewEntries::default())
        .map(|_| ())
}

#[cfg(all(test, unix))]
fn move_library_directory(
    data_dir: &Path,
    principal_id: &str,
    rule: &StartWalkRule,
    from: &LibraryTarget,
    to: &LibraryTarget,
) -> anyhow::Result<()> {
    move_library_directory_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        rule,
        from,
        to,
        &mut LeftLinks::default(),
    )
}

fn check_revision(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    expected: Option<&str>,
) -> anyhow::Result<()> {
    check_revision_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        uri,
        expected,
    )
}

#[cfg(all(test, unix))]
fn read_trash_record(
    data_dir: &Path,
    principal_id: &str,
    trash_uri: &str,
) -> anyhow::Result<LibraryTrashRecord> {
    read_trash_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        trash_uri,
    )
}

#[cfg(all(test, unix))]
fn write_trash_record(
    data_dir: &Path,
    principal_id: &str,
    record: &LibraryTrashRecord,
) -> anyhow::Result<()> {
    write_trash_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        record,
    )
}

#[cfg(all(test, unix))]
fn remove_trash_record(data_dir: &Path, principal_id: &str, trash_uri: &str) -> anyhow::Result<()> {
    remove_trash_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        trash_uri,
    )
}

#[cfg(all(test, unix))]
fn read_publish_record(
    data_dir: &Path,
    principal_id: &str,
    object_uri: &str,
) -> anyhow::Result<LibraryPublishRecord> {
    read_publish_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        object_uri,
    )
}

#[cfg(all(test, unix))]
fn write_publish_record(
    data_dir: &Path,
    principal_id: &str,
    record: &LibraryPublishRecord,
) -> anyhow::Result<()> {
    write_publish_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        record,
    )
}

#[cfg(all(test, unix))]
fn remove_publish_record(
    data_dir: &Path,
    principal_id: &str,
    object_uri: &str,
) -> anyhow::Result<()> {
    remove_publish_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        object_uri,
    )
}

#[cfg(all(test, unix))]
fn move_publish_record(
    data_dir: &Path,
    principal_id: &str,
    from_uri: &str,
    to_uri: &str,
) -> anyhow::Result<()> {
    move_publish_record_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        from_uri,
        to_uri,
        |_| Ok(()),
    )
}

#[cfg(all(test, unix))]
fn plain_publish_records(data_dir: &Path, principal_id: &str) -> Vec<LibraryPublishRecord> {
    publish_records(data_dir, principal_id)
        .into_iter()
        .filter(|record| !record_is_runtime_custody(record))
        .collect()
}

fn publish_records(data_dir: &Path, principal_id: &str) -> Vec<LibraryPublishRecord> {
    try_publish_records(data_dir, principal_id).unwrap_or_default()
}

fn try_publish_records(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Vec<LibraryPublishRecord>> {
    let context = match LibraryContext::existing(data_dir, principal_id) {
        Ok(context) => context,
        Err(error) => {
            tracing::warn!(%error, "library: skipping unresolved publish-record principal");
            return Ok(Vec::new());
        }
    };
    publish_records_in_context(data_dir, &context)
}

#[cfg(all(test, unix))]
fn write_runtime_json_with_root(
    data_dir: &Path,
    principal_id: &str,
    root: &str,
    uri: &str,
    value: &impl Serialize,
) -> anyhow::Result<()> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    if context.root() != root {
        bail!("Library context root mismatch");
    }
    write_runtime_json_with_root_in_context(data_dir, &context, uri, value)
}

#[cfg(all(test, unix))]
fn read_runtime_json_with_root<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    principal_id: &str,
    root: &str,
    uri: &str,
) -> anyhow::Result<T> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    if context.root() != root {
        bail!("Library context root mismatch");
    }
    read_runtime_json_with_root_in_context(data_dir, &context, uri)
}

fn append_library_event(
    data_dir: &Path,
    principal_id: &str,
    op: &str,
    uri: &str,
    details: Value,
) -> anyhow::Result<LibraryEvent> {
    append_library_event_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        op,
        uri,
        details,
    )
}

#[cfg(all(test, unix))]
fn read_library_events_with_root(
    data_dir: &Path,
    principal_id: &str,
    root: &str,
) -> anyhow::Result<Vec<LibraryEvent>> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    if context.root() != root {
        bail!("Library context root mismatch");
    }
    read_library_events_with_root_in_context(data_dir, &context)
}

#[cfg(all(test, unix))]
fn write_library_events_with_root(
    data_dir: &Path,
    principal_id: &str,
    root: &str,
    events: &[LibraryEvent],
) -> anyhow::Result<()> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    if context.root() != root {
        bail!("Library context root mismatch");
    }
    write_library_events_with_root_in_context(data_dir, &context, events)
}

fn library_target_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<LibraryTarget> {
    let localhost_root = context.root().to_string();
    context.store.guard_target(data_dir, &context.authority)?;
    library_target_from_root(data_dir, &localhost_root, uri)
}

fn library_target_from_root(
    data_dir: &Path,
    localhost_root: &str,
    uri: &str,
) -> anyhow::Result<LibraryTarget> {
    let target = library_target_by_name(data_dir, localhost_root, uri)?;
    refuse_linked_folders(data_dir, &target)?;
    Ok(target)
}

/// Where an object is by its name. Nothing is opened there before
/// [`refuse_linked_folders`].
fn library_target_by_name(
    data_dir: &Path,
    localhost_root: &str,
    uri: &str,
) -> anyhow::Result<LibraryTarget> {
    let uri = clean_library_uri(localhost_root, uri)?;
    let rooted = uri
        .strip_prefix("localhost://")
        .ok_or_else(|| anyhow!("library object URI must be localhost://"))?;
    let path = rooted_localhost_fs_path(data_dir, rooted)
        .ok_or_else(|| anyhow!("invalid library object path"))?;
    // An app's saved data belongs to that app. Every path that Library opens,
    // makes or replaces is worked out here, and none is in an app's folder.
    if crate::app_data::in_an_apps_folder(&uri, &path) {
        bail!(crate::app_data::NOT_ITS_FOLDER);
    }
    // Nor is one a file that Browser keeps, or a folder around it could take the sign-ins to websites along.
    if browsers_files::is_browsers(&uri, &path) {
        return Err(library_unsupported("not_allowed_here", BROWSER_KEEPS));
    }
    Ok(LibraryTarget {
        localhost_root: localhost_root.to_string(),
        uri,
        path,
    })
}

const BROWSER_KEEPS: &str = say!("server.browser_keeps_your_sign_ins_to_websites_in");

/// Library works in the person's own folders, never through a link to
/// another place. The object itself may be a link: it can be deleted.
fn refuse_linked_folders(data_dir: &Path, target: &LibraryTarget) -> anyhow::Result<()> {
    if let Some(parent) = target.path.parent() {
        if crate::object_store::guard_components(data_dir, parent).is_err() {
            return Err(linked_object_refusal());
        }
    }
    Ok(())
}

fn linked_object_refusal() -> anyhow::Error {
    library_unsupported(
        "link",
        say!("server.this_is_a_link_or_it_is_in_a_linked_folder"),
    )
}

/// What the object is, without following a link; `None` when nothing is there.
fn object_kind(data_dir: &Path, target: &LibraryTarget) -> anyhow::Result<Option<NameKind>> {
    let relative = target.path.strip_prefix(data_dir)?;
    match HeldName::hold(data_dir, relative).and_then(|held| held.kind()) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        found => Ok(found?),
    }
}

fn is_folder_or_absent(data_dir: &Path, target: &LibraryTarget) -> anyhow::Result<bool> {
    let kind = object_kind(data_dir, target)?;
    Ok(kind.is_none_or(|kind| kind == NameKind::Folder))
}

/// The object's name in its held folder. Every folder change in Library is made
/// through this, so no change reaches past a link, also one put there meanwhile.
fn held(data_dir: &Path, path: &Path) -> anyhow::Result<HeldName> {
    #[cfg(test)]
    stop_here_when_armed()?;
    Ok(HeldName::hold(data_dir, path.strip_prefix(data_dir)?)?)
}

/// What the object itself is. A link has no answer.
fn object_metadata(data_dir: &Path, path: &Path) -> std::io::Result<fs::Metadata> {
    #[cfg(test)]
    crate::auth::principal_object_io::record_raw_read(path);
    let relative = path.strip_prefix(data_dir).map_err(std::io::Error::other)?;
    HeldName::hold(data_dir, relative)?.metadata()
}

fn make_folders(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    #[cfg(test)]
    stop_here_when_armed()?;
    HeldName::hold_making_folders(data_dir, path.strip_prefix(data_dir)?)?
        .make_folder_if_absent()?;
    Ok(())
}

fn make_parent_folders(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    path.parent()
        .map_or(Ok(()), |parent| make_folders(data_dir, parent))
}

/// What a folder holds. A link to a folder is not opened.
fn folder_entries(
    data_dir: &Path,
    folder: &LibraryTarget,
) -> anyhow::Result<Vec<(String, NameKind)>> {
    let entries = held_entries(data_dir, folder)?.into_iter();
    Ok(entries.map(|(name, entry)| (name, entry.kind)).collect())
}

/// What of a folder goes into an archive: no link, and nothing that Home keeps among the person's own.
fn packed_entries(data_dir: &Path, folder: &LibraryTarget) -> anyhow::Result<Vec<String>> {
    let own = |name: &str| browsers_files::left_out(&folder.uri, &folder.path, name);
    let entries = folder_entries(data_dir, folder)?.into_iter();
    let packed = entries.filter(|(name, kind)| *kind != NameKind::Link && !own(name));
    Ok(packed.map(|(name, _)| name).collect())
}

fn held_entries(
    data_dir: &Path,
    folder: &LibraryTarget,
) -> anyhow::Result<Vec<(String, HeldEntry)>> {
    #[cfg(test)]
    crate::auth::principal_object_io::record_raw_read(&folder.path);
    let folder = held(data_dir, &folder.path)?;
    if folder.kind()? == Some(NameKind::Link) {
        return Err(linked_object_refusal());
    }
    let entries = folder.entries()?.into_iter();
    Ok(entries
        .map(|entry| (entry.name.to_string_lossy().to_string(), entry))
        .collect())
}

fn remove_if_there(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    let held = HeldName::hold(data_dir, path.strip_prefix(data_dir)?);
    match held.and_then(|held| held.remove()) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// Refuses an object reached through a link anywhere from the data root down
/// to the object itself, so a viewer that opens or saves by URI stays inside
/// the principal's own folders.
#[cfg(test)]
pub(crate) fn refuse_linked_library_object(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<()> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    refuse_linked_library_object_in_context(data_dir, &context, uri)
}

fn valid_picker_name(relative: &str) -> bool {
    relative.len() <= 1024
        && !relative.contains(['*', '\\', '?', '#'])
        && !relative.chars().any(char::is_control)
        && (relative.is_empty()
            || relative
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.') && part.trim() == part))
}

/// The Home picker sees visible regular files and directories in one person's
/// Library. The shell supplies a relative name, never a host path.
pub(crate) fn file_picker_target(
    data_dir: &Path,
    principal: &str,
    relative: &str,
) -> anyhow::Result<(String, PathBuf)> {
    if !valid_picker_name(relative) {
        bail!("invalid file picker name");
    }
    let root = crate::auth::principal_stored_localhost_root(Some(data_dir), principal)
        .map_err(anyhow::Error::msg)?;
    let uri = if relative.is_empty() {
        root.clone()
    } else {
        format!("{root}/{relative}")
    };
    let target = library_target_from_root(data_dir, &root, &uri)?;
    crate::auth::ensure_no_symlink_components(data_dir, &target.path)?;
    let top = library_target_from_root(data_dir, &root, &root)?.path;
    // Neither it nor a folder around it is one that no list shows.
    let mut around = (root, top);
    for name in relative.split('/').filter(|name| !name.is_empty()) {
        if browsers_files::left_out(&around.0, &around.1, name) {
            bail!("invalid file picker name");
        }
        around = (format!("{}/{name}", around.0), around.1.join(name));
    }
    Ok((target.uri, target.path))
}

/// How many bytes an app reads of a file that the picker found. On the disk the
/// file is larger, because it is sealed there.
pub(crate) fn file_picker_size(
    data_dir: &Path,
    principal: &str,
    uri: &str,
    path: &Path,
) -> anyhow::Result<u64> {
    let context = LibraryContext::existing(data_dir, principal)?;
    let key = context.protection_key_id(data_dir)?;
    context.content_bound(data_dir, uri, path, key.as_deref())
}

/// One page of a folder, folders first and then by name. A name that the picker
/// cannot share is listed without a `uri`, so its owner reads why it is missing.
pub(crate) fn file_picker_entries(
    data_dir: &Path,
    principal: &str,
    relative: &str,
    start: u16,
) -> anyhow::Result<Value> {
    const PAGE: usize = 16;
    let (uri, folder) = file_picker_target(data_dir, principal, relative)?;
    #[cfg(test)]
    crate::auth::principal_object_io::record_raw_read(&folder);
    let mut entries: Vec<_> = held(data_dir, &folder)?
        .entries()?
        .into_iter()
        .filter(|entry| matches!(entry.kind, NameKind::File | NameKind::Folder))
        .filter_map(|entry| Some((entry.kind == NameKind::File, entry.name.into_string().ok()?)))
        .filter(|(_, name)| !name.starts_with('.'))
        .filter(|(_, name)| !browsers_files::left_out(&uri, &folder, name))
        .collect();
    entries.sort_by_cached_key(|(file, name)| {
        (*file, crate::letter_forms::for_order(name), name.clone())
    });
    let start = usize::from(start);
    let next = Some(start + PAGE)
        .filter(|next| *next < entries.len())
        .and_then(|next| u16::try_from(next).ok());
    let page = entries.into_iter().skip(start).take(PAGE);
    let page = page.map(|(file, name)| {
        let uri = match relative {
            "" => name.clone(),
            folder => format!("{folder}/{name}"),
        };
        json!({ "name": name, "uri": valid_picker_name(&uri).then_some(uri), "directory": !file })
    });
    let mut answer = json!({ "entries": page.collect::<Vec<_>>(), "next": next });
    if start > 0 {
        answer["previous"] = start.saturating_sub(PAGE).into();
    }
    Ok(answer)
}

/// A larger picture shows its name only, in Home's own window for choosing.
const PICKER_PICTURE_BYTES: u64 = 24 * 1024 * 1024;

/// One of this person's pictures for Home's own window for choosing a file,
/// with its type as the bytes say it. `None` when a page cannot show it.
pub(crate) fn file_picker_picture(
    data_dir: &Path,
    principal: &str,
    relative: &str,
) -> anyhow::Result<Option<(&'static str, Vec<u8>)>> {
    let (uri, path) = file_picker_target(data_dir, principal, relative)?;
    let file = fs::symlink_metadata(&path)?;
    if !file.is_file() || file.len() > PICKER_PICTURE_BYTES {
        return Ok(None);
    }
    let context = LibraryContext::existing(data_dir, principal)?;
    let target = library_target_from_root(data_dir, context.root(), &uri)?;
    let bytes = read_library_file_bytes_in_context(data_dir, &context, &target)?;
    let kind = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return Ok(None),
    };
    Ok(Some((kind, bytes)))
}

/// Documents launch uses Library visible places and raw-file viewer routing.
/// Metadata and the bounded envelope probe establish eligibility without a read
/// or migration of the file body, including legacy plaintext.
pub(crate) fn authorize_document_launch_object(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
    require_viewer_extension: bool,
) -> anyhow::Result<()> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    refuse_linked_library_object_in_context(data_dir, &context, uri)?;
    let target = library_target_from_root(data_dir, context.root(), uri)?;
    if target.uri != uri
        || !is_publishable_place(context.root(), &target.uri)
        || (require_viewer_extension && !viewer_ids_for_name(&target.uri).contains(&"documents"))
        || !fs::symlink_metadata(&target.path)?.is_file()
    {
        bail!("Library object is not a Documents file");
    }
    let key_id = context.protection_key_id(data_dir)?;
    crate::object_store::ObjectStore {
        data_dir,
        path: &target.path,
        expected: crate::auth::PrincipalRootObjectExpectation {
            principal_id,
            localhost_root: context.root(),
            object_uri: &target.uri,
            data_key_id: key_id.as_deref(),
        },
    }
    .validate_viewer_header()
}

/// Link inspection reads no content and needs no recovery key, so it skips
/// the store's target guard (which refuses recovery-key creation in the
/// object helper).
fn refuse_linked_library_object_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<()> {
    let target = library_target_from_root(data_dir, context.root(), uri)?;
    crate::auth::ensure_no_symlink_components(data_dir, &target.path)
        .map_err(|_| anyhow!(say!("server.this_file_is_a_link_or_is_in_a_linked_folder")))
}

/// Typed refusal for any Library URI inside an agent's signing-key custody
/// folder. `List` inspects this type so only signing-key custody refusals
/// surface their reason on the list message, while every other `List` refusal
/// keeps its existing wrapper and logs the cause chain privately.
#[derive(Debug)]
struct AgentSigningCustodyRefusal;

impl std::fmt::Display for AgentSigningCustodyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.library_cannot_use_an_agents_signing_key"))
    }
}

impl std::error::Error for AgentSigningCustodyRefusal {}

fn clean_library_uri(localhost_root: &str, uri: &str) -> anyhow::Result<String> {
    let uri = uri.trim().trim_end_matches('/').to_string();
    if !uri.starts_with("localhost://") {
        bail!("library object URI must be localhost://");
    }
    // Every check below, and the filesystem path, use this one canonical
    // string: "…/Agents /" would otherwise be checked as "Agents " and
    // resolved as "Agents".
    let uri = elastos_common::localhost::rooted_localhost_uri(&uri)
        .ok_or_else(|| anyhow!("invalid library object URI"))?;
    let under_root = uri == localhost_root
        || uri
            .strip_prefix(localhost_root)
            .is_some_and(|rest| rest.starts_with('/'));
    if !under_root {
        bail!("library object URI is outside the active principal root");
    }
    if uri.split('/').any(|part| part == ".." || part == ".") {
        bail!("library object URI must not contain traversal segments");
    }
    // Agent journals are not Library objects: every object operation, including
    // the source and target of move, copy and rename, comes through here.
    if crate::provider_resource::in_agents_area(&uri) {
        bail!("Agent journals under .AppData/Agents/ are not Library objects");
    }
    if crate::provider_resource::in_agent_signing_custody(&uri) {
        return Err(AgentSigningCustodyRefusal.into());
    }
    Ok(uri)
}

pub fn object_helper_init_extra(_data_dir: &Path, did: &str) -> anyhow::Result<Value> {
    #[cfg(unix)]
    crate::auth::archive_custody::prepare_object_helper_key(_data_dir)?;
    Ok(json!({ "runtime_did": did }))
}

/// The start walk's folder-depth rule for Library writes (#449). Home does
/// not start while a protected folder is 16 or more folders below its root,
/// so Library refuses to create such a file or folder, by write, upload,
/// folder, copy, move, rename, Trash, restore or archive extraction.
struct StartWalkRule {
    localhost_root: String,
    inventory: Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1>,
    unread: Option<String>,
}

impl StartWalkRule {
    fn new(data_dir: &Path, localhost_root: &str) -> Self {
        // The helper cannot read the grants; `check` covers every root there.
        let unread = if elastos_identity::object_helper_process() {
            None
        } else {
            crate::api::capsule_inventory::read_active_storage_grants(data_dir).err()
        };
        Self {
            localhost_root: localhost_root.to_string(),
            inventory: crate::api::auth_gateway::principal_root_protected_object_inventory(
                data_dir,
                localhost_root,
            ),
            unread,
        }
    }

    fn file(&self, uri: &str) -> anyhow::Result<()> {
        self.check(uri, false)
    }

    fn folder(&self, uri: &str) -> anyhow::Result<()> {
        self.check(uri, true)
    }

    /// The object helper cannot read the capsules' storage grants, and a
    /// capsule can be installed while Home runs. There, every folder directly
    /// below the person's root also counts as a start-walk root, so the depth
    /// bound holds for any root a grant can name.
    fn check(&self, uri: &str, folder: bool) -> anyhow::Result<()> {
        if let Some(file) = &self.unread {
            bail!("library write was not saved: the start-walk rule could not read {file}");
        }
        let root = &self.localhost_root;
        crate::auth::refuse_principal_root_depth_breach(root, &self.inventory, uri, folder)?;
        if !elastos_identity::object_helper_process() {
            return Ok(());
        }
        let first = uri
            .strip_prefix(root.as_str())
            .map(|rest| rest.trim_start_matches('/'));
        let Some(first) =
            first.and_then(|rest| rest.split('/').next().filter(|name| !name.is_empty()))
        else {
            return Ok(());
        };
        let declared = [
            crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(format!("{root}/{first}")),
        ];
        crate::auth::refuse_principal_root_depth_breach(root, &declared, uri, folder)
    }

    /// `from` copied or moved to `to_uri`: every file and folder it holds is
    /// checked before anything is written, so a refused copy or move of
    /// ordinary folders changes nothing. A link counts as a file and is not
    /// followed. The writers check each path again as they create it, for a
    /// file added to `from` after this check (that can stop a copy or move
    /// partway). Returns how many links there are.
    fn tree(&self, data_dir: &Path, from: &Path, to_uri: &str) -> anyhow::Result<usize> {
        let from_here = held(data_dir, from)?;
        let kind = from_here.kind()?;
        if kind != Some(NameKind::Folder) {
            self.file(to_uri)?;
            return Ok(usize::from(kind == Some(NameKind::Link)));
        }
        let mut links = 0;
        self.folder(to_uri)?;
        #[cfg(test)]
        crate::auth::principal_object_io::record_raw_read(from);
        for entry in from_here.entries()? {
            let to_uri = format!("{to_uri}/{}", entry.name.to_string_lossy());
            links += self.tree(data_dir, &from.join(&entry.name), &to_uri)?;
        }
        Ok(links)
    }
}

pub(crate) fn is_webspace_uri(uri: &str) -> bool {
    uri == "localhost://WebSpaces"
        || uri
            .strip_prefix("localhost://WebSpaces/")
            .is_some_and(|rest| !rest.is_empty())
}

fn clean_webspace_uri(uri: &str) -> anyhow::Result<String> {
    let uri = uri.trim().trim_end_matches('/').to_string();
    if !is_webspace_uri(&uri) {
        bail!("Library Spaces URI must be under localhost://WebSpaces");
    }
    if uri.split('/').any(|part| part == ".." || part == ".") {
        bail!("Library Spaces URI must not contain traversal segments");
    }
    Ok(uri)
}

fn library_request_touches_webspace(request: &ObjectProviderRequest) -> bool {
    fn any_webspace(values: &[&str]) -> bool {
        values
            .iter()
            .any(|value| is_webspace_uri(value.trim_end_matches('/')))
    }

    match request {
        // Named for the same reason `Buy` is: it carries a mint, never a URI,
        // so no WebSpace path can be hiding in it.
        ObjectProviderRequest::DownloadOwnedCopy { .. } => false,
        ObjectProviderRequest::List { uri: Some(uri), .. } => any_webspace(&[uri]),
        ObjectProviderRequest::Stat { uri, .. }
        | ObjectProviderRequest::Read { uri, .. }
        | ObjectProviderRequest::Download { uri, .. }
        | ObjectProviderRequest::ExtractArchive { uri, .. }
        | ObjectProviderRequest::ArchiveEntries { uri, .. }
        | ObjectProviderRequest::ArchivePreviewEntry { uri, .. }
        | ObjectProviderRequest::Write { uri, .. }
        | ObjectProviderRequest::Rename { uri, .. }
        | ObjectProviderRequest::Trash { uri, .. }
        | ObjectProviderRequest::DeletePermanently { uri, .. }
        | ObjectProviderRequest::Status { uri, .. }
        | ObjectProviderRequest::Sync { uri, .. }
        | ObjectProviderRequest::Publish { uri, .. }
        | ObjectProviderRequest::Unpublish { uri, .. }
        | ObjectProviderRequest::Repair { uri, .. }
        | ObjectProviderRequest::DiscardProtection { uri, .. }
        | ObjectProviderRequest::UnfinishedProtections { uri, .. }
        | ObjectProviderRequest::Share { uri, .. }
        | ObjectProviderRequest::SharedAccess { uri, .. } => any_webspace(&[uri]),
        ObjectProviderRequest::CompressArchive { uri, uris, .. } => {
            uri.as_deref().is_some_and(|uri| any_webspace(&[uri]))
                || uris
                    .iter()
                    .any(|uri| is_webspace_uri(uri.trim_end_matches('/')))
        }
        ObjectProviderRequest::ArchiveExtractEntries {
            uri,
            destination_uri,
            ..
        } => any_webspace(&[uri, destination_uri]),
        ObjectProviderRequest::Mkdir { parent_uri, .. } => any_webspace(&[parent_uri]),
        ObjectProviderRequest::Move {
            uri,
            target_parent_uri,
            ..
        }
        | ObjectProviderRequest::Copy {
            uri,
            target_parent_uri,
            ..
        } => any_webspace(&[uri, target_parent_uri]),
        ObjectProviderRequest::Restore {
            uri, target_uri, ..
        } => target_uri
            .as_deref()
            .map(|target_uri| any_webspace(&[uri, target_uri]))
            .unwrap_or_else(|| any_webspace(&[uri])),
        ObjectProviderRequest::PublishProgress { .. }
        | ObjectProviderRequest::Roots { .. }
        | ObjectProviderRequest::Search { .. }
        | ObjectProviderRequest::List { uri: None, .. }
        | ObjectProviderRequest::EmptyTrash { .. }
        | ObjectProviderRequest::Events { .. }
        | ObjectProviderRequest::ListRuntimeCustody { .. }
        | ObjectProviderRequest::ImportRuntimeCustody { .. }
        | ObjectProviderRequest::Buy { .. }
        | ObjectProviderRequest::BuyOffer { .. }
        | ObjectProviderRequest::OpenViewer { .. }
        | ObjectProviderRequest::ReadViewer { .. }
        | ObjectProviderRequest::CloseViewer { .. } => false,
    }
}

/// Where an item in Trash was before, and whether Empty Trash leaves it there.
fn say_what_trash_knows(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    item: &LibraryTarget,
    shown_uri: &str,
    metadata: &mut Value,
) {
    let note = trash_note(data_dir, context, shown_uri);
    if let Ok(Some(record)) = &note {
        metadata["trash"] = json!({
            "schema": LIBRARY_TRASH_RECORD_SCHEMA,
            "trash_uri": record.trash_uri,
            "original_uri": record.original_uri,
            "original_name": record.original_name,
            "trashed_at": record.trashed_at,
        });
    }
    if is_a_part(data_dir, context, item, &note).unwrap_or(true) {
        metadata["part"] = json!(true);
    }
}

/// A link as an object of its own: it can be seen, moved and deleted, and says
/// nothing about where it leads. `shown` is the place it is shown at.
fn library_link_object(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    link: &LibraryTarget,
    shown: &LibraryTarget,
) -> anyhow::Result<LibraryObject> {
    use std::hash::{Hash as _, Hasher as _};
    let there = held(data_dir, &link.path)?;
    let text = there.link_text()?;
    let mut hasher = std::hash::DefaultHasher::new();
    (&shown.uri, text).hash(&mut hasher);
    let in_trash = is_trash_uri(&shown.localhost_root, &shown.uri);
    let mut revision = format!("rev:link:{:016x}", hasher.finish());
    revision = numbered_in_trash(data_dir, context, &shown.uri, revision);
    // One that is still on its way gets the mark of its new place there.
    if in_trash && link.uri == shown.uri {
        revision = revision_in_trash(&revision, there.mark()?);
    }
    let capabilities = match in_trash {
        true => vec!["restore", "delete_permanently", "properties"],
        false => vec!["rename", "move", "trash", "properties"],
    };
    let visibility =
        library_visibility_metadata(&shown.localhost_root, &shown.uri, false, None, None, false);
    let mut metadata = json!({
        "schema": "elastos.library.object-metadata/v1",
        "visibility": visibility,
    });
    if in_trash {
        say_what_trash_knows(data_dir, context, link, &shown.uri, &mut metadata);
    }
    Ok(LibraryObject {
        schema: LIBRARY_OBJECT_SCHEMA,
        uri: shown.uri.clone(),
        name: shown.uri.rsplit('/').next().unwrap_or("link").to_string(),
        kind: "link",
        mime: "inode/symlink".to_string(),
        size: 0,
        created_at: 0,
        modified_at: 0,
        revision,
        viewer: None,
        viewers: Vec::new(),
        thumbnail_uri: None,
        availability: record_availability_label(None),
        blocked_reason: None,
        content_cid: None,
        published_cid: None,
        metadata: Some(metadata),
        published: None,
        publication: None,
        shared: None,
        shared_with: Vec::new(),
        capabilities,
    })
}

fn library_object_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<LibraryObject> {
    library_object(
        data_dir,
        context,
        uri,
        &mut Listing::of_one(data_dir),
        None,
        None,
    )
}

// Bind the revision and CID to this read or save. Another window can already
// have replaced the file by the time we collect its other metadata.
fn library_file_response(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    bytes: &[u8],
) -> anyhow::Result<LibraryObject> {
    library_object(
        data_dir,
        context,
        uri,
        &mut Listing::of_one(data_dir),
        None,
        Some(bytes),
    )
}

/// What the objects of one listing share.
struct Listing<'a> {
    offers: HomeOffers<'a>,
    files: Option<ListedFiles>,
    /// The names of the publication records there are. `None` asks for each.
    records: Option<BTreeSet<String>>,
    rows: bool,
}

impl<'a> Listing<'a> {
    fn of_one(data_dir: &'a Path) -> Self {
        Self {
            offers: HomeOffers::new(data_dir),
            files: None,
            records: None,
            rows: false,
        }
    }

    fn begin(
        data_dir: &'a Path,
        context: &LibraryContext<'_>,
        folder: &LibraryTarget,
        entries: &[(String, HeldEntry)],
    ) -> Self {
        let files = ListedFiles::open(data_dir, context, folder, entries);
        // A small folder asks for each of its records, as one object does.
        let records = (files.as_ref())
            .is_some_and(ListedFiles::is_large)
            .then(|| publish_record_names(data_dir, context));
        Self {
            offers: HomeOffers::new(data_dir),
            files,
            records: records.flatten(),
            rows: false,
        }
    }

    fn has_record(&self, context: &LibraryContext<'_>, uri: &str) -> bool {
        self.records.as_ref().is_none_or(|records| {
            let record = publish_record_uri(context.root(), uri);
            record
                .rsplit('/')
                .next()
                .is_some_and(|name| records.contains(name))
        })
    }
}

fn library_object(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    listing: &mut Listing<'_>,
    entry: Option<(&str, &HeldEntry)>,
    content: Option<&[u8]>,
) -> anyhow::Result<LibraryObject> {
    let localhost_root = context.root();
    let target = library_target_by_name(data_dir, localhost_root, uri)?;
    // Nothing is opened for a file that is known.
    let known = (listing.files.as_mut().zip(entry))
        .and_then(|(files, (name, entry))| files.known(name, entry));
    if known.is_none() {
        refuse_linked_folders(data_dir, &target)?;
        if object_kind(data_dir, &target)? == Some(NameKind::Link) {
            return library_link_object(data_dir, context, &target, &target);
        }
    }
    // A place with no directory yet is the empty folder `list` already shows;
    // its times are unknown (0).
    let metadata = if known.is_some() {
        None
    } else {
        match object_metadata(data_dir, &target.path) {
            Ok(metadata) => Some(metadata),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if library_roots_in_context(data_dir, context)?
                    .iter()
                    .any(|root| root.uri == target.uri)
                {
                    None
                } else {
                    return Err(err.into());
                }
            }
            Err(err) => return Err(err.into()),
        }
    };
    let is_dir = known.is_none() && metadata.as_ref().is_none_or(fs::Metadata::is_dir);
    let file_len = metadata.as_ref().map_or(0, fs::Metadata::len);
    let name = if target.uri == target.localhost_root {
        "Home".to_string()
    } else {
        target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("object")
            .to_string()
    };
    let (modified_at, created_at) = match (&metadata, &known) {
        (Some(metadata), _) => {
            let modified_at = system_time_secs(metadata.modified().ok()).unwrap_or_else(now_ts);
            let created_at = system_time_secs(metadata.created().ok()).unwrap_or(modified_at);
            (modified_at, created_at)
        }
        (None, Some((created_at, _))) => {
            let modified_at = entry.and_then(|(_, entry)| entry.modified);
            (modified_at.unwrap_or(*created_at), *created_at)
        }
        (None, None) => (0, 0),
    };
    let metadata_only = context.store.metadata_only(&context.authority);
    let mut blocked_reason = metadata_only.then(|| "home_locked".to_string());
    let (size, revision, content_cid) = if is_dir {
        (0, directory_revision(data_dir, context, &target)?, None)
    } else if metadata_only {
        blocked_object_projection(&target.uri, file_len, modified_at)
    } else if let Some(bytes) = content {
        let head = FileHead::of(bytes);
        (head.size, head.revision(), Some(head.content_cid()?))
    } else if let Some((_, head)) = &known {
        // The request must be admitted to the content, as for reading it.
        context.guard_mutation()?;
        (head.size, head.revision(), Some(head.content_cid()?))
    } else {
        match read_library_file_bytes_in_context(data_dir, context, &target) {
            Ok(bytes) => {
                let head = FileHead::of(&bytes);
                if let Some((files, (name, entry))) = listing.files.as_mut().zip(entry) {
                    files.keep(data_dir, &target, name, entry, created_at, &head);
                }
                (head.size, head.revision(), Some(head.content_cid()?))
            }
            Err(err) if is_unencrypted_principal_root_object(&err) => {
                blocked_reason = Some("protected_principal_root_object_not_encrypted".to_string());
                blocked_object_projection(&target.uri, file_len, modified_at)
            }
            Err(err) if is_damaged_principal_root_object(&err) => {
                blocked_reason = Some("protected_principal_root_object_damaged".to_string());
                blocked_object_projection(&target.uri, file_len, modified_at)
            }
            Err(err) => return Err(err),
        }
    };
    let revision = match is_trash_child_uri(&target.localhost_root, &target.uri) {
        true => {
            let mark = match (&known, entry) {
                (Some(_), Some((_, entry))) => entry.mark,
                _ => held(data_dir, &target.path)?.mark()?,
            };
            let revision = numbered_in_trash(data_dir, context, &target.uri, revision);
            revision_in_trash(&revision, mark)
        }
        false => revision,
    };
    let record = if metadata_only || !listing.has_record(context, &target.uri) {
        None
    } else {
        read_publish_record_in_context(data_dir, context, &target.uri).ok()
    };
    let active_record = record.as_ref().filter(|record| record_is_published(record));
    let published_cid = active_record.map(|record| record.cid.clone());
    let is_trash_root = is_trash_root_uri(&target.localhost_root, &target.uri);
    let in_trash = is_trash_uri(&target.localhost_root, &target.uri);
    let visibility = library_visibility_metadata(
        &target.localhost_root,
        &target.uri,
        is_dir,
        blocked_reason.as_deref(),
        active_record,
        !metadata_only,
    );
    let capabilities = if blocked_reason.is_some() && in_trash && !metadata_only {
        // Home cannot open it, so it cannot go back either.
        vec!["delete_permanently", "properties"]
    } else if blocked_reason.is_some() {
        vec!["properties"]
    } else if is_trash_root {
        vec!["open", "list", "empty_trash", "properties"]
    } else if in_trash {
        vec!["restore", "delete_permanently", "properties"]
    } else if is_dir {
        let mut capabilities = vec![
            "open",
            "list",
            "rename",
            "move",
            "copy",
            "trash",
            "properties",
        ];
        if target.uri != target.localhost_root
            && !is_runtime_private_uri(&target.localhost_root, &target.uri)
        {
            capabilities.push("download");
            capabilities.push("compress_archive");
        }
        capabilities
    } else {
        let mut capabilities = vec![
            "open",
            "read",
            "download",
            "rename",
            "move",
            "copy",
            "publish",
            "trash",
            "properties",
        ];
        if !is_runtime_private_uri(&target.localhost_root, &target.uri) {
            capabilities.push("compress_archive");
        }
        if active_record.is_some() {
            capabilities.push("unpublish");
            capabilities.push("repair");
            capabilities.push("share");
        }
        if is_extractable_archive_name(&name) {
            capabilities.push("extract_archive");
        }
        if active_record.is_none() && listing.offers.protects() {
            capabilities.push("protect");
        }
        capabilities
    };
    let mut local_metadata = if listing.rows {
        let mut metadata = json!({
            "schema": "elastos.library.object-metadata/v1",
            "visibility": {
                "placement": visibility["placement"],
                "effective_access": visibility["effective_access"],
            },
        });
        if let Some(archive_support) = archive_support_for_name(&name).filter(|_| !is_dir) {
            metadata["archive_support"] = archive_support;
        }
        metadata
    } else if is_dir {
        json!({
            "schema": "elastos.library.object-metadata/v1",
            "visibility": visibility,
        })
    } else {
        let mut metadata = json!({
            "schema": "elastos.library.object-metadata/v1",
            "visibility": visibility,
            "content_identity": {
                "schema": "elastos.library.content-identity/v1",
                "current_cid": content_cid.clone(),
                "scope": "local-object-head",
                "published_cid": published_cid.clone(),
                "note": say!("server.the_current_cid_is_the_immutable_raw_byte_cid")
            }
        });
        if let Some(archive_support) = archive_support_for_name(&name) {
            metadata["archive_support"] = archive_support;
        }
        metadata
    };
    if !metadata_only {
        if let Some(protected_content) = active_record
            .and_then(runtime_custody_library_identity_metadata)
            .or_else(|| {
                runtime_custody_capsule_identity_metadata(data_dir, context, &target, &name)
            })
        {
            local_metadata["protected_content"] = protected_content;
        }
        if in_trash && !is_trash_root {
            say_what_trash_knows(data_dir, context, &target, &target.uri, &mut local_metadata);
        }
    }
    let local_metadata = Some(local_metadata);
    let viewers = listing.offers.viewers(uri);
    let viewer = viewers.first().map(|viewer| viewer.id.clone());
    let availability = if blocked_reason.is_some() {
        "blocked".to_string()
    } else {
        record_availability_label(record.as_ref())
    };
    Ok(LibraryObject {
        schema: LIBRARY_OBJECT_SCHEMA,
        uri: target.uri,
        name,
        kind: if is_dir { "directory" } else { "file" },
        mime: if is_dir {
            "inode/directory".to_string()
        } else {
            mime_for_name(uri).to_string()
        },
        size,
        created_at,
        modified_at,
        revision,
        viewer,
        viewers,
        thumbnail_uri: None,
        availability,
        blocked_reason,
        content_cid,
        published_cid,
        metadata: local_metadata,
        published: (!metadata_only).then_some(active_record.is_some()),
        publication: active_record.map(publication_projection),
        shared: (!metadata_only)
            .then(|| active_record.is_some_and(|record| record.shared_at.is_some())),
        shared_with: match metadata_only || is_dir {
            true => Vec::new(),
            false => person_share::names(data_dir, context, uri),
        },
        capabilities,
    })
}

fn library_visibility_metadata(
    localhost_root: &str,
    uri: &str,
    is_dir: bool,
    blocked_reason: Option<&str>,
    active_record: Option<&LibraryPublishRecord>,
    publication_known: bool,
) -> Value {
    let placement = if is_trash_uri(localhost_root, uri) {
        "trash"
    } else if is_runtime_private_uri(localhost_root, uri) {
        "runtime_private"
    } else if is_public_uri(localhost_root, uri) {
        "public_folder"
    } else {
        "private_folder"
    };
    let share_policy = active_record
        .and_then(|record| record.share_policy.as_deref())
        .unwrap_or("not_shared");
    let effective_access = if blocked_reason.is_some() {
        "blocked"
    } else if active_record.is_some_and(|record| record.shared_at.is_some()) {
        match share_policy {
            "recipient_scoped" => "recipient_scoped_link",
            _ => "public_content_link",
        }
    } else if active_record.is_some() {
        "public_content_link"
    } else {
        "principal_private"
    };
    let published_cid = active_record.map(|record| record.cid.clone());

    json!({
        "schema": LIBRARY_VISIBILITY_SCHEMA,
        "placement": placement,
        "placement_label": match placement {
            "public_folder" => "Public folder",
            "trash" => "Trash",
            "runtime_private" => "Runtime private area",
            _ => say!("server.private_folder"),
        },
        "effective_access": effective_access,
        "published": publication_known.then_some(active_record.is_some()),
        "published_cid": published_cid.clone(),
        "published_link": published_cid.map(|cid| format!("elastos://{cid}")),
        "shared": publication_known.then(|| active_record.is_some_and(|record| record.shared_at.is_some())),
        "share_policy": publication_known.then_some(share_policy),
        "public_folder_policy": "placement_only",
        "publish_required_for_public_link": publication_known.then_some(!is_dir && active_record.is_none()),
        "note": say!("server.public_folder_placement_is_a_user_facing")
    })
}

fn is_public_uri(localhost_root: &str, uri: &str) -> bool {
    let public_root = format!("{}/Public", localhost_root.trim_end_matches('/'));
    uri == public_root || uri.starts_with(&format!("{public_root}/"))
}

fn raw_content_cid(digest: &[u8]) -> anyhow::Result<String> {
    let multihash = cid::multihash::Multihash::<64>::wrap(0x12, digest)
        .map_err(|err| anyhow!("failed to build raw content CID: {err}"))?;
    Ok(cid::Cid::new_v1(0x55, multihash).to_string())
}

fn is_unencrypted_principal_root_object(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .to_string()
            .contains(crate::auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED)
    })
}

fn is_damaged_principal_root_object(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .to_string()
            .contains(crate::auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED)
    })
}

/// The revision with the random number in the note of the item in Trash that `uri`
/// is or is in. Elsewhere, and without that number, it stays as it is.
fn numbered_in_trash(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    revision: String,
) -> String {
    let trash = format!("{}/.Trash/", context.root());
    let Some(below) = uri.strip_prefix(&trash) else {
        return revision;
    };
    let item = trash + below.split('/').next().unwrap_or_default();
    let which = match trash_note(data_dir, context, &item) {
        Ok(note) => note.and_then(|note| note.folder),
        // Which note this is on the disk tells the item from a later one, also when
        // both notes are damaged in the same way.
        Err(_) => {
            let note = rooted_localhost_fs_path(data_dir, &trash_record_uri(context.root(), &item));
            let mark = note.and_then(|note| held(data_dir, &note).ok()?.mark().ok()?);
            Some(format!("unread:{mark:?}"))
        }
    };
    match which {
        Some(which) => format!("{revision}:{which}"),
        None => revision,
    }
}

/// In Trash a revision is of this one item, not only of what it holds. A
/// window that still shows an earlier item with the same name and content must
/// not delete a later one for good.
fn revision_in_trash(revision: &str, mark: Option<elastos_common::held_path::FileMark>) -> String {
    let Some((number, size, (seconds, nanos))) = mark.map(|mark| mark.written()) else {
        return revision.to_string();
    };
    let item = format!("{revision}:{number}:{size}:{seconds}:{nanos}");
    format!("rev:trash:{}", hex::encode(Sha256::digest(item)))
}

/// Size, revision and CID of an item Library lists without opening it.
fn blocked_object_projection(
    uri: &str,
    len: u64,
    modified_at: u64,
) -> (u64, String, Option<String>) {
    let revision_input = format!("{uri}:{len}:{modified_at}");
    (
        len,
        format!(
            "rev:blocked:{}",
            hex::encode(Sha256::digest(revision_input))
        ),
        None,
    )
}

fn read_library_file_bytes_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<Vec<u8>> {
    context
        .store
        .read_file(data_dir, &context.authority, &target.uri, &target.path)
}

fn write_library_file_bytes_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    _mime: Option<&str>,
    if_revision: Option<&str>,
    create_only: bool,
    bytes: &[u8],
) -> anyhow::Result<LibraryObject> {
    let target = library_target_in_context(data_dir, context, uri)?;
    if is_trash_uri(&target.localhost_root, &target.uri) {
        bail!("library Trash accepts objects only through delete");
    }
    if crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri) {
        bail!(say!("server.this_folder_holds_an_agents_signing_key_and_6"));
    }
    if create_only && if_revision.is_some_and(|value| !value.trim().is_empty()) {
        bail!("library create-only write does not accept if_revision");
    }
    let seen = see_revision(data_dir, context, &target, if_revision)?;
    StartWalkRule::new(data_dir, &target.localhost_root).file(&target.uri)?;
    make_parent_folders(data_dir, &target.path)?;
    person_share::free_the_name(data_dir, context, &target.uri)?;
    match create_only {
        true => create_library_file(data_dir, context, &target, bytes)?,
        false => {
            withdraw_missing_publication(data_dir, context, &target.uri)?;
            let (uri, path) = (&target.uri, &target.path);
            match seen {
                Some(seen) => context.replace_seen(data_dir, uri, path, bytes, seen),
                None => context.write(data_dir, uri, path, bytes, false),
            }
            .map_err(or_changed_meanwhile)?;
        }
    }
    let object = library_file_response(data_dir, context, &target.uri, bytes)?;
    append_library_event_in_context(
        data_dir,
        context,
        "write",
        &target.uri,
        json!({
            "object": object.clone(),
        }),
    )?;
    Ok(object)
}

fn library_download_object_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<(LibraryObject, String, Vec<u8>)> {
    let target = library_target_in_context(data_dir, context, uri)?;
    let object = library_object_in_context(data_dir, context, &target.uri)?;
    if object_kind(data_dir, &target)? == Some(NameKind::File) {
        let bytes = read_library_file_bytes_in_context(data_dir, context, &target)?;
        let filename = object.name.clone();
        return Ok((object, filename, bytes));
    }
    if object_kind(data_dir, &target)? != Some(NameKind::Folder) {
        bail!("library download target must be a file or directory");
    }
    let bytes = archive_library_directory(data_dir, context, &target, archive_format)?;
    let filename = format!(
        "{}.{}",
        safe_archive_name(&object.name),
        archive_format.extension()
    );
    let mut archive_object = object;
    archive_object.mime = archive_format.mime().to_string();
    archive_object.size = bytes.len() as u64;
    Ok((archive_object, filename, bytes))
}

fn compress_library_archive(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: Option<&str>,
    uris: &[String],
    if_revision: Option<&str>,
) -> anyhow::Result<LibraryObject> {
    if !uris.is_empty() {
        if uri.is_some() {
            bail!("library compress_archive accepts either uri or uris, not both");
        }
        if if_revision.is_some() {
            bail!("library selected compress_archive does not accept if_revision");
        }
        let (parent_uri, targets) = library_selection_archive_targets(data_dir, context, uris)?;
        ensure_library_archive_budget(data_dir, context, &targets, LibraryArchiveBudget::Compress)?;
        let bytes = archive_library_selection_zip(data_dir, context, &targets)?;
        let filename = library_selection_archive_filename(&parent_uri, LibraryArchiveFormat::Zip);
        let archive_uri = unique_child_uri_in_context(data_dir, context, &parent_uri, &filename)?;
        let object = write_library_file_bytes_in_context(
            data_dir,
            context,
            &archive_uri,
            Some(LibraryArchiveFormat::Zip.mime()),
            None,
            true,
            &bytes,
        )?;
        append_library_event_in_context(
            data_dir,
            context,
            "compress_archive",
            &archive_uri,
            json!({
                "uris": targets.iter().map(|target| target.uri.clone()).collect::<Vec<_>>(),
                "object": object.clone(),
            }),
        )?;
        return Ok(object);
    }

    let uri = uri.ok_or_else(|| anyhow!("library compress_archive requires uri or uris"))?;
    let target = library_target_in_context(data_dir, context, uri)?;
    if target.uri == target.localhost_root {
        bail!(say!("server.library_cannot_download_or_compress_all_of"));
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library folders cannot be compressed");
    }
    if !matches!(
        object_kind(data_dir, &target)?,
        Some(NameKind::File | NameKind::Folder)
    ) {
        bail!("library compress_archive target must be a file or directory");
    }
    // Before the revision check, which reads the whole object.
    ensure_library_archive_budget(
        data_dir,
        context,
        std::slice::from_ref(&target),
        LibraryArchiveBudget::Compress,
    )?;
    check_revision_in_context(data_dir, context, &target.uri, if_revision)?;
    let parent_uri = target
        .uri
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .ok_or_else(|| anyhow!("library compress_archive target has no parent"))?;
    let name = target
        .uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Library");
    let filename = format!("{}.zip", safe_archive_name(name));
    let bytes = archive_library_single_zip(data_dir, context, &target)?;
    let archive_uri = unique_child_uri_in_context(data_dir, context, &parent_uri, &filename)?;
    let object = write_library_file_bytes_in_context(
        data_dir,
        context,
        &archive_uri,
        Some(LibraryArchiveFormat::Zip.mime()),
        None,
        true,
        &bytes,
    )?;
    append_library_event_in_context(
        data_dir,
        context,
        "compress_archive",
        &archive_uri,
        json!({
            "source_uri": target.uri,
            "object": object.clone(),
        }),
    )?;
    Ok(object)
}

fn archive_library_directory(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<Vec<u8>> {
    if target.uri == target.localhost_root {
        bail!(say!("server.library_cannot_download_or_compress_all_of"));
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library folders cannot be downloaded");
    }
    ensure_library_archive_budget(
        data_dir,
        context,
        std::slice::from_ref(target),
        LibraryArchiveBudget::Download,
    )?;
    match archive_format {
        LibraryArchiveFormat::TarGz => archive_library_directory_tar_gz(data_dir, context, target),
        LibraryArchiveFormat::Zip => archive_library_directory_zip(data_dir, context, target),
    }
}

/// What one archive Library builds in memory may hold (#481). A download
/// holds no more than Home extracts from one archive; Compress, which holds
/// several copies at once, no more than one upload, so its result is never
/// larger than an upload.
#[derive(Debug, Clone, Copy)]
enum LibraryArchiveBudget {
    Download,
    Compress,
}

impl LibraryArchiveBudget {
    fn admits(self, total: u64, largest: u64) -> bool {
        match self {
            Self::Download => {
                total <= MAX_ARCHIVE_EXPANDED_BYTES && largest <= MAX_ARCHIVE_ENTRY_BYTES
            }
            Self::Compress => total <= MAX_ARCHIVE_ENTRY_BYTES,
        }
    }
}

/// A download or Compress refused before any content was read.
#[derive(Debug)]
pub(crate) struct LibraryArchiveTooLarge(LibraryArchiveBudget);

impl std::fmt::Display for LibraryArchiveTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            LibraryArchiveBudget::Download => write!(
                formatter,
                say!("server.too_large_to_download_at_once_limit_max"),
                max_archive_expanded_bytes = MAX_ARCHIVE_EXPANDED_BYTES >> 30,
                max_archive_entry_bytes = MAX_ARCHIVE_ENTRY_BYTES >> 20
            ),
            LibraryArchiveBudget::Compress => write!(
                formatter,
                say!("server.too_large_to_compress_at_once_limit_max"),
                max_archive_entry_bytes = MAX_ARCHIVE_ENTRY_BYTES >> 20
            ),
        }
    }
}

impl std::error::Error for LibraryArchiveTooLarge {}

/// Reads no content: each file counts the most a read of it can return,
/// judged from its head and tail (the store's `content_bound`). The root's
/// protection key comes from the store once, never from Auth per child.
fn ensure_library_archive_budget(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    targets: &[LibraryTarget],
    budget: LibraryArchiveBudget,
) -> anyhow::Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    let data_key_id = context.protection_key_id(data_dir)?;
    let (mut total, mut largest) = (0u64, 0u64);
    for target in targets {
        add_library_archive_source_bytes(
            data_dir,
            context,
            data_key_id.as_deref(),
            target,
            &mut total,
            &mut largest,
        )?;
    }
    if !budget.admits(total, largest) {
        return Err(LibraryArchiveTooLarge(budget).into());
    }
    Ok(())
}

fn add_library_archive_source_bytes(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    data_key_id: Option<&str>,
    target: &LibraryTarget,
    total: &mut u64,
    largest: &mut u64,
) -> anyhow::Result<()> {
    if !object_metadata(data_dir, &target.path)?.is_dir() {
        let content = context.content_bound(data_dir, &target.uri, &target.path, data_key_id)?;
        *total = total.saturating_add(content);
        *largest = (*largest).max(content);
        return Ok(());
    }
    for name in packed_entries(data_dir, target)? {
        let child_uri = format!("{}/{}", target.uri, name);
        let child = library_target_from_root(data_dir, context.root(), &child_uri)?;
        add_library_archive_source_bytes(data_dir, context, data_key_id, &child, total, largest)?;
    }
    Ok(())
}

fn archive_library_directory_tar_gz(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<Vec<u8>> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let archive_root = PathBuf::from(archived_name(
        target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("Library"),
    ));
    append_library_archive_entry(&mut builder, data_dir, context, target, &archive_root)?;
    let encoder = builder.into_inner()?;
    let bytes = encoder.finish()?;
    Ok(bytes)
}

fn archive_library_directory_zip(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let archive_root = PathBuf::from(archived_name(
        target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("Library"),
    ));
    append_library_zip_entry(&mut writer, data_dir, context, target, &archive_root)?;
    Ok(writer.finish()?.into_inner())
}

fn archive_library_selection(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uris: &[String],
    archive_format: LibraryArchiveFormat,
) -> anyhow::Result<(String, Vec<u8>)> {
    let (parent_uri, targets) = library_selection_archive_targets(data_dir, context, uris)?;
    ensure_library_archive_budget(data_dir, context, &targets, LibraryArchiveBudget::Download)?;
    let bytes = match archive_format {
        LibraryArchiveFormat::TarGz => {
            archive_library_selection_tar_gz(data_dir, context, &targets)?
        }
        LibraryArchiveFormat::Zip => archive_library_selection_zip(data_dir, context, &targets)?,
    };
    Ok((
        library_selection_archive_filename(&parent_uri, archive_format),
        bytes,
    ))
}

fn library_selection_archive_targets(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uris: &[String],
) -> anyhow::Result<(String, Vec<LibraryTarget>)> {
    if uris.len() < 2 {
        bail!("library selected archive requires at least two objects");
    }
    let mut seen = BTreeSet::new();
    let mut parent_uri: Option<String> = None;
    let mut targets = Vec::new();
    for uri in uris {
        let target = library_target_in_context(data_dir, context, uri)?;
        if !seen.insert(target.uri.clone()) {
            continue;
        }
        if target.uri == target.localhost_root {
            bail!(say!("server.library_cannot_download_or_compress_all_of"));
        }
        if is_runtime_private_uri(&target.localhost_root, &target.uri) {
            bail!("runtime-private Library folders cannot be downloaded");
        }
        if !matches!(
            object_kind(data_dir, &target)?,
            Some(NameKind::File | NameKind::Folder)
        ) {
            bail!("library selected archive entries must be files or directories");
        }
        let parent = target
            .uri
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_string())
            .ok_or_else(|| anyhow!("library selected archive entry has no parent"))?;
        if parent_uri
            .as_deref()
            .is_some_and(|expected| expected != parent)
        {
            bail!("library selected archive entries must share one parent folder");
        }
        parent_uri = Some(parent);
        targets.push(target);
    }
    if targets.len() < 2 {
        bail!("library selected archive requires at least two unique objects");
    }
    let parent_uri = parent_uri.ok_or_else(|| anyhow!("library selected archive has no parent"))?;
    Ok((parent_uri, targets))
}

fn library_selection_archive_filename(
    parent_uri: &str,
    archive_format: LibraryArchiveFormat,
) -> String {
    let parent_name = parent_uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Library");
    format!(
        "{} Selection.{}",
        safe_archive_name(parent_name),
        archive_format.extension()
    )
}

fn archive_library_selection_tar_gz(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    targets: &[LibraryTarget],
) -> anyhow::Result<Vec<u8>> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for target in targets {
        let name = target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("Library");
        append_library_archive_entry(
            &mut builder,
            data_dir,
            context,
            target,
            &PathBuf::from(archived_name(name)),
        )?;
    }
    let encoder = builder.into_inner()?;
    Ok(encoder.finish()?)
}

fn archive_library_selection_zip(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    targets: &[LibraryTarget],
) -> anyhow::Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for target in targets {
        let name = target
            .uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("Library");
        append_library_zip_entry(
            &mut writer,
            data_dir,
            context,
            target,
            &PathBuf::from(archived_name(name)),
        )?;
    }
    Ok(writer.finish()?.into_inner())
}

fn archive_library_single_zip(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let name = target
        .uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Library");
    append_library_zip_entry(
        &mut writer,
        data_dir,
        context,
        target,
        &PathBuf::from(archived_name(name)),
    )?;
    Ok(writer.finish()?.into_inner())
}

fn library_archive_entries(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    most: Option<usize>,
) -> anyhow::Result<Value> {
    if object_kind(data_dir, target)? != Some(NameKind::File) {
        bail!("library archive listing target must be a file");
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library archives cannot be listed");
    }
    let name = library_archive_name(target, "listing")?;
    if !is_extractable_archive_name(&name) {
        bail!("library archive listing only supports .tar, .tar.gz, .tgz, and .zip archives");
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    archive_entries_for_object(
        library_object_in_context(data_dir, context, &target.uri)?,
        &target.uri,
        &name,
        bytes,
        most,
    )
}

/// The entry number is the zero-based position in the listing. Older callers
/// that supply only a path still get the first matching file.
#[derive(Clone, Copy)]
struct ArchiveMember<'a> {
    path: &'a str,
    number: Option<usize>,
}

impl<'a> From<&'a str> for ArchiveMember<'a> {
    fn from(path: &'a str) -> Self {
        Self { path, number: None }
    }
}

fn archive_preview_entry(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    entry: ArchiveMember<'_>,
) -> anyhow::Result<Value> {
    if object_kind(data_dir, target)? != Some(NameKind::File) {
        bail!("library archive preview target must be a file");
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library archives cannot be previewed");
    }
    let name = library_archive_name(target, "preview")?;
    if !is_extractable_archive_name(&name) {
        bail!("library archive preview only supports .tar, .tar.gz, .tgz, and .zip archives");
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    archive_preview_entry_for_object(
        data_dir,
        library_object_in_context(data_dir, context, &target.uri)?,
        &target.uri,
        &name,
        bytes,
        entry,
    )
}

fn archive_entries_for_object(
    object: LibraryObject,
    uri: &str,
    archive_name: &str,
    bytes: Vec<u8>,
    most: Option<usize>,
) -> anyhow::Result<Value> {
    let most = most.unwrap_or(MAX_ARCHIVE_LIST_ENTRIES);
    let most = most.min(MAX_ARCHIVE_EXTRACT_ENTRIES);
    if !is_extractable_archive_name(archive_name) {
        bail!("library archive listing only supports .tar, .tar.gz, .tgz, and .zip archives");
    }
    let lower_name = archive_name.to_ascii_lowercase();
    let note = older_zip_names_note(archive_name, &bytes);
    let (entries, truncated_reason) = if lower_name.ends_with(".zip") {
        list_zip_archive_entries(bytes, most)?
    } else {
        list_tar_archive_entries(archive_name, bytes, most)?
    };
    let returned_entries = entries.len();
    Ok(json!({
        "schema": LIBRARY_ARCHIVE_ENTRIES_SCHEMA,
        "object": object,
        "uri": uri,
        "family": archive_family_for_name(archive_name).unwrap_or("archive"),
        "entries": entries,
        "note": note,
        "limits": {
            "max_entries": most,
            "returned_entries": returned_entries,
            "truncated": truncated_reason.is_some(),
            "truncated_reason": truncated_reason,
        },
    }))
}

fn archive_preview_entry_for_object<'a>(
    data_dir: &Path,
    object: LibraryObject,
    uri: &str,
    archive_name: &str,
    bytes: Vec<u8>,
    entry: impl Into<ArchiveMember<'a>>,
) -> anyhow::Result<Value> {
    if !is_extractable_archive_name(archive_name) {
        bail!("library archive preview only supports .tar, .tar.gz, .tgz, and .zip archives");
    }
    let entry = entry.into();
    let normalized = normalized_archive_entry_path(entry.path)?;
    let selected = ArchiveMember {
        path: &normalized,
        number: entry.number,
    };
    let preview = if archive_name.to_ascii_lowercase().ends_with(".zip") {
        preview_zip_archive_entry(bytes, selected)?
    } else {
        preview_tar_archive_entry(archive_name, bytes, selected)?
    };
    let mime = mime_for_name(&normalized);
    let text = if is_archive_preview_text_mime(mime) {
        Some(String::from_utf8_lossy(&preview.bytes).to_string())
    } else {
        None
    };
    let entry_name =
        crate::auth::printable_text(normalized.rsplit('/').next().unwrap_or(normalized.as_str()));
    let viewers = viewer_options_for_name(data_dir, &normalized);
    Ok(json!({
        "schema": LIBRARY_ARCHIVE_PREVIEW_ENTRY_SCHEMA,
        "object": object,
        "uri": uri,
        "family": archive_family_for_name(archive_name).unwrap_or("archive"),
        "entry": {
            "display_path": crate::auth::printable_text(&normalized),
            "path": normalized,
            "name": entry_name,
            "kind": "file",
            "size": preview.size,
            "compressed_size": preview.compressed_size,
            "modified_at": preview.modified_at,
            "mime": mime,
            "safety": {
                "status": "safe",
                "reason": Value::Null,
            },
            "viewers": viewers,
        },
        "preview": {
            "encoding": "base64",
            "data": base64::engine::general_purpose::STANDARD.encode(&preview.bytes),
            "text": text,
            "truncated": preview.truncated,
            "max_bytes": MAX_ARCHIVE_PREVIEW_BYTES,
            "mode": "provider_bounded_safe_entry_preview",
        },
    }))
}

struct ArchiveEntryPreview {
    bytes: Vec<u8>,
    size: Option<u64>,
    compressed_size: Option<u64>,
    modified_at: Option<u64>,
    truncated: bool,
}

fn preview_zip_archive_entry<'a>(
    bytes: Vec<u8>,
    selected: impl Into<ArchiveMember<'a>>,
) -> anyhow::Result<ArchiveEntryPreview> {
    let selected = selected.into();
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|err| anyhow!("invalid ZIP archive: {err}"))?;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
        let raw_name = file
            .name()
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?
            .into_owned();
        let Ok(normalized) = normalized_archive_entry_path(&raw_name) else {
            continue;
        };
        if normalized != selected.path || selected.number.is_some_and(|number| number != index) {
            continue;
        }
        if file.is_dir() || !file.is_file() {
            bail!("library archive preview only supports safe file entries");
        }
        let declared_size = file.size();
        let mut preview_bytes = Vec::new();
        file.by_ref()
            .take(MAX_ARCHIVE_PREVIEW_BYTES as u64 + 1)
            .read_to_end(&mut preview_bytes)?;
        let truncated = preview_bytes.len() > MAX_ARCHIVE_PREVIEW_BYTES
            || declared_size > MAX_ARCHIVE_PREVIEW_BYTES as u64;
        preview_bytes.truncate(MAX_ARCHIVE_PREVIEW_BYTES);
        return Ok(ArchiveEntryPreview {
            bytes: preview_bytes,
            size: Some(declared_size),
            compressed_size: Some(file.compressed_size()),
            modified_at: None,
            truncated,
        });
    }
    bail!("library archive preview entry not found");
}

fn preview_tar_archive_entry<'a>(
    name: &str,
    bytes: Vec<u8>,
    selected: impl Into<ArchiveMember<'a>>,
) -> anyhow::Result<ArchiveEntryPreview> {
    let selected = selected.into();
    let (mut archive, input) = bounded_tar_archive(name, &bytes);
    let archive_name = crate::auth::printable_text(name);
    let mut expansion = ArchiveExpansion::new(&archive_name);
    for (index, entry) in archive.entries()?.enumerate() {
        let mut entry = input.entry(&archive_name, entry)?;
        let Ok(normalized) =
            tar_entry_name(&entry).and_then(|name| normalized_archive_entry_path(&name))
        else {
            expansion.pass_over(entry.size())?;
            continue;
        };
        if normalized != selected.path || selected.number.is_some_and(|number| number != index) {
            expansion.pass_over(entry.size())?;
            continue;
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() || !entry_type.is_file() {
            bail!("library archive preview only supports safe file entries");
        }
        let declared_size = entry.header().size().ok();
        let modified_at = entry.header().mtime().ok();
        let mut preview_bytes = Vec::new();
        entry
            .by_ref()
            .take(MAX_ARCHIVE_PREVIEW_BYTES as u64 + 1)
            .read_to_end(&mut preview_bytes)?;
        let truncated = preview_bytes.len() > MAX_ARCHIVE_PREVIEW_BYTES
            || declared_size.is_some_and(|size| size > MAX_ARCHIVE_PREVIEW_BYTES as u64);
        preview_bytes.truncate(MAX_ARCHIVE_PREVIEW_BYTES);
        return Ok(ArchiveEntryPreview {
            bytes: preview_bytes,
            size: declared_size,
            compressed_size: None,
            modified_at,
            truncated,
        });
    }
    bail!("library archive preview entry not found");
}

fn is_archive_preview_text_mime(mime: &str) -> bool {
    mime == "text/plain" || mime == "application/json" || mime == "text/html"
}

fn library_archive_name(target: &LibraryTarget, action: &str) -> anyhow::Result<String> {
    target
        .uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("library archive {action} target has no name"))
}

fn check_object_revision(object: &LibraryObject, if_revision: Option<&str>) -> anyhow::Result<()> {
    if let Some(expected) = if_revision {
        if expected != object.revision {
            bail!("library object revision mismatch");
        }
    }
    Ok(())
}

fn webspace_archive_object(mut object: LibraryObject) -> LibraryObject {
    if let Some(metadata) = object.metadata.as_mut() {
        redact_resolver_private_fields(metadata);
        if let Some(map) = metadata.as_object_mut() {
            map.insert("resolver_target_redacted".to_string(), Value::Bool(true));
        }
    }
    object
}

fn redact_resolver_private_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("target_uri");
            map.remove("provider_credentials");
            map.remove("endpoint_credentials");
            map.remove("credentials");
            for child in map.values_mut() {
                redact_resolver_private_fields(child);
            }
        }
        Value::Array(values) => {
            for child in values {
                redact_resolver_private_fields(child);
            }
        }
        _ => {}
    }
}

fn redacted_resolver_private_value(mut value: Value) -> Value {
    redact_resolver_private_fields(&mut value);
    value
}

fn list_tar_archive_entries(
    name: &str,
    bytes: Vec<u8>,
    most: usize,
) -> anyhow::Result<(Vec<Value>, Option<&'static str>)> {
    let (mut archive, input) = bounded_tar_archive(name, &bytes);
    let archive_name = crate::auth::printable_text(name);
    let mut entries = Vec::new();
    let mut truncated = None;
    // Listing expands every entry it passes over; past the limit the list
    // stops, as it does past `most` entries (#449).
    let mut expansion = ArchiveExpansion::new(&archive_name);
    let mut names = 0;
    for (index, entry) in archive.entries()?.enumerate() {
        if entries.len() >= most {
            truncated = Some(if most == MAX_ARCHIVE_EXTRACT_ENTRIES {
                "entry_limit"
            } else {
                "list_limit"
            });
            break;
        }
        let entry = input.entry(&archive_name, entry)?;
        names += entry.path_bytes().len();
        if expansion.pass_over(entry.size()).is_err() {
            truncated = Some("expanded_limit");
            break;
        }
        if names > MAX_ARCHIVE_LIST_NAME_BYTES {
            truncated = Some("name_limit");
            break;
        }
        let entry_type = entry.header().entry_type();
        let size = entry.header().size().ok();
        let modified_at = entry.header().mtime().ok();
        let display_path =
            archive_entry_display_name(&String::from_utf8_lossy(&entry.path_bytes()), index);
        let normalized =
            match tar_entry_name(&entry).and_then(|name| normalized_archive_entry_path(&name)) {
                Ok(path) => path,
                Err(err) => {
                    entries.push(blocked_archive_entry_listing(
                        index,
                        display_path,
                        size,
                        None,
                        modified_at,
                        err.to_string(),
                    ));
                    continue;
                }
            };
        let kind = if entry_type.is_dir() {
            "directory"
        } else if entry_type.is_file() {
            "file"
        } else {
            entries.push(blocked_archive_entry_listing(
                index,
                normalized,
                size,
                None,
                modified_at,
                "library archive listing rejects non-file archive entries".to_string(),
            ));
            continue;
        };
        entries.push(safe_archive_entry_listing(
            index,
            normalized,
            kind,
            size,
            None,
            modified_at,
        ));
    }
    Ok((entries, truncated))
}

fn list_zip_archive_entries(
    bytes: Vec<u8>,
    most: usize,
) -> anyhow::Result<(Vec<Value>, Option<&'static str>)> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|err| anyhow!("invalid ZIP archive: {err}"))?;
    let mut entries = Vec::new();
    let mut truncated = if archive.len() > MAX_ARCHIVE_EXTRACT_ENTRIES {
        Some("entry_limit")
    } else {
        (archive.len() > most).then_some("list_limit")
    };
    let mut names = 0;
    for index in 0..archive.len().min(most) {
        let file = archive
            .by_index(index)
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
        let raw_name = file
            .name()
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?
            .into_owned();
        names += raw_name.len();
        if names > MAX_ARCHIVE_LIST_NAME_BYTES {
            truncated.get_or_insert("name_limit");
            break;
        }
        let normalized = match normalized_archive_entry_path(&raw_name) {
            Ok(path) => path,
            Err(err) => {
                entries.push(blocked_archive_entry_listing(
                    index,
                    archive_entry_display_name(&raw_name, index),
                    Some(file.size()),
                    Some(file.compressed_size()),
                    None,
                    zip_name_refusal(file.name_raw(), err).to_string(),
                ));
                continue;
            }
        };
        let kind = if file.is_dir() {
            "directory"
        } else if file.is_file() {
            "file"
        } else {
            entries.push(blocked_archive_entry_listing(
                index,
                normalized,
                Some(file.size()),
                Some(file.compressed_size()),
                None,
                "library archive listing rejects non-file archive entries".to_string(),
            ));
            continue;
        };
        entries.push(safe_archive_entry_listing(
            index,
            normalized,
            kind,
            Some(file.size()),
            Some(file.compressed_size()),
            None,
        ));
    }
    Ok((entries, truncated))
}

const UNSAFE_ARCHIVE_ENTRY_PATH: &str = "library archive entry path must be relative and safe";

const OLDER_ZIP_NAMES: &str = say!("server.this_zip_writes_its_names_in_an_older_way");
const OLDER_ZIP_NAMES_NOTE: &str = say!("server.this_zip_writes_its_names_in_an_older_way_so");

/// An older ZIP program writes names in the letters of its own country and does
/// not say which. The ZIP library reads them as the letters of the first PCs,
/// where half of a Japanese or Chinese letter can look like a `\`.
fn zip_name_refusal(raw_name: &[u8], refused: anyhow::Error) -> anyhow::Error {
    match std::str::from_utf8(raw_name) {
        Ok(_) => refused,
        Err(_) => anyhow!(OLDER_ZIP_NAMES),
    }
}

fn older_zip_names_note(archive_name: &str, bytes: &[u8]) -> Option<&'static str> {
    if !archive_name.to_ascii_lowercase().ends_with(".zip") {
        return None;
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).ok()?;
    let older = |file: zip::read::ZipFile<'_, _>| std::str::from_utf8(file.name_raw()).is_err();
    (0..archive.len())
        .any(|index| archive.by_index_raw(index).is_ok_and(older))
        .then_some(OLDER_ZIP_NAMES_NOTE)
}

/// The one rule for an archive entry name. Every Library archive reader
/// passes each entry name through it: list, preview, selected extract and
/// whole-archive extract, for ZIP and for tar. The entry names a person asks
/// to preview or to extract go through it too. The rule is the same on every
/// platform. It refuses a name that holds a NUL byte or a `\`, starts with
/// `/` (this includes `//server/share`), starts with a drive letter (`C:/x`,
/// `C:x`), or has a `..` part. `\` is refused everywhere, so `C:\x`,
/// `\\server\share\x` and `..\x` are refused as well. It returns the
/// path with `/` separators and no empty or `.` parts; an empty path is the
/// archive root (for example `./`).
///
/// It is not `Path::components()`: on Linux and macOS that reads `C:/x` as a
/// folder `C:` and `\` as an ordinary character. It is not zip 9
/// `enclosed_name` either: that strips a root or drive prefix and folds `..`,
/// so a hostile entry would be written under another name.
fn archive_entry_path(name: &str) -> anyhow::Result<String> {
    let bytes = name.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if name.starts_with('/') || drive || name.contains(['\\', '\0']) {
        bail!(UNSAFE_ARCHIVE_ENTRY_PATH);
    }
    let mut parts = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => bail!(UNSAFE_ARCHIVE_ENTRY_PATH),
            part => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// `archive_entry_path` for a reader that names one entry (list, preview,
/// selected extract): the archive root is not an entry, and neither is a name
/// that `child_uri` would change, because that is the name of another file.
fn normalized_archive_entry_path(name: &str) -> anyhow::Result<String> {
    let path = archive_entry_path(name)?;
    if path
        .split('/')
        .any(|part| clean_object_name(part).ok() != Some(part))
    {
        bail!("library archive entry must have a name that Library keeps as it is");
    }
    Ok(path)
}

/// A tar entry name as text (GNU long names and PAX `path` included), before
/// `archive_entry_path`. The raw bytes are read, so the result is the same
/// on every platform.
fn tar_entry_name<R: std::io::Read>(entry: &tar::Entry<'_, R>) -> anyhow::Result<String> {
    String::from_utf8(entry.path_bytes().into_owned())
        .map_err(|_| anyhow!("library archive entry path must be UTF-8"))
}

/// An archive entry name as shown: on one line and in order (#432), so a
/// control, format or bidi character cannot forge a line or reverse a name.
fn archive_entry_display_name(name: &str, index: usize) -> String {
    if name.trim().is_empty() {
        format!("entry-{index}")
    } else {
        crate::auth::printable_text(name)
    }
}

struct ArchiveEntryListing {
    index: usize,
    path: String,
    kind: &'static str,
    size: Option<u64>,
    compressed_size: Option<u64>,
    modified_at: Option<u64>,
    safety_status: &'static str,
    safety_reason: Option<String>,
}

fn safe_archive_entry_listing(
    index: usize,
    path: String,
    kind: &'static str,
    size: Option<u64>,
    compressed_size: Option<u64>,
    modified_at: Option<u64>,
) -> Value {
    archive_entry_listing(ArchiveEntryListing {
        index,
        path,
        kind,
        size,
        compressed_size,
        modified_at,
        safety_status: "safe",
        safety_reason: None,
    })
}

fn blocked_archive_entry_listing(
    index: usize,
    path: String,
    size: Option<u64>,
    compressed_size: Option<u64>,
    modified_at: Option<u64>,
    safety_reason: String,
) -> Value {
    archive_entry_listing(ArchiveEntryListing {
        index,
        path,
        kind: "blocked",
        size,
        compressed_size,
        modified_at,
        safety_status: "blocked",
        safety_reason: Some(safety_reason),
    })
}

/// `path` is the entry's key, sent back to preview or extract it; the person
/// sees `display_path` and `name`, escaped by `printable_text` (#432).
fn archive_entry_listing(entry: ArchiveEntryListing) -> Value {
    let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
    json!({
        "id": format!("entry:{}", entry.index),
        "display_path": crate::auth::printable_text(&entry.path),
        "name": crate::auth::printable_text(name),
        "path": entry.path,
        "kind": entry.kind,
        "size": entry.size,
        "compressed_size": entry.compressed_size,
        "modified_at": entry.modified_at,
        "safety": {
            "status": entry.safety_status,
            "reason": entry.safety_reason,
        },
    })
}

mod extract;
#[cfg(test)]
pub(crate) use extract::check_zip_step;
use extract::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveEntryKind {
    File,
    Folder,
    Other,
}

/// What one archive expands to while a reader passes over it (#449): each
/// file kept is at most `MAX_ARCHIVE_ENTRY_BYTES`, and every entry passed
/// over or kept adds up to at most `MAX_ARCHIVE_EXPANDED_BYTES`. Sizes are
/// checked as the archive declares them, before any byte is read, and again
/// as bytes arrive, so a size that lies cannot allocate more.
struct ArchiveExpansion<'a> {
    /// Printable, for refusals.
    archive: &'a str,
    bytes: u64,
    /// Bytes the kept files may still add up to, when the caller holds
    /// every kept file in memory (Spaces write-back).
    keep_left: Option<u64>,
}

impl<'a> ArchiveExpansion<'a> {
    fn new(archive: &'a str) -> Self {
        Self {
            archive,
            bytes: 0,
            keep_left: None,
        }
    }

    /// Kept files add up to at most `budget`; it is enforced while reading.
    fn with_keep_budget(archive: &'a str, budget: u64) -> Self {
        Self {
            keep_left: Some(budget),
            ..Self::new(archive)
        }
    }

    /// Bytes the reader expands to pass over an entry it does not keep.
    fn pass_over(&mut self, size: u64) -> anyhow::Result<()> {
        self.bytes = self.bytes.saturating_add(size);
        if self.bytes > MAX_ARCHIVE_EXPANDED_BYTES {
            return Err(archive_too_large(self.archive));
        }
        Ok(())
    }

    /// A file entry to be kept, by its declared size. `entry` is printable.
    fn admit(&mut self, entry: &str, declared: u64) -> anyhow::Result<()> {
        if declared > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(self.entry_too_large(entry));
        }
        if self.keep_left.is_some_and(|left| declared > left) {
            return Err(self.kept_too_large());
        }
        self.pass_over(declared)
    }

    /// Reads a kept file entry: admitted by its declared size first, then
    /// read at most one byte past the entry limit or the remaining keep
    /// budget, whichever is smaller.
    fn read(
        &mut self,
        entry: &str,
        declared: u64,
        reader: &mut impl std::io::Read,
    ) -> anyhow::Result<Vec<u8>> {
        self.admit(entry, declared)?;
        let limit = MAX_ARCHIVE_ENTRY_BYTES.min(self.keep_left.unwrap_or(u64::MAX));
        let mut bytes = Vec::new();
        reader.take(limit + 1).read_to_end(&mut bytes)?;
        let actual = bytes.len() as u64;
        if actual > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(self.entry_too_large(entry));
        }
        if let Some(left) = self.keep_left {
            if actual > left {
                return Err(self.kept_too_large());
            }
            self.keep_left = Some(left - actual);
        }
        self.pass_over(actual.saturating_sub(declared))?;
        Ok(bytes)
    }

    fn entry_too_large(&self, entry: &str) -> anyhow::Error {
        anyhow!(
            say!("server.entry_in_archive_would_be_more_than_max"),
            entry = entry,
            archive = self.archive,
            max_archive_entry_bytes = MAX_ARCHIVE_ENTRY_BYTES / (1024 * 1024)
        )
    }

    fn kept_too_large(&self) -> anyhow::Error {
        anyhow!(
            say!("server.the_files_selected_in_archive_are_more_than"),
            archive = self.archive,
            max_archive_spaces_write_back_bytes =
                MAX_ARCHIVE_SPACES_WRITE_BACK_BYTES / (1024 * 1024)
        )
    }
}

/// `archive` is printable.
fn archive_too_large(archive: &str) -> anyhow::Error {
    anyhow!(
        say!("server.archive_would_be_more_than_max_archive"),
        archive = archive,
        max_archive_expanded_bytes = MAX_ARCHIVE_EXPANDED_BYTES / (1024 * 1024)
    )
}

/// Header bytes a tar reader may expand between two entries: the next
/// entry's header block with its GNU long name, long link and PAX records.
/// The tar crate reads those records whole into memory before it yields the
/// entry, so the decompressed input itself is bounded (#449).
const MAX_TAR_ENTRY_HEADER_BYTES: u64 = 1024 * 1024;
/// Header bytes a tar reader may expand in one archive, on top of
/// `MAX_ARCHIVE_EXPANDED_BYTES` of entry contents.
const MAX_TAR_HEADER_BYTES: u64 = 64 * 1024 * 1024;

/// A tar archive over input that stops at its limits.
fn bounded_tar_archive<'a>(
    name: &str,
    bytes: &'a [u8],
) -> (
    tar::Archive<BoundedTarInput<'a>>,
    std::rc::Rc<TarInputBudget>,
) {
    let inner: Box<dyn std::io::Read + 'a> = if name.to_ascii_lowercase().ends_with(".tar") {
        Box::new(Cursor::new(bytes))
    } else {
        Box::new(GzDecoder::new(Cursor::new(bytes)))
    };
    let budget = std::rc::Rc::new(TarInputBudget {
        entry_left: std::cell::Cell::new(MAX_TAR_ENTRY_HEADER_BYTES),
        total_left: std::cell::Cell::new(MAX_ARCHIVE_EXPANDED_BYTES + MAX_TAR_HEADER_BYTES),
        reached: std::cell::Cell::new(None),
    });
    let input = BoundedTarInput {
        inner,
        budget: budget.clone(),
    };
    (tar::Archive::new(input), budget)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TarInputLimit {
    Header,
    Archive,
}

/// What a tar reader may still expand: until the next entry (its body,
/// padded to whole blocks, and the next header), and in all.
struct TarInputBudget {
    entry_left: std::cell::Cell<u64>,
    total_left: std::cell::Cell<u64>,
    reached: std::cell::Cell<Option<TarInputLimit>>,
}

impl TarInputBudget {
    /// An entry from the archive's iterator. A yielded entry opens the
    /// budget for its body and the next header; an error at a limit is
    /// replaced by the named refusal. A sparse entry, GNU (`S`) or PAX
    /// (`GNU.sparse.*` attributes), is refused: its size is not the bytes the
    /// archive stores, and this reader does not rebuild its contents.
    /// `archive` is printable.
    fn entry<'e, T>(
        &self,
        archive: &str,
        entry: std::io::Result<tar::Entry<'e, T>>,
    ) -> anyhow::Result<tar::Entry<'e, T>>
    where
        T: std::io::Read,
    {
        match entry {
            Ok(mut entry) => {
                // Inspecting a global PAX entry reads its body here, so
                // those bytes are charged to the allowance set below.
                let before = self.total_left.get();
                let sparse = is_sparse_tar_entry(&mut entry)
                    .map_err(|err| self.limit_error(archive).unwrap_or(err))?;
                if sparse {
                    bail!(
                        say!("server.archive_holds_a_sparse_file_entry_library"),
                        archive = archive
                    );
                }
                let inspected = before - self.total_left.get();
                self.entry_left.set(
                    entry
                        .size()
                        .div_ceil(512)
                        .saturating_mul(512)
                        .saturating_add(MAX_TAR_ENTRY_HEADER_BYTES)
                        .saturating_sub(inspected),
                );
                Ok(entry)
            }
            Err(err) => Err(self.limit_error(archive).unwrap_or_else(|| err.into())),
        }
    }

    /// The named refusal when a read stopped at a limit. `archive` is
    /// printable.
    fn limit_error(&self, archive: &str) -> Option<anyhow::Error> {
        Some(match self.reached.get()? {
            TarInputLimit::Archive => archive_too_large(archive),
            TarInputLimit::Header => anyhow!(
                say!("server.archive_holds_an_entry_name_or_header_of_more"),
                archive = archive,
                max_tar_entry_header_bytes = MAX_TAR_ENTRY_HEADER_BYTES / (1024 * 1024)
            ),
        })
    }
}

fn is_sparse_tar_entry<T: std::io::Read>(entry: &mut tar::Entry<'_, T>) -> anyhow::Result<bool> {
    if entry.header().entry_type().is_gnu_sparse() {
        return Ok(true);
    }
    let Some(extensions) = entry.pax_extensions()? else {
        return Ok(false);
    };
    for extension in extensions {
        if extension?.key_bytes().starts_with(b"GNU.sparse.") {
            return Ok(true);
        }
    }
    Ok(false)
}

struct BoundedTarInput<'a> {
    inner: Box<dyn std::io::Read + 'a>,
    budget: std::rc::Rc<TarInputBudget>,
}

impl std::io::Read for BoundedTarInput<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let entry_left = self.budget.entry_left.get();
        let total_left = self.budget.total_left.get();
        let left = entry_left.min(total_left);
        if left == 0 && !buf.is_empty() {
            self.budget.reached.set(Some(if total_left == 0 {
                TarInputLimit::Archive
            } else {
                TarInputLimit::Header
            }));
            return Err(std::io::Error::other("archive expansion limit reached"));
        }
        let max = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..max])?;
        self.budget.entry_left.set(entry_left - read as u64);
        self.budget.total_left.set(total_left - read as u64);
        Ok(read)
    }
}

fn archive_entry_uri(destination_uri: &str, path: &Path) -> anyhow::Result<String> {
    let mut uri = destination_uri.trim_end_matches('/').to_string();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                let name = name
                    .to_str()
                    .ok_or_else(|| anyhow!("library archive entry path must be UTF-8"))?;
                // A Mac writes "ä" in an archive as an "a" and a mark.
                uri = child_uri(&uri, &crate::letter_forms::composed(name))?;
            }
            _ => bail!("library archive entry path must be relative and safe"),
        }
    }
    Ok(uri)
}

fn is_extractable_archive_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".tar")
        || name.ends_with(".tar.gz")
        || name.ends_with(".tgz")
        || name.ends_with(".zip")
}

fn archive_family_for_name(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some("tar.gz")
    } else if name.ends_with(".tar") {
        Some("tar")
    } else if name.ends_with(".zip") {
        Some("zip")
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        Some("tar.xz")
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") {
        Some("tar.bz2")
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        Some("tar.zst")
    } else if name.ends_with(".rar") {
        Some("rar")
    } else if name.ends_with(".7z") {
        Some("7z")
    } else if name.ends_with(".xz") {
        Some("xz")
    } else if name.ends_with(".bz2") {
        Some("bz2")
    } else if name.ends_with(".zst") {
        Some("zst")
    } else if name.ends_with(".lz4") {
        Some("lz4")
    } else if name.ends_with(".gz") {
        Some("gzip")
    } else {
        None
    }
}

fn archive_support_for_name(name: &str) -> Option<Value> {
    let family = archive_family_for_name(name)?;
    let extractable = is_extractable_archive_name(name);
    Some(json!({
        "schema": "elastos.library.archive-support/v1",
        "family": family,
        "status": if extractable {
            "extractable"
        } else {
            "policy_gated_unsupported_archive_family"
        },
        "implemented": {
            "download_formats": ["zip", "tar.gz"],
            "compress_to_library": ["zip"],
            "extract_formats": ["zip", "tar", "tar.gz", "tgz"],
            "safety": "relative UTF-8 file paths only; non-file archive entries are rejected"
        },
        "policy_gate": if extractable {
            Value::Null
        } else {
            json!({
                "required": true,
                "reason": "generic archive support needs dependency and release-policy review before enabling",
                "blocked_formats": ["7z", "rar", "tar.xz", "tar.bz2", "tar.zst", "xz", "bz2", "zst", "lz4", "gzip"]
            })
        }
    }))
}

fn archive_extract_folder_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let stem = if lower.ends_with(".tar.gz") {
        &name[..name.len().saturating_sub(".tar.gz".len())]
    } else if lower.ends_with(".tgz") {
        &name[..name.len().saturating_sub(".tgz".len())]
    } else if lower.ends_with(".tar") {
        &name[..name.len().saturating_sub(".tar".len())]
    } else if lower.ends_with(".zip") {
        &name[..name.len().saturating_sub(".zip".len())]
    } else {
        name
    };
    let stem = stem.trim().trim_matches('.');
    if stem.is_empty() {
        "Extracted Archive".to_string()
    } else {
        stem.to_string()
    }
}

fn append_library_archive_entry(
    builder: &mut tar::Builder<GzEncoder<Vec<u8>>>,
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    archive_path: &Path,
) -> anyhow::Result<()> {
    let metadata = object_metadata(data_dir, &target.path)?;
    if metadata.is_dir() {
        builder.append_dir(archive_path, &target.path)?;
        for name in packed_entries(data_dir, target)? {
            let child_uri = format!("{}/{}", target.uri, name);
            let child_target = library_target_from_root(data_dir, context.root(), &child_uri)?;
            let child_archive_path = archive_path.join(archived_name(&name));
            append_library_archive_entry(
                builder,
                data_dir,
                context,
                &child_target,
                &child_archive_path,
            )?;
        }
        return Ok(());
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    if let Some(modified) = system_time_secs(metadata.modified().ok()) {
        header.set_mtime(modified);
    }
    header.set_cksum();
    let mut data = bytes.as_slice();
    builder.append_data(&mut header, archive_path, &mut data)?;
    Ok(())
}

fn append_library_zip_entry(
    writer: &mut ZipWriter<Cursor<Vec<u8>>>,
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    archive_path: &Path,
) -> anyhow::Result<()> {
    let metadata = object_metadata(data_dir, &target.path)?;
    if metadata.is_dir() {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.add_directory(zip_archive_entry_name(archive_path, true)?, options)?;
        for name in packed_entries(data_dir, target)? {
            let child_uri = format!("{}/{}", target.uri, name);
            let child_target = library_target_from_root(data_dir, context.root(), &child_uri)?;
            let child_archive_path = archive_path.join(archived_name(&name));
            append_library_zip_entry(
                writer,
                data_dir,
                context,
                &child_target,
                &child_archive_path,
            )?;
        }
        return Ok(());
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    let options = zip_file_options_for_entry(archive_path, bytes.len());
    writer.start_file(zip_archive_entry_name(archive_path, false)?, options)?;
    writer.write_all(&bytes)?;
    Ok(())
}

fn zip_file_options_for_entry(path: &Path, size: usize) -> zip::write::SimpleFileOptions {
    let method = if should_store_zip_entry(path, size) {
        zip::CompressionMethod::Stored
    } else {
        zip::CompressionMethod::Deflated
    };
    zip::write::SimpleFileOptions::default().compression_method(method)
}

fn should_store_zip_entry(path: &Path, size: usize) -> bool {
    if size < 1024 {
        return true;
    }
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "zip"
            | "gz"
            | "tgz"
            | "7z"
            | "rar"
            | "xz"
            | "bz2"
            | "zst"
            | "lz4"
            | "mp4"
            | "mov"
            | "mkv"
            | "webm"
            | "mp3"
            | "aac"
            | "ogg"
            | "flac"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "avif"
            | "pdf"
    )
}

fn zip_archive_entry_name(path: &Path, directory: bool) -> anyhow::Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let name = name
                    .to_str()
                    .ok_or_else(|| anyhow!("library ZIP archive entry path must be UTF-8"))?;
                if !name.is_empty() {
                    parts.push(name);
                }
            }
            Component::CurDir => {}
            _ => bail!("library ZIP archive entry path must be relative and safe"),
        }
    }
    let mut name = parts.join("/");
    if name.is_empty() {
        bail!("library ZIP archive entry path must not be empty");
    }
    if directory && !name.ends_with('/') {
        name.push('/');
    }
    Ok(name)
}

/// A name inside an archive. Dots at its ends are part of it: `.env` is not `env`.
fn archived_name(name: &str) -> String {
    name.chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '\0' => '_',
            _ => ch,
        })
        .collect()
}

/// The name of an archive itself.
fn safe_archive_name(name: &str) -> String {
    let sanitized = archived_name(name);
    let sanitized = sanitized.trim().trim_matches('.');
    if sanitized.is_empty() {
        "Library".to_string()
    } else {
        sanitized.to_string()
    }
}

fn is_runtime_private_uri(localhost_root: &str, uri: &str) -> bool {
    uri == format!("{localhost_root}/.AppData")
        || uri
            .strip_prefix(&format!("{localhost_root}/.AppData/"))
            .is_some()
        || is_trash_uri(localhost_root, uri)
}

pub(crate) fn principal_root_protected_object_inventory(
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    [
        "Desktop",
        "Documents",
        "Pictures",
        "Videos",
        "Music",
        "Downloads",
        "Public",
        ".Trash",
        ".AppData/LocalHost/.Runtime/Library",
    ]
    .into_iter()
    .map(|relative| {
        crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(format!(
            "{localhost_root}/{relative}"
        ))
    })
    .collect()
}

fn record_is_published(record: &LibraryPublishRecord) -> bool {
    record.unpublished_at.is_none()
        && record
            .availability
            .get("status")
            .and_then(Value::as_str)
            .map(|status| status != "local_unpinned")
            .unwrap_or(true)
}

fn default_publish_content_security() -> Value {
    json!({
        "schema": "elastos.library.published-content-security/v1",
        "source_storage": "unknown",
        "published_payload": "plain_content",
        "key_release_required": false,
        "status": "plain_published_content",
        "protected_content": "runtime_custody_publish_only",
    })
}

fn default_share_key_release() -> Value {
    json!({
        "schema": "elastos.library.key-release/v1",
        "required": false,
        "status": "not_required_for_plain_published_content",
        "protected_content": "runtime_custody_publish_only",
        "next": say!("server.library_share_carries_plain_published_content")
    })
}

/// Reports how far this object's publish has got, without disturbing it.
///
/// The publish itself is one long blocking request, so this is the only way
/// the page can learn which stage it is in while that request is still open.
/// It reads the mint journal and nothing else: no provider call, no wallet
/// authority, no write. An object that was never protected simply has no
/// progress to report, which is not an error.
fn library_publish_progress(
    data_dir: &Path,
    principal_id: &str,
    uri: &str,
) -> anyhow::Result<Value> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let target = library_target_in_context(data_dir, &context, uri)?;
    let source_storage = published_source_storage(data_dir, &context)?.to_string();
    let progress = crate::protected_content_runtime::runtime_custody_publish_progress(
        data_dir,
        principal_id,
        &target.uri,
        &source_storage,
    )?;
    Ok(json!({
        "uri": target.uri,
        "progress": progress,
    }))
}

/// The admitted store says whether the root is protected; Library never
/// reads the protection record itself.
fn published_source_storage(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<&'static str> {
    if context.protection_key_id(data_dir)?.is_some() {
        Ok("protected_principal_root")
    } else {
        Ok("plain_localhost_root")
    }
}

fn record_is_runtime_custody(record: &LibraryPublishRecord) -> bool {
    record
        .content_security
        .get("published_payload")
        .and_then(Value::as_str)
        == Some(RUNTIME_CUSTODY_PUBLISHED_PAYLOAD)
}

/// The Library folder a freshly minted protected item is filed under, so it
/// lands where the shelf for its kind already is: images in Pictures, video in
/// Videos, audio in Music, and everything else -- PDF, text, EPUB, 3D, source
/// -- in Documents.
///
/// Placement keys off the ORIGINAL asset mime, never off the on-disk name: the
/// item written is a `.ddrm` capsule whose own extension says nothing about
/// what it protects. Every folder named here must also be a `library_roots`
/// entry, or the item lands somewhere the sidebar cannot reach.
/// A capsule is a JSON document; its `.ddrm` suffix names the kind of item it
/// is, not a media type the Library can render on its own.
const RUNTIME_CUSTODY_CAPSULE_MIME: &str = "application/json";
/// How many names a capsule tries before giving up, so a collision suffixes
/// rather than overwrites and a pathological loop still terminates.
const RUNTIME_CUSTODY_CAPSULE_NAME_ATTEMPTS: usize = 64;
/// A capsule is a small JSON document. Anything larger is not one, and is not
/// read into memory to find out.
const RUNTIME_CUSTODY_CAPSULE_MAX_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn library_folder_for_mime(mime: &str) -> &'static str {
    let mime = mime.trim().to_ascii_lowercase();
    if mime.starts_with("image/") {
        "Pictures"
    } else if mime.starts_with("video/") {
        "Videos"
    } else if mime.starts_with("audio/") {
        "Music"
    } else {
        "Documents"
    }
}

/// The Library name for a minted capsule: the source object's name with its
/// original extension dropped, since the capsule carries the real MIME in its
/// record and its own `.ddrm` suffix is what names the kind of file it is.
fn runtime_custody_capsule_base_name(display_name: &str) -> String {
    // `file_stem` drops the source extension and, on anything that still looks
    // like a path, keeps only the final segment -- so a name can never walk out
    // of the folder the capsule is being filed into.
    let stem = Path::new(display_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let cleaned = stem
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':') {
                '-'
            } else {
                ch
            }
        })
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned.chars().all(|ch| ch == '.') {
        "protected-content".to_string()
    } else {
        cleaned
    }
}

/// Write the minted asset into the Library as a `.ddrm` capsule, filed on the
/// shelf its kind belongs to, and answer the URI it landed at.
///
/// The capsule is the openable item: it carries the mint identity the viewer
/// binds a session to, and it names the encrypted content by CID rather than
/// carrying any of it, so no plaintext and no second copy of the ciphertext
/// comes to rest here. The creator's original file is left exactly where it
/// was -- publishing is not a reason to move or delete someone's file.
///
/// A name already taken is suffixed rather than overwritten, so minting the
/// same source twice produces two items instead of silently replacing one.
/// Write an owned protected item into the Library as a `.ddrm` capsule, filed
/// on the shelf its kind belongs to, and answer the URI it landed at.
///
/// The capsule is the openable item and describes itself: the caller builds the
/// document (see `runtime_custody_capsule_document`), and this places it. Which
/// shelf is decided by what the capsule protects, never by its own `.ddrm`
/// extension, which says nothing about whether it holds a film or a PDF.
///
/// Whatever the item was made from is left alone -- acquiring an asset is not a
/// reason to move or delete someone's file. A name already taken is suffixed
/// rather than overwritten, so owning the same asset twice produces two items
/// instead of silently replacing one.
/// Every shelf a capsule can be filed on, which is every folder
/// `library_folder_for_mime` can answer.
///
/// The trash is deliberately not among them: a capsule the person threw away
/// is not one to resurrect and rewrite in place. Owning that asset again puts
/// a fresh item back on a shelf, which is what throwing it away asked for.
const RUNTIME_CUSTODY_CAPSULE_SHELVES: [&str; 4] = ["Pictures", "Videos", "Music", "Documents"];

/// Where this mint's capsule is already filed, if it is.
///
/// Reads each candidate's own identity rather than guessing from its name: a
/// capsule's file name comes from the source object, so two different assets
/// can share one, and the same asset can be filed under a name that no longer
/// matches anything. The mint id inside the document is what actually says
/// "this is that asset".
fn runtime_custody_capsule_uri_for_mint(
    data_dir: &Path,
    principal_id: &str,
    mint_id: &str,
) -> Option<String> {
    // The principal's stored root, never one derived from its id (P2-4).
    let context = LibraryContext::existing(data_dir, principal_id).ok()?;
    let localhost_root = context.root();
    for folder in RUNTIME_CUSTODY_CAPSULE_SHELVES {
        let folder_uri = format!("{localhost_root}/{folder}");
        let Ok(folder_target) = library_target(data_dir, principal_id, &folder_uri) else {
            continue;
        };
        let Ok(entries) = folder_entries(data_dir, &folder_target) else {
            continue;
        };
        for (name, _) in entries {
            if !name.to_ascii_lowercase().ends_with(".ddrm") {
                continue;
            }
            let uri = format!("{folder_uri}/{name}");
            let Ok(target) = library_target(data_dir, principal_id, &uri) else {
                continue;
            };
            let Some(identity) =
                runtime_custody_capsule_identity_metadata(data_dir, &context, &target, &name)
            else {
                continue;
            };
            if identity.get("mint_id").and_then(Value::as_str) == Some(mint_id) {
                return Some(uri);
            }
        }
    }
    None
}

pub(crate) fn write_runtime_custody_capsule(
    data_dir: &Path,
    principal_id: &str,
    display_name: &str,
    content_type: &str,
    capsule: &Value,
) -> anyhow::Result<String> {
    // The principal's stored root, never one derived from its id (P2-4).
    let context = LibraryContext::existing(data_dir, principal_id)?;
    let localhost_root = context.root();
    let folder = library_folder_for_mime(content_type);
    let base = runtime_custody_capsule_base_name(display_name);
    let bytes = serde_json::to_vec_pretty(capsule)?;
    // Owning the same asset again is the same item, not a second one. The
    // repair path re-files a capsule for an asset that already has one, and
    // suffixing there leaves the person with two files where only one is
    // current -- and the ownership record pointing at whichever was written
    // last. Rewrite the capsule already filed for this mint instead.
    if let Some(mint_id) = capsule
        .get("mintId")
        .and_then(Value::as_str)
        .filter(|mint_id| !mint_id.is_empty())
    {
        if let Some(existing) =
            runtime_custody_capsule_uri_for_mint(data_dir, principal_id, mint_id)
        {
            write_library_file_bytes(
                data_dir,
                principal_id,
                &existing,
                Some(RUNTIME_CUSTODY_CAPSULE_MIME),
                None,
                false,
                &bytes,
            )?;
            return Ok(existing);
        }
    }
    let mut last_error = None;
    for attempt in 1..=RUNTIME_CUSTODY_CAPSULE_NAME_ATTEMPTS {
        let name = if attempt == 1 {
            format!("{base}.ddrm")
        } else {
            format!("{base} ({attempt}).ddrm")
        };
        let uri = format!("{localhost_root}/{folder}/{name}");
        match write_library_file_bytes(
            data_dir,
            principal_id,
            &uri,
            Some(RUNTIME_CUSTODY_CAPSULE_MIME),
            None,
            true,
            &bytes,
        ) {
            Ok(_) => return Ok(uri),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("library could not write the protected capsule")))
}

/// What a `.ddrm` says about itself.
///
/// A capsule is the item for an owned protected asset however it was acquired,
/// and a buyer never publishes anything -- so there is no publish record to
/// read this from, and inventing one would assert a publish that never
/// happened. The capsule is self-describing instead, which is also what lets an
/// asset be repaired by writing its file.
///
/// Nothing here is trusted as authority. It decides which viewer opens and what
/// the Library shows; whether this principal may open it at all is the
/// entitlement check, which answers from the chain. A hand-written capsule
/// therefore buys nothing: it can only name a mint whose open is refused.
fn runtime_custody_capsule_identity_metadata(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    name: &str,
) -> Option<Value> {
    if !name.to_ascii_lowercase().ends_with(".ddrm") {
        return None;
    }
    let metadata = object_metadata(data_dir, &target.path).ok()?;
    if !metadata.is_file() || metadata.len() > RUNTIME_CUSTODY_CAPSULE_MAX_BYTES {
        return None;
    }
    // Read it the way the Library reads any of its files: what is on disk is a
    // principal-root object carrying the document, not the document itself.
    let capsule: Value = serde_json::from_slice(
        &read_library_file_bytes_in_context(data_dir, context, target).ok()?,
    )
    .ok()?;
    if capsule.get("schema").and_then(Value::as_str)
        != Some(crate::protected_content_runtime::RUNTIME_CUSTODY_CAPSULE_SCHEMA_V1)
    {
        return None;
    }
    // Capsules written before the metadata document was embedded spell these
    // in snake_case. They are on real disks and must keep opening, so both
    // spellings are read rather than migrating every file to find out.
    let field = |camel: &str, snake: &str| {
        capsule
            .get(camel)
            .or_else(|| capsule.get(snake))
            .cloned()
            .unwrap_or(Value::Null)
    };
    Some(json!({
        "schema": "elastos.library.protected-content-identity/v1",
        "content_id": field("contentId", "content_id"),
        "mint_id": field("mintId", "mint_id"),
        "kid": field("kid", "kid"),
        "token_id": field("tokenId", "token_id"),
        "ledger": field("ledger", "ledger"),
        "authority": field("authority", "authority"),
        "asset_mime": field("contentType", "asset_mime"),
        "acquisition": field("acquisition", "acquisition"),
        "published_cid": field("contentCid", "content_cid"),
    }))
}

fn runtime_custody_library_identity_metadata(record: &LibraryPublishRecord) -> Option<Value> {
    record_is_runtime_custody(record).then(|| {
        json!({
            "schema": "elastos.library.protected-content-identity/v1",
            "content_id": record.content_security.get("content_id"),
            "mint_id": record.content_security.get("mint_id"),
            "published_cid": record.cid,
            "availability": record.availability,
        })
    })
}

fn published_content_security(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<Value> {
    Ok(json!({
        "schema": "elastos.library.published-content-security/v1",
        "object_uri": target.uri,
        "source_storage": published_source_storage(data_dir, context)?,
        "published_payload": "plain_content",
        "key_release_required": false,
        "status": "plain_published_content",
        "protected_content": "runtime_custody_publish_only",
        "next": say!("server.publishing_materializes_a_plain_content")
    }))
}

fn validate_runtime_custody_publish_input(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    protection: LibraryPublishProtectionRequest,
) -> anyhow::Result<LoadedRuntimeCustodyPublishInput> {
    let LibraryPublishProtectionRequest::RuntimeCustody(terms) = protection else {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    };
    let RuntimeCustodyPublishTerms {
        copies,
        price,
        channel,
        pay_token,
        listing,
        new_attempt,
        pool_did,
    } = *terms;
    // The channel is the creator's choice and there is no default to fall back
    // on. Publishing into whichever channel a deployment happens to name is
    // the behaviour this replaces, so a mint that names none is refused here
    // rather than quietly settling somewhere.
    let channel = channel.trim().to_ascii_lowercase();
    if !is_evm_address(&channel) {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    }
    let pay_token = match pay_token.as_deref().map(str::trim) {
        None | Some("") => String::new(),
        Some(pay_token) => {
            let pay_token = pay_token.to_ascii_lowercase();
            if !is_evm_address(&pay_token) {
                bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
            }
            pay_token
        }
    };
    let target_metadata = fs::symlink_metadata(&target.path)
        .map_err(|_| anyhow!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE))?;
    if target_metadata.file_type().is_symlink() || !target_metadata.is_file() {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    }
    let _ = (data_dir, context);
    let listing = listing.map(validate_runtime_custody_listing).transpose()?;
    let pool_did = pool_did
        .map(|did| did.trim().to_string())
        .filter(|did| !did.is_empty());
    if pool_did.as_deref().is_some_and(|did| {
        elastos_protected_content_contracts::PoolDidV1::parse_did_key(did).is_err()
    }) {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    }
    Ok(LoadedRuntimeCustodyPublishInput {
        copies,
        price,
        channel,
        pay_token,
        listing,
        new_attempt,
        pool_did,
    })
}

/// The publish input a resume runs with, read from the mint's own record.
///
/// Fill a `LoadedRuntimeCustodyPublishInput` from recorded terms when resuming.
fn resumed_runtime_custody_publish_input(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<LoadedRuntimeCustodyPublishInput> {
    let source_storage = published_source_storage(data_dir, context)?;
    let recorded = crate::protected_content_runtime::runtime_custody_recorded_creator_terms(
        data_dir,
        context.principal_id(),
        &target.uri,
        source_storage,
    )?;
    let pending = crate::protected_content_runtime::pending_terms::load(
        data_dir,
        context.principal_id(),
        &target.uri,
        source_storage,
    )?;
    let listing = pending.as_ref().and_then(|entry| entry.listing.clone());
    let pool_did = pending.and_then(|entry| entry.pool_did);
    Ok(LoadedRuntimeCustodyPublishInput {
        copies: recorded.copies().to_string(),
        price: recorded.price().to_string(),
        channel: recorded.ledger().to_string(),
        pay_token: recorded.pay_token().to_string(),
        listing,
        new_attempt: false,
        pool_did,
    })
}

/// `0x` followed by exactly 40 hex digits.
fn is_evm_address(value: &str) -> bool {
    let Some(body) = value.strip_prefix("0x") else {
        return false;
    };
    body.len() == 40 && body.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Validate creator-supplied listing terms, failing closed on each rule.
///
/// Every one of these is a claim the listing will make publicly, so an invalid
/// one is refused rather than normalised: a silently corrected royalty split or
/// a dropped over-size thumbnail produces a listing that says something the
/// creator did not ask for. Nothing here is logged — it is the creator's own
/// title, description and payees.
fn validate_runtime_custody_listing(
    listing: LibraryPublishListingRequest,
) -> anyhow::Result<RuntimeCustodyListingTerms> {
    let title = listing.title.trim().to_string();
    if title.is_empty() {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    }

    let thumbnail = match listing.thumbnail {
        None => None,
        Some(thumbnail) => {
            let mime = thumbnail.mime.trim().to_ascii_lowercase();
            if !mime.starts_with("image/") {
                bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(thumbnail.bytes_base64.trim())
                .map_err(|_| anyhow!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE))?;
            if bytes.is_empty() || bytes.len() > RUNTIME_CUSTODY_THUMBNAIL_MAX_BYTES {
                bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
            }
            Some(RuntimeCustodyListingThumbnail { mime, bytes })
        }
    };

    // An empty split is not "no royalties": it is a caller that did not say.
    // Absent stays absent; present must be exactly what the chain applies.
    let mut royalties = Vec::with_capacity(listing.royalties.len());
    if !listing.royalties.is_empty() {
        let mut total: u32 = 0;
        for royalty in listing.royalties {
            let address = royalty.address.trim().to_ascii_lowercase();
            // 0x + 40 lowercase hex. Kept local rather than reaching into the
            // gateway's wallet module: this validates a creator-supplied payee
            // for a metadata document, not a wallet the Runtime will act on.
            if !is_evm_address(&address) {
                bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
            }
            if royalty.units == 0 {
                bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
            }
            total = total
                .checked_add(royalty.units)
                .ok_or_else(|| anyhow!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE))?;
            royalties.push(RuntimeCustodyListingRoyalty {
                address,
                units: royalty.units,
            });
        }
        if total != RUNTIME_CUSTODY_ROYALTY_TOTAL_UNITS {
            bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
        }
    }

    let access_method = match listing.access_method.as_deref().map(str::trim) {
        None | Some("") | Some("buy_once") => {
            elastos_protected_content_runtime::RuntimeMintAccessMethod::BuyOnce
        }
        Some("free") => elastos_protected_content_runtime::RuntimeMintAccessMethod::Free,
        Some("buy_and_resell") => {
            elastos_protected_content_runtime::RuntimeMintAccessMethod::BuyAndResell
        }
        Some(_) => bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE),
    };
    // The cut belongs to exactly one method. Anywhere else it would be
    // accepted and then never encoded; on resale its absence shifts the ABI
    // layout the operative factory decodes positionally.
    match (access_method, listing.reseller_cut) {
        (elastos_protected_content_runtime::RuntimeMintAccessMethod::BuyAndResell, Some(cut))
            if cut <= RESELLER_CUT_MAX => {}
        (_, None)
            if access_method
                != elastos_protected_content_runtime::RuntimeMintAccessMethod::BuyAndResell => {}
        _ => bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE),
    }
    // A free mint creates no operative, so it has no royalty share to split.
    if !access_method.is_paid() && !royalties.is_empty() {
        bail!(RUNTIME_CUSTODY_PUBLISH_INPUT_INVALID_MESSAGE);
    }

    Ok(RuntimeCustodyListingTerms {
        title,
        description: listing.description.trim().to_string(),
        category: listing.category.trim().to_string(),
        tags: listing
            .tags
            .into_iter()
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect(),
        thumbnail,
        royalties,
        access_method,
        reseller_cut: listing.reseller_cut,

        adult: listing.adult,
        licensing: listing.licensing,
        legal_attestation: listing.legal_attestation,
    })
}

fn normalized_key_release_policy(policy: Option<&str>) -> anyhow::Result<Value> {
    match policy
        .map(str::trim)
        .filter(|policy| !policy.is_empty())
        .unwrap_or("auto")
    {
        "auto" | "none" | "plain_published_content" => Ok(default_share_key_release()),
        "recipient_key_release" | "protected_content" | "encrypted_recipient" => bail!(
            "protected content is published through Runtime custody publish; it is not a Library share key-release policy"
        ),
        _ => bail!("unsupported library key_release_policy"),
    }
}

fn record_availability_label(record: Option<&LibraryPublishRecord>) -> String {
    let Some(record) = record else {
        return "local-only".to_string();
    };
    record
        .availability
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(if record_is_published(record) {
            "published"
        } else {
            "local_unpinned"
        })
        .to_string()
}

fn normalized_share_recipients(recipients: &[String]) -> anyhow::Result<Vec<String>> {
    let mut normalized = BTreeSet::new();
    for recipient in recipients {
        let recipient = recipient.trim();
        if recipient.is_empty() {
            continue;
        }
        if recipient.len() > 256 || recipient.chars().any(char::is_control) {
            bail!("library share recipient is invalid");
        }
        if !(recipient.starts_with("did:")
            || recipient.starts_with("person:")
            || recipient.starts_with("principal:")
            || recipient.contains('@'))
        {
            bail!("library share recipient must be a DID, principal/person id, or address");
        }
        normalized.insert(recipient.to_string());
    }
    Ok(normalized.into_iter().collect())
}

fn normalized_share_policy(policy: Option<&str>, public_link: bool) -> anyhow::Result<String> {
    let default_policy = if public_link {
        "public_link"
    } else {
        "recipient_scoped"
    };
    let policy = policy
        .map(str::trim)
        .filter(|policy| !policy.is_empty())
        .unwrap_or(default_policy);
    match policy {
        "public_link" if public_link => Ok(policy.to_string()),
        "recipient_scoped" if !public_link => Ok(policy.to_string()),
        "public_link" => bail!("public_link share policy must not include recipients"),
        "recipient_scoped" => bail!("recipient_scoped share policy requires recipients"),
        _ => bail!("unsupported library share policy"),
    }
}

fn share_remote_enforcement_contract(policy: &str, key_release: &Value) -> Value {
    let recipient_proof_required = policy == "recipient_scoped";
    json!({
        "schema": "elastos.library.remote-access-policy/v1",
        "policy": policy,
        "provider_gate": "object-provider shared_access",
        "recipient_proof_required": recipient_proof_required,
        "key_release_required": false,
        "key_release_status": key_release
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("not_required_for_plain_published_content"),
        "plain_content_fetch": true,
        "status": if recipient_proof_required {
            "recipient_proof_enforced_by_runtime"
        } else {
            "public_link_ready"
        },
        "next": if recipient_proof_required {
            say!("server.remote_recipients_must_present_a_runtime")
        } else {
            say!("server.published_plain_content_is_available_to")
        }
    })
}

fn share_grant(
    recipient: &str,
    cid: &str,
    uri: &str,
    policy: &str,
    key_release: Value,
    created_at: u64,
) -> LibraryShareGrant {
    let digest = Sha256::digest(format!("{recipient}:{cid}:{policy}:{created_at}"));
    LibraryShareGrant {
        schema: "elastos.library.share-grant/v1".to_string(),
        grant_id: format!("share:{}", hex::encode(&digest[..16])),
        recipient: recipient.to_string(),
        uri: uri.to_string(),
        cid: cid.to_string(),
        policy: policy.to_string(),
        key_release,
        created_at,
    }
}

fn shared_access_receipt(
    record: &LibraryPublishRecord,
    recipient: &str,
    recipient_proof: Option<&Value>,
) -> anyhow::Result<Value> {
    let policy = record.share_policy.as_deref().unwrap_or("public_link");
    match policy {
        "public_link" => Ok(json!({
            "schema": "elastos.library.shared-access.receipt/v1",
            "policy": "public_link",
            "recipient": recipient.trim(),
            "grant_id": null,
            "content_security": record.content_security.clone(),
            "key_release": default_share_key_release(),
            "recipient_proof": shared_access_recipient_proof_state(recipient.trim(), false, "not_required_for_public_link", None, None),
            "decision": shared_access_decision("public_link", recipient.trim(), None, true, "public_link"),
            "open": shared_access_open_contract(record, "public_link", recipient.trim(), None, &default_share_key_release(), false)
        })),
        "recipient_scoped" => {
            let normalized = normalized_share_recipients(&[recipient.to_string()])?;
            let recipient = normalized
                .first()
                .ok_or_else(|| anyhow!("library shared_access recipient is required"))?;
            let grant = record
                .share_grants
                .iter()
                .find(|grant| grant.recipient == *recipient && grant.policy == "recipient_scoped")
                .ok_or_else(|| anyhow!("library shared_access recipient is not authorized"))?;
            let proof_state = validate_shared_access_recipient_proof(recipient, recipient_proof)?;
            Ok(json!({
                "schema": "elastos.library.shared-access.receipt/v1",
                "policy": "recipient_scoped",
                "recipient": recipient,
                "grant_id": grant.grant_id,
                "content_security": record.content_security.clone(),
                "key_release": grant.key_release.clone(),
                "recipient_proof": proof_state,
                "decision": shared_access_decision("recipient_scoped", recipient, Some(&grant.grant_id), true, "recipient grant and Runtime recipient proof matched"),
                "open": shared_access_open_contract(record, "recipient_scoped", recipient, Some(&grant.grant_id), &grant.key_release, true)
            }))
        }
        other => bail!("unsupported library share policy: {other}"),
    }
}

fn validate_shared_access_recipient_proof(
    recipient: &str,
    proof: Option<&Value>,
) -> anyhow::Result<Value> {
    let proof = proof.ok_or_else(|| {
        anyhow!(
            "library shared_access requires Runtime recipient_proof for recipient_scoped policy"
        )
    })?;
    let schema = proof
        .get("schema")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("library shared_access recipient_proof requires schema"))?;
    if schema != "elastos.library.recipient-proof/v1" {
        bail!("library shared_access recipient_proof schema is unsupported");
    }
    let source = proof
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if source != "runtime-launch-grant" {
        bail!("library shared_access recipient_proof source is unsupported");
    }
    let proof_binding_id = proof
        .get("proof_binding_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            anyhow!("library shared_access recipient_proof requires proof_binding_id")
        })?;
    if !proof_binding_id.starts_with("proof:passkey:")
        && !proof_binding_id.starts_with("proof:signin-wallet:")
    {
        bail!("library shared_access recipient_proof requires passkey proof binding");
    }
    let claimed = proof
        .get("recipient")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("library shared_access recipient_proof requires recipient"))?;
    let normalized_requested = normalized_share_recipients(&[recipient.to_string()])?;
    let normalized_claimed = normalized_share_recipients(&[claimed.to_string()])?;
    if normalized_requested.first() != normalized_claimed.first() {
        bail!("library shared_access recipient_proof recipient mismatch");
    }
    let session_id = proof
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    Ok(shared_access_recipient_proof_state(
        normalized_requested
            .first()
            .map(String::as_str)
            .unwrap_or(recipient),
        true,
        source,
        Some(proof_binding_id),
        session_id,
    ))
}

fn shared_access_recipient_proof_state(
    recipient: &str,
    verified: bool,
    source: &str,
    proof_binding_id: Option<&str>,
    session_id: Option<&str>,
) -> Value {
    json!({
        "schema": "elastos.library.recipient-proof-state/v1",
        "recipient": recipient,
        "verified": verified,
        "source": source,
        "proof_binding_id": proof_binding_id,
        "session_id": session_id,
    })
}

fn shared_access_decision(
    policy: &str,
    recipient: &str,
    grant_id: Option<&str>,
    allowed: bool,
    reason: &str,
) -> Value {
    json!({
        "schema": "elastos.library.access-decision/v1",
        "policy": policy,
        "recipient": recipient,
        "grant_id": grant_id,
        "allowed": allowed,
        "reason": reason,
    })
}

fn shared_access_open_contract(
    record: &LibraryPublishRecord,
    policy: &str,
    recipient: &str,
    grant_id: Option<&str>,
    key_release: &Value,
    recipient_proof_verified: bool,
) -> Value {
    json!({
        "schema": "elastos.library.shared-open/v1",
        "uri": format!("elastos://{}", record.cid),
        "cid": record.cid,
        "policy": policy,
        "recipient": recipient,
        "grant_id": grant_id,
        "provider": "content-provider",
        "transport": "runtime-provider-fetch",
        "published_payload": record
            .content_security
            .get("published_payload")
            .and_then(Value::as_str)
            .unwrap_or("plain_content"),
        "recipient_proof_verified": recipient_proof_verified,
        "key_release_required": false,
        "status": "ready_for_plain_content_fetch",
        "remote_enforcement": share_remote_enforcement_contract(policy, key_release),
    })
}

fn library_roots_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<LibraryRoot>> {
    let root = context.root().to_string();
    let mut roots: Vec<_> = [
        ("home", "Home", root.clone(), "principal-root"),
        ("desktop", "Desktop", format!("{root}/Desktop"), "directory"),
        (
            "documents",
            "Documents",
            format!("{root}/Documents"),
            "directory",
        ),
        (
            "pictures",
            "Pictures",
            format!("{root}/Pictures"),
            "directory",
        ),
        ("videos", "Videos", format!("{root}/Videos"), "directory"),
        ("music", "Music", format!("{root}/Music"), "directory"),
        (
            "downloads",
            "Downloads",
            format!("{root}/Downloads"),
            "directory",
        ),
        ("public", "Public", format!("{root}/Public"), "directory"),
        (
            "webspaces",
            "Spaces",
            "localhost://WebSpaces".to_string(),
            "webspace-root",
        ),
    ]
    .into_iter()
    .map(|(id, label, uri, kind)| {
        // The Public place says whether it holds items, so Library can list
        // it only while it does.
        let metadata = (id == "public").then(|| {
            let (empty, item_count) = root_item_state_in_context(data_dir, context, &uri);
            json!({
                "schema": "elastos.library.public-root/v1",
                "empty": empty,
                "item_count": item_count,
            })
        });
        LibraryRoot {
            schema: LIBRARY_ROOT_SCHEMA,
            id,
            label,
            uri,
            kind,
            metadata,
        }
    })
    .collect();
    let trash_uri = format!("{root}/.Trash");
    let (empty, item_count) = root_item_state_in_context(data_dir, context, &trash_uri);
    roots.push(LibraryRoot {
        schema: LIBRARY_ROOT_SCHEMA,
        id: "trash",
        label: "Trash",
        uri: trash_uri,
        kind: "directory",
        metadata: Some(json!({
            "schema": "elastos.library.trash-root/v1",
            "empty": empty,
            "item_count": item_count,
        })),
    });
    Ok(roots)
}

fn root_item_state_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> (bool, usize) {
    let Ok(target) = library_target_in_context(data_dir, context, uri) else {
        return (true, 0);
    };
    let Ok(entries) = folder_entries(data_dir, &target) else {
        return (true, 0);
    };
    let count = entries.len();
    (count == 0, count)
}

/// The links a move met. The file helper may not make a link, so it leaves
/// them, and the folders that hold them, where they are; the Runtime takes them
/// to their new places when the helper has answered ([`place_moved_links`]).
#[derive(Default)]
struct LeftLinks {
    /// Where each link is.
    links: Vec<String>,
    /// The old folders that hold nothing but links now, the deepest first.
    folders: Vec<String>,
    /// The new place holds what a stop of this same move left there.
    begun: bool,
    /// The note of the moved object, with the new place in it.
    note: Option<LibraryTrashRecord>,
}

const LEFT_LINKS: &str = "_left_links";
const LEFT_FOLDERS: &str = "_left_folders";

impl LeftLinks {
    /// The answer of the request, and the moved object in it.
    fn answer(&self, object: &LibraryObject) -> Value {
        let mut answer = json!({ "object": object });
        if !self.links.is_empty() {
            answer[LEFT_LINKS] = json!(self.links);
            answer[LEFT_FOLDERS] = json!(self.folders);
        }
        let stopped_in = self.note.iter().flat_map(|note| &note.stopped_in);
        let stopped_in: Vec<_> = stopped_in.filter(|place| **place != object.uri).collect();
        if !stopped_in.is_empty() {
            answer["stopped_in"] = json!(stopped_in);
        }
        answer
    }

    fn places_in(&self, folder: &str) -> Vec<String> {
        let place = |link: &String| link.strip_prefix(folder).map(str::to_owned);
        self.links.iter().filter_map(place).collect()
    }

    /// The object at its new place. A moved link is described before it is there.
    fn moved_object(
        &self,
        data_dir: &Path,
        context: &LibraryContext<'_>,
        from_uri: &str,
        to_uri: &str,
    ) -> anyhow::Result<LibraryObject> {
        if self.links.first().is_some_and(|link| link == from_uri) {
            let from = library_target_in_context(data_dir, context, from_uri)?;
            let to = library_target_in_context(data_dir, context, to_uri)?;
            return library_link_object(data_dir, context, &from, &to);
        }
        library_object_in_context(data_dir, context, to_uri)
    }
}

/// More links than this in one folder are not moved at once.
const MOST_LEFT_LINKS: usize = 4_096;

/// What a request asked to move, kept by the Runtime. The helper's answer names
/// the links it met, and the new name where the request leaves that open;
/// everything else follows from the request.
struct LinksMove {
    principal_id: String,
    from: String,
    restores: bool,
    /// Both steps of a case-only rename precede its single event.
    event_recorded: bool,
    /// The new place, or the folder it is directly in.
    to: MoveTo,
}

enum MoveTo {
    Place(String),
    ChildOf(String),
    /// `ChildOf` this person's Trash.
    Trash,
    /// A restore to where it came from.
    Anywhere,
}

impl LinksMove {
    fn asked(request: &ObjectProviderRequest) -> Option<Self> {
        let (uri, to) = match request {
            ObjectProviderRequest::Rename { uri, name, .. } => {
                let parent = library_uri_parent(uri.trim().trim_end_matches('/')).ok()?;
                (uri, MoveTo::Place(child_uri(parent, name).ok()?))
            }
            ObjectProviderRequest::Move {
                uri,
                target_parent_uri,
                ..
            } => (uri, MoveTo::ChildOf(target_parent_uri.clone())),
            ObjectProviderRequest::Trash { uri, .. } => (uri, MoveTo::Trash),
            ObjectProviderRequest::Restore {
                uri, target_uri, ..
            } => match target_uri.as_deref().filter(|uri| !uri.trim().is_empty()) {
                Some(place) => (uri, MoveTo::Place(place.to_string())),
                None => (uri, MoveTo::Anywhere),
            },
            _ => return None,
        };
        Some(Self {
            principal_id: request.principal_id().to_string(),
            from: uri.clone(),
            restores: matches!(request, ObjectProviderRequest::Restore { .. }),
            event_recorded: true,
            to,
        })
    }

    /// The old and the new place of the moved object. Neither is this person's
    /// whole folder or a place of Home's own; Trash only where the request says so.
    fn places(&self, root: &str, moved: &str) -> anyhow::Result<(String, String)> {
        let from = clean_library_uri(root, &self.from)?;
        let to = clean_library_uri(root, moved)?;
        let own = |uri: &str| {
            let first = uri.strip_prefix(root).unwrap_or_default();
            let first = first.split('/').nth(1).unwrap_or_default();
            first.is_empty()
                || first.to_lowercase() == ".appdata"
                || crate::provider_resource::is_agent_signing_custody_ancestor(uri)
        };
        let directly_in = |folder: &str| library_uri_parent(&to).is_ok_and(|up| up == folder);
        let trash = format!("{root}/.Trash");
        let asked = match &self.to {
            MoveTo::Place(place) => to == clean_library_uri(root, place)?,
            MoveTo::ChildOf(folder) => directly_in(&clean_library_uri(root, folder)?),
            MoveTo::Trash => directly_in(&trash),
            MoveTo::Anywhere => true,
        };
        let into_trash = matches!(self.to, MoveTo::Trash);
        let in_trash = format!("{to}/")
            .to_lowercase()
            .starts_with(&format!("{trash}/").to_lowercase());
        anyhow::ensure!(
            asked
                && !own(&from)
                && !own(&to)
                && in_trash == into_trash
                && is_trash_child_uri(root, &from) == self.restores,
            "this is not where the request moves to"
        );
        Ok((from, to))
    }
}

/// The name between two spellings. After a power cut a person can find the object
/// under it, so it is seen, says what it was and keeps the ending of a file.
fn passing_name(name: &str) -> String {
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && ending.len() <= 16 => {
            (stem, format!(".{ending}"))
        }
        _ => (name, String::new()),
    };
    // Room for a number behind it, and for the names of unfinished files.
    let stem = &stem[..stem.floor_char_boundary(150)];
    format!("{} (renaming){ending}", stem.trim_end())
}

/// A disk that folds letter case finds the original under the new spelling.
/// Move through a free name in the same folder, then to the asked spelling.
fn rename_through_a_free_name(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from: &LibraryTarget,
    parent_uri: &str,
    to_uri: &str,
    note: Option<LibraryTrashRecord>,
) -> anyhow::Result<LeftLinks> {
    let parent = library_target_in_context(data_dir, context, parent_uri)?;
    let temp_uri = match begun_in(data_dir, context, note.as_ref(), from, &parent)? {
        // A stop left a part of it there, and the rest joins it.
        Some(begun) => begun,
        None => {
            let name = passing_name(to_uri.rsplit('/').next().unwrap_or_default());
            unique_child_uri_in_context(data_dir, context, parent_uri, &name)?
        }
    };
    let first = move_or_finish(data_dir, context, from, &temp_uri, note)?;
    let mid_object = first.moved_object(data_dir, context, &from.uri, &temp_uri)?;
    let mut mid = first.answer(&mid_object);
    place_moved_links(
        data_dir,
        Some(LinksMove {
            principal_id: context.principal_id().to_string(),
            from: from.uri.clone(),
            restores: false,
            event_recorded: false,
            to: MoveTo::Place(temp_uri.clone()),
        }),
        &mut mid,
    );
    let temp = library_target_in_context(data_dir, context, &temp_uri)?;
    let second_note = move_note(data_dir, context, &temp)?;
    let second = move_or_finish(data_dir, context, &temp, to_uri, second_note)?;
    let object = second.moved_object(data_dir, context, &temp_uri, to_uri)?;
    let mut answer = second.answer(&object);
    place_moved_links(
        data_dir,
        Some(LinksMove {
            principal_id: context.principal_id().to_string(),
            from: temp_uri,
            restores: false,
            event_recorded: false,
            to: MoveTo::Place(to_uri.to_string()),
        }),
        &mut answer,
    );
    Ok(LeftLinks {
        begun: second.begun,
        note: second.note,
        ..LeftLinks::default()
    })
}

/// Takes the links a move left to where the rest went, each as it is. The new
/// place of a link follows from its old one. Only links and folders of the moved
/// object are touched, and nothing is replaced.
fn place_moved_links(data_dir: &Path, moves: Option<LinksMove>, answer: &mut Value) {
    let Some(answer) = answer.as_object_mut() else {
        return;
    };
    let (Some(links), folders) = (answer.remove(LEFT_LINKS), answer.remove(LEFT_FOLDERS)) else {
        return;
    };
    let count = links.as_array().map_or(1, Vec::len);
    let mut placed = 0;
    let principal_id = moves
        .as_ref()
        .filter(|moves| moves.event_recorded)
        .map(|moves| moves.principal_id.clone());
    let place = || -> anyhow::Result<()> {
        let moves = moves.context("the request moves nothing")?;
        let links: Vec<String> = serde_json::from_value(links)?;
        let folders: Vec<String> = serde_json::from_value(folders.unwrap_or_default())?;
        anyhow::ensure!(
            links.len() <= MOST_LEFT_LINKS && folders.len() <= links.len() * MAX_LINK_DEPTH,
            "too many links"
        );
        let root =
            crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, &moves.principal_id)?;
        let root = root.localhost_root();
        let moved = answer
            .get("object")
            .and_then(|object| object["uri"].as_str());
        let into_trash = matches!(moves.to, MoveTo::Trash);
        let (from, to) = moves.places(root, moved.context("no moved object")?)?;
        let at = |uri: &str| {
            let target = library_target_from_root(data_dir, root, uri)?;
            held(data_dir, &target.path)
        };
        // What comes after the moved object's own name, for each of them.
        let below = |uri: &String| -> anyhow::Result<String> {
            let uri = clean_library_uri(root, uri)?;
            let rest = uri.strip_prefix(&from).map(str::to_owned);
            rest.filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .context("not in the moved object")
        };
        let links: Vec<_> = links.iter().map(below).collect::<anyhow::Result<_>>()?;
        let folders: Vec<_> = folders.iter().map(below).collect::<anyhow::Result<_>>()?;
        for rest in &links {
            let link = at(&format!("{from}{rest}"))?;
            anyhow::ensure!(link.kind()? == Some(NameKind::Link), "not a link");
            let new = at(&format!("{to}{rest}"))?;
            link.move_link(&new)?;
            placed += 1;
            let object = answer
                .get_mut("object")
                .filter(|_| into_trash && rest.is_empty());
            if let Some(revision) = object.and_then(|object| object.get_mut("revision")) {
                *revision = json!(revision_in_trash(
                    revision.as_str().unwrap_or_default(),
                    new.mark()?
                ));
            }
        }
        for rest in &folders {
            at(&format!("{from}{rest}"))?.remove_empty_folder()?;
        }
        let record = trash_record_uri(root, &from);
        let record = rooted_localhost_fs_path(data_dir, &record).context("no record path")?;
        remove_if_there(data_dir, &record)
    };
    if let Err(error) = place() {
        tracing::warn!(%error, "Library left links of a moved folder at their old place");
    }
    if placed < count {
        answer.insert("links_left_behind".into(), (count - placed).into());
    }
    if placed > 0 {
        if let Some(principal_id) = principal_id.as_deref() {
            refresh_revision_after_links(data_dir, principal_id, answer);
        }
    }
}

/// Links change what a folder holds, so the revision of the answer and of the
/// event is of the folder after they are there.
fn refresh_revision_after_links(
    data_dir: &Path,
    principal_id: &str,
    answer: &mut serde_json::Map<String, Value>,
) {
    let Some(uri) = answer
        .get("object")
        .and_then(|object| object["uri"].as_str())
        .map(str::to_owned)
    else {
        return;
    };
    let Ok(context) = LibraryContext::existing(data_dir, principal_id) else {
        return;
    };
    let Ok(object) = library_object_in_context(data_dir, &context, &uri) else {
        return;
    };
    let Ok(value) = serde_json::to_value(&object) else {
        return;
    };
    answer.insert("object".into(), value.clone());
    let Ok(_lock) = hold_library_events(data_dir, &context) else {
        return;
    };
    let Ok(mut events) = read_library_events_with_root_in_context(data_dir, &context) else {
        return;
    };
    let Some(last) = events.iter_mut().rfind(|event| {
        matches!(event.op.as_str(), "rename" | "move" | "trash" | "restore")
            && event.details["object"]["uri"].as_str() == Some(uri.as_str())
    }) else {
        return;
    };
    last.details["object"] = value;
    last.event_id = library_event_id(&last.op, &last.uri, &last.details);
    if write_library_events_with_root_in_context(data_dir, &context, &events).is_ok() {
        library_event_notifier().notify_waiters();
    }
}

/// How deep folders in a Library go at most.
const MAX_LINK_DEPTH: usize = crate::auth::MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH;

fn check_revision_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
    expected: Option<&str>,
) -> anyhow::Result<()> {
    let Some(expected) = expected.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    let object = library_object_in_context(data_dir, context, uri)?;
    if object.revision != expected {
        return Err(changed_meanwhile());
    }
    Ok(())
}

/// The same, and which file has that revision now. Nothing that is saved after
/// this is that file. `None` when no revision was named.
fn see_revision(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    expected: Option<&str>,
) -> anyhow::Result<Option<FileMark>> {
    if upload_creates_only(expected) {
        return Ok(None);
    }
    let mark = || crate::object_store::mark_at(data_dir, &target.path);
    // The look may write: a file from before the protection is encrypted then.
    for _ in 0..3 {
        let seen = mark()?;
        check_revision_in_context(data_dir, context, &target.uri, expected)?;
        if seen.is_some() && mark()?.map(|now| now.written()) == seen.map(|seen| seen.written()) {
            return Ok(seen);
        }
    }
    Err(changed_meanwhile())
}

/// Copy, move and restore may land an ordinary file in the agent root,
/// `.AppData`, or `.AppData/ElastOS`. They may not land on an ancestor
/// folder itself or inside the signing-key directory.
/// Test `library_ordinary_files_can_land_beside_signing_key_ancestors`
/// fails if a sibling destination is refused.
/// Test `library_refuses_archive_replace_and_mutations_on_agent_signing_custody_ancestors`
/// fails if restore onto an ancestor path is accepted.
fn refuse_signing_custody_library_destination(new_uri: &str, refusal: &str) -> anyhow::Result<()> {
    if crate::provider_resource::is_agent_signing_custody_ancestor(new_uri)
        || crate::provider_resource::in_agent_signing_custody(new_uri)
    {
        bail!("{refusal}");
    }
    Ok(())
}

fn child_uri(parent_uri: &str, name: &str) -> anyhow::Result<String> {
    let name = clean_object_name(name)?;
    Ok(format!("{}/{}", parent_uri.trim_end_matches('/'), name))
}

fn unique_child_uri_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    parent_uri: &str,
    name: &str,
) -> anyhow::Result<String> {
    let mut candidate = child_uri(parent_uri, name)?;
    let free = |candidate: &str| -> anyhow::Result<bool> {
        let target = library_target_in_context(data_dir, context, candidate)?;
        Ok(object_kind(data_dir, &target)?.is_none())
    };
    if free(&candidate)? {
        return Ok(candidate);
    }
    let timestamp = now_ts();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    for index in 0..1_000 {
        let suffix = if index == 0 {
            timestamp.to_string()
        } else {
            format!("{timestamp}-{index}")
        };
        let fallback = if ext.is_empty() {
            format!("{stem} ({suffix})")
        } else {
            format!("{stem} ({suffix}).{ext}")
        };
        candidate = child_uri(parent_uri, &fallback)?;
        if free(&candidate)? {
            return Ok(candidate);
        }
    }
    bail!("failed to allocate unique Library object name")
}

fn clean_object_name(name: &str) -> anyhow::Result<&str> {
    let name = name.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name == "."
        || name == ".."
    {
        bail!("invalid library object name");
    }
    Ok(name)
}

fn library_uri_parent(uri: &str) -> anyhow::Result<&str> {
    uri.rsplit_once('/')
        .map(|(parent, _)| parent)
        .filter(|parent| !parent.is_empty())
        .ok_or_else(|| anyhow!("library object URI has no parent"))
}

fn is_trash_uri(localhost_root: &str, uri: &str) -> bool {
    is_trash_root_uri(localhost_root, uri) || is_trash_child_uri(localhost_root, uri)
}

fn is_trash_root_uri(localhost_root: &str, uri: &str) -> bool {
    uri == format!("{localhost_root}/.Trash")
}

fn is_trash_child_uri(localhost_root: &str, uri: &str) -> bool {
    uri.strip_prefix(&format!("{localhost_root}/.Trash/"))
        .is_some_and(|rest| !rest.is_empty())
}

fn restore_uri_from_trash_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    trash_target: &LibraryTarget,
    trash_record: Option<&LibraryTrashRecord>,
) -> anyhow::Result<String> {
    let Some(record) = trash_record else {
        // Home does not know the old place of a single item from a deleted
        // folder, or of what an interrupted delete left without a record.
        let documents = format!("{}/Documents", trash_target.localhost_root);
        let name = trash_target.uri.rsplit('/').next().unwrap_or_default();
        return unique_child_uri_in_context(data_dir, context, &documents, name);
    };
    let original_uri = clean_library_uri(&trash_target.localhost_root, &record.original_uri)?;
    for place in record.restored_to.iter().chain([&original_uri]) {
        let place = library_target_in_context(data_dir, context, place)?;
        let free = object_kind(data_dir, &place)?.is_none();
        if free || finishes_a_move(data_dir, context, trash_record, trash_target, &place)? {
            return Ok(place.uri);
        }
    }
    let parent_uri = library_uri_parent(&original_uri)?;
    let name = original_uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(record.original_name.as_str());
    unique_child_uri_in_context(data_dir, context, parent_uri, name)
}

fn trash_record_uri(localhost_root: &str, trash_uri: &str) -> String {
    let digest = hex::encode(Sha256::digest(trash_uri.as_bytes()));
    format!("{localhost_root}/.AppData/LocalHost/.Runtime/Library/Trash/{digest}.json")
}

fn read_trash_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    trash_uri: &str,
) -> anyhow::Result<LibraryTrashRecord> {
    let root = context.root().to_string();
    let record_uri = trash_record_uri(&root, trash_uri);
    let record_path = rooted_localhost_fs_path(data_dir, &record_uri)
        .ok_or_else(|| anyhow!("invalid library Trash record path"))?;
    let bytes = context.read(data_dir, &record_uri, &record_path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// The note of what lies at `item` in Trash, or `None` when it has none. An error
/// says that there is one and Home cannot read it.
fn trash_note(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    item: &str,
) -> anyhow::Result<Option<LibraryTrashRecord>> {
    let read = read_trash_record_in_context(data_dir, context, item);
    if read.is_err() {
        let note = trash_record_uri(context.root(), item);
        let note = library_target_from_root(data_dir, context.root(), &note)?;
        if object_kind(data_dir, &note)?.is_none() {
            return Ok(None);
        }
    }
    read.map(Some)
}

fn write_trash_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    record: &LibraryTrashRecord,
) -> anyhow::Result<()> {
    let (uri, path, bytes) = trash_record_file(data_dir, context, record)?;
    context.write(data_dir, &uri, &path, &bytes, false)
}

/// Where this note is kept, and what is saved there.
fn trash_record_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    record: &LibraryTrashRecord,
) -> anyhow::Result<(String, PathBuf, Vec<u8>)> {
    let record_uri = trash_record_uri(context.root(), &record.trash_uri);
    let record_path = rooted_localhost_fs_path(data_dir, &record_uri)
        .ok_or_else(|| anyhow!("invalid library Trash record path"))?;
    make_parent_folders(data_dir, &record_path)?;
    let bytes = serde_json::to_vec_pretty(record)?;
    Ok((record_uri, record_path, bytes))
}

fn remove_trash_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    trash_uri: &str,
) -> anyhow::Result<()> {
    let root = context.root();
    let record_uri = trash_record_uri(root, trash_uri);
    let record_path = rooted_localhost_fs_path(data_dir, &record_uri)
        .ok_or_else(|| anyhow!("invalid library Trash record path"))?;
    // A removal mutates the path, so tests record it as a write.
    #[cfg(test)]
    crate::auth::principal_object_io::record_write(data_dir, &record_path);
    remove_if_there(data_dir, &record_path)
}

fn publish_records_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/.AppData/LocalHost/.Runtime/Library/Published")
}

fn publish_record_uri(localhost_root: &str, object_uri: &str) -> String {
    let digest = hex::encode(Sha256::digest(object_uri.as_bytes()));
    format!("{}/{digest}.json", publish_records_uri(localhost_root))
}

/// The file names of this person's publication records, or `None` when their
/// folder cannot be read.
fn publish_record_names(data_dir: &Path, context: &LibraryContext<'_>) -> Option<BTreeSet<String>> {
    let uri = publish_records_uri(context.root());
    let folder = library_target_from_root(data_dir, context.root(), &uri).ok()?;
    match object_kind(data_dir, &folder).ok()? {
        None => Some(BTreeSet::new()),
        Some(_) => {
            let entries = folder_entries(data_dir, &folder).ok()?.into_iter();
            Some(entries.map(|(name, _)| name).collect())
        }
    }
}

fn read_publish_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    object_uri: &str,
) -> anyhow::Result<LibraryPublishRecord> {
    let root = context.root().to_string();
    read_runtime_json_with_root_in_context(
        data_dir,
        context,
        &publish_record_uri(&root, object_uri),
    )
}

fn write_publish_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    record: &LibraryPublishRecord,
) -> anyhow::Result<()> {
    // No public Library operation calls this for an unstored principal;
    // each one resolves first, so this order is not what decides serving
    // for that principal. A publication that ends leaves the index before
    // its record changes, and one that starts joins it after, so a crash
    // in between serves less, never more.
    let root = context.root().to_string();
    let active = record_is_published(record);
    if record_is_runtime_custody(record) {
        // A withdrawal can finish while the creator waits for the Wallet.
        prepare_publication_replacement(data_dir, context, &record.object_uri)?;
    }
    let _withdrawal;
    if !active {
        _withdrawal = set_published_index_entry(data_dir, context.principal_id(), record, false)?;
    }
    write_runtime_json_with_root_in_context(
        data_dir,
        context,
        &publish_record_uri(&root, &record.object_uri),
        record,
    )?;
    if active {
        stop_before_publish_index()?;
        set_published_index_entry(data_dir, context.principal_id(), record, true)?;
    }
    Ok(())
}

const PUBLISHED_INDEX_SCHEMA: &str = "elastos.library.published-cids/v1";

/// This Home's active publications, by every person, as the CIDs each one
/// shares and who may read them: the only thing a peer read of an ordinary
/// Home is served on. Keys are opaque digests of person and publication; the
/// records stay the source of truth and the index is reconciled from them at
/// start.
#[derive(Default, Serialize, Deserialize)]
struct PublishedIndex {
    schema: String,
    #[serde(default)]
    publications: std::collections::BTreeMap<String, PublishedEntry>,
    /// What is shared with one person each. An earlier Runtime does not read
    /// this part, so it serves none of it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    people: std::collections::BTreeMap<String, person_share::Reader>,
    /// Which people of this Home shared or got a file. It outlives a share, as
    /// long as a copy of the file is here.
    #[serde(default, skip_serializing_if = "kept_for::People::is_empty")]
    kept_for: kept_for::People,
}

#[derive(Serialize, Deserialize)]
struct PublishedEntry {
    /// The person who published: a plain publication is for their contacts.
    principal_id: String,
    cids: BTreeSet<String>,
    /// A protected listing's sealed payload, readable by any peer: opening it
    /// needs the key release a purchase grants.
    #[serde(default)]
    any_peer: bool,
    /// STAB-21 (D4): a protected publication's metadata folder, whose
    /// document names the cover that joins `cids` once it is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata_cid: Option<String>,
    /// When that document was last read for its cover (0: never).
    #[serde(default)]
    cover_checked_at: u64,
    /// The file of a Library publication; two when a move of an earlier
    /// version stopped between its records. Contacts are served only while one
    /// is in its place, and Home looks each time one asks.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    file_uris: BTreeSet<String>,
}

impl PublishedEntry {
    fn of(data_dir: &Path, principal_id: &str, record: &LibraryPublishRecord) -> Self {
        let artifacts = ProtectedListingArtifacts::of(data_dir, record);
        Self {
            principal_id: principal_id.to_string(),
            metadata_cid: artifacts
                .as_ref()
                .map(|artifacts| artifacts.metadata_cid.clone()),
            cids: artifacts
                .map(ProtectedListingArtifacts::cids)
                .unwrap_or_else(|| record_shared_cids(data_dir, record)),
            any_peer: record_is_runtime_custody(record),
            cover_checked_at: 0,
            file_uris: (!record_is_runtime_custody(record))
                .then(|| record.object_uri.clone())
                .into_iter()
                .collect(),
        }
    }

    fn has_its_file(&self, data_dir: &Path) -> bool {
        let there = |uri: &String| library_file_is_there(data_dir, uri).unwrap_or(false);
        self.file_uris.is_empty() || self.file_uris.iter().any(there)
    }
}

/// The document a protected item's metadata folder holds.
pub(crate) const METADATA_DOCUMENT_PATH: &str = "metadata.json";
/// The most of a metadata document read for its cover.
pub(crate) const MAX_METADATA_DOCUMENT_BYTES: usize = 256 * 1024;
/// How long a cover read that found none holds before the document is read
/// again.
const COVER_RECHECK_SECS: u64 = 10 * 60;

/// STAB-21 (S4, D4): the cover a metadata document names (`image`, an
/// `ipfs://` CID). The cover is public by nature: the document that names it
/// is the on-chain tokenURI.
pub(crate) fn cover_cid_named_by_metadata(document: &[u8]) -> Option<String> {
    let document: Value = serde_json::from_slice(document).ok()?;
    let cid = document
        .get("image")
        .and_then(Value::as_str)?
        .strip_prefix("ipfs://")?
        .split(['/', '?', '#'])
        .next()?;
    crate::carrier::validate_content_cid(cid).ok()?;
    Some(cid.to_string())
}

/// STAB-21 (S4, D4): whether `cid` is the cover of a protected publication
/// of this Home, a public, cover-only artifact served to any peer like the
/// folder that names it. Each publication's cover is learnt once from its
/// metadata document in this Home's store and kept in the index; a document
/// that names none, or cannot be read now, is read again after a while.
pub(crate) async fn published_cover_is_shared(
    registry: &ProviderRegistry,
    data_dir: &Path,
    cid: &str,
) -> bool {
    let now = crate::auth::now_ts();
    let pending: Vec<(String, String)> = {
        let _guard = PUBLISHED_INDEX_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(index) = load_published_index(data_dir) else {
            return false;
        };
        index
            .publications
            .iter()
            .filter(|(_, entry)| {
                entry.any_peer && now.saturating_sub(entry.cover_checked_at) >= COVER_RECHECK_SECS
            })
            .filter_map(|(key, entry)| Some((key.clone(), entry.metadata_cid.clone()?)))
            .collect()
    };
    for (key, metadata_cid) in pending {
        let cover = match crate::content::fetch_verified_local_bytes_via_provider(
            registry,
            &metadata_cid,
            Some(METADATA_DOCUMENT_PATH),
            MAX_METADATA_DOCUMENT_BYTES,
        )
        .await
        {
            Ok(document) => cover_cid_named_by_metadata(&document),
            Err(error) => {
                tracing::debug!(
                    cid = %metadata_cid,
                    error = %format!("{error:#}"),
                    "library: a protected publication's metadata document is unreadable; its cover is not shared yet"
                );
                None
            }
        };
        if let Err(error) = update_published_index(data_dir, |index| {
            if let Some(entry) = index.publications.get_mut(&key) {
                entry.cover_checked_at = now;
                if let Some(cover) = cover {
                    entry.cids.insert(cover);
                }
            }
        }) {
            tracing::warn!(error = %error, "library: a publication's cover was not recorded");
        }
    }
    published_cid_audience(data_dir, cid).is_some_and(|audience| audience.any_peer)
}

static PUBLISHED_INDEX_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn published_index_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("ElastOS")
        .join("SystemServices")
        .join("Library")
        .join("published-cids.json")
}

fn load_published_index(data_dir: &Path) -> anyhow::Result<PublishedIndex> {
    match fs::read(published_index_path(data_dir)) {
        Ok(bytes) => {
            let index: PublishedIndex = serde_json::from_slice(&bytes)?;
            anyhow::ensure!(
                index.schema == PUBLISHED_INDEX_SCHEMA,
                "published CID index has an unknown schema"
            );
            Ok(index)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(PublishedIndex {
            schema: PUBLISHED_INDEX_SCHEMA.to_string(),
            publications: Default::default(),
            people: Default::default(),
            kept_for: Default::default(),
        }),
        Err(err) => Err(err.into()),
    }
}

/// Library's helper moves files and the Runtime begins and ends shares, each in
/// a process of its own. Without this lock one of them could write back a share
/// that the other had just ended. It ends when the file is dropped.
#[cfg(unix)]
fn hold_published_index(data_dir: &Path) -> anyhow::Result<std::fs::File> {
    let path = published_index_path(data_dir).with_extension("lock");
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

/// A withdrawal keeps the file lock until the old record is gone or marked
/// ended. Readers can already see the smaller index while a move is in progress.
#[derive(Debug)]
struct PublishedIndexWrite {
    #[cfg(unix)]
    _held: std::fs::File,
}

fn update_published_index(
    data_dir: &Path,
    change: impl FnOnce(&mut PublishedIndex),
) -> anyhow::Result<PublishedIndexWrite> {
    try_update_published_index(data_dir, |index| {
        change(index);
        Ok(())
    })
}

fn try_update_published_index(
    data_dir: &Path,
    change: impl FnOnce(&mut PublishedIndex) -> anyhow::Result<()>,
) -> anyhow::Result<PublishedIndexWrite> {
    // Wait for a writer before taking the mutex used by readers.
    let writer = PublishedIndexWrite {
        #[cfg(unix)]
        _held: hold_published_index(data_dir)?,
    };
    let _guard = PUBLISHED_INDEX_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut index = load_published_index(data_dir)?;
    change(&mut index)?;
    crate::auth::atomic_write(
        &published_index_path(data_dir),
        &serde_json::to_vec_pretty(&index)?,
    )?;
    Ok(writer)
}

fn published_index_key(principal_id: &str, record: &LibraryPublishRecord) -> String {
    hex::encode(Sha256::digest(format!(
        "{principal_id}\n{}",
        record_publication_id(record)
    )))
}

/// The CIDs one publication shares: a protected publication's artifact set,
/// or a Library publication's content. A protected publication whose listing
/// this Home cannot read shares its content and listing, as it always did.
fn record_shared_cids(data_dir: &Path, record: &LibraryPublishRecord) -> BTreeSet<String> {
    if let Some(artifacts) = ProtectedListingArtifacts::of(data_dir, record) {
        return artifacts.cids();
    }
    let mut cids = BTreeSet::from([record.cid.clone()]);
    if let Some(listing_cid) = record_listing_cid(record) {
        cids.insert(listing_cid.to_string());
    }
    cids
}

/// The CID of the listing package a protected publication names.
fn record_listing_cid(record: &LibraryPublishRecord) -> Option<&str> {
    record
        .listing_uri
        .as_deref()
        .and_then(|uri| uri.strip_prefix("elastos://"))
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .filter(|cid| !cid.is_empty())
}

/// What a protected publication shares with any peer: the sealed payload,
/// the listing package, and the tokenURI metadata folder the listing names.
/// The folder is public by nature -- it is the on-chain tokenURI, and the
/// public metadata store publishes the same folder -- and a buyer's listing
/// read starts from it, so its creator's Home serves it with the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtectedListingArtifacts {
    content_cid: String,
    listing_cid: String,
    metadata_cid: String,
}

impl ProtectedListingArtifacts {
    /// The artifact set of `record`, from the creator listing it names:
    /// `None` for a Library publication, and for a protected one whose
    /// listing this Home cannot read or that names another publication.
    fn of(data_dir: &Path, record: &LibraryPublishRecord) -> Option<Self> {
        if !record_is_runtime_custody(record) {
            return None;
        }
        let listing_uri = record.listing_uri.as_deref()?;
        let listing_cid = record_listing_cid(record)?;
        let mint_id = record
            .content_security
            .get("mint_id")
            .and_then(Value::as_str)
            .and_then(|mint_id| {
                crate::protected_content_runtime::parse_mint_id_hex(mint_id).ok()
            })?;
        let listing = match crate::protected_content_runtime::load_runtime_custody_listing(
            data_dir, mint_id,
        ) {
            Ok(Some(listing)) => listing,
            Ok(None) => {
                tracing::warn!(
                    cid = %record.cid,
                    "library: a protected publication has no listing; its metadata folder is not shared"
                );
                return None;
            }
            Err(error) => {
                tracing::warn!(
                    cid = %record.cid,
                    %error,
                    "library: a protected publication's listing is unreadable; its metadata folder is not shared"
                );
                return None;
            }
        };
        if listing.origin.listing_uri() != Some(listing_uri)
            || listing.package.content_cid != record.cid
        {
            tracing::warn!(
                cid = %record.cid,
                "library: a protected publication's listing names another publication; its metadata folder is not shared"
            );
            return None;
        }
        Some(Self::of_package(listing_cid, &listing.package))
    }

    /// The artifact set of the listing package published at `listing_cid`.
    fn of_package(
        listing_cid: &str,
        package: &crate::protected_content_runtime::RuntimePortableListingPackage,
    ) -> Self {
        Self {
            content_cid: package.content_cid.clone(),
            listing_cid: listing_cid.to_string(),
            metadata_cid: package.metadata_cid.clone(),
        }
    }

    fn cids(self) -> BTreeSet<String> {
        BTreeSet::from([self.content_cid, self.listing_cid, self.metadata_cid])
    }
}

/// MEMBER-COPIES: the CIDs a pool member keeps for the listing package
/// published at `listing_cid`, the same set its creator's Home shares.
pub(crate) fn protected_listing_artifact_cids(
    listing_cid: &str,
    package: &crate::protected_content_runtime::RuntimePortableListingPackage,
) -> BTreeSet<String> {
    ProtectedListingArtifacts::of_package(listing_cid, package).cids()
}

fn set_published_index_entry(
    data_dir: &Path,
    principal_id: &str,
    record: &LibraryPublishRecord,
    active: bool,
) -> anyhow::Result<PublishedIndexWrite> {
    let key = published_index_key(principal_id, record);
    update_published_index(data_dir, |index| {
        if active {
            let entry = PublishedEntry::of(data_dir, principal_id, record);
            index.kept_for.note_entry(&entry);
            index.publications.insert(key, entry);
        } else {
            index.publications.remove(&key);
        }
    })
}

/// Who may read `cid` from this Home: `None` when no active publication
/// lists it, its file is gone or cannot be looked for, or the index cannot be
/// read.
#[derive(Default)]
pub(crate) struct PublishedAudience {
    pub(crate) any_peer: bool,
    /// The people whose publications list it; their contacts may read it.
    pub(crate) principals: BTreeSet<String>,
    /// The people who shared it with one contact each, and that contact.
    pub(crate) readers: Vec<person_share::Reader>,
}

impl PublishedAudience {
    /// Whether `principal_id` shares it with anybody.
    pub(crate) fn comes_from(&self, principal_id: &str) -> bool {
        self.principals.contains(principal_id)
            || (self.readers.iter()).any(|reader| reader.is_from(principal_id))
    }

    /// Whether `principal_id` shares it with their contact `profile_did`.
    pub(crate) fn admits(&self, principal_id: &str, profile_did: &str) -> bool {
        self.principals.contains(principal_id)
            || (self.readers.iter()).any(|reader| reader.is(principal_id, profile_did))
    }
}

pub(crate) fn published_cid_audience(data_dir: &Path, cid: &str) -> Option<PublishedAudience> {
    let _guard = PUBLISHED_INDEX_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = load_published_index(data_dir).ok()?;
    let mut audience = PublishedAudience::default();
    for entry in index
        .publications
        .values()
        .filter(|entry| entry.cids.contains(cid) && entry.has_its_file(data_dir))
    {
        audience.any_peer |= entry.any_peer;
        audience.principals.insert(entry.principal_id.clone());
    }
    let readers = index.people.into_values();
    audience.readers = readers
        .filter(|reader| reader.reads(cid) && reader.has_its_file(data_dir))
        .collect();
    (!audience.principals.is_empty() || !audience.readers.is_empty()).then_some(audience)
}

/// Every CID this Home's own publications name, from the published index
/// (rebuilt from the publish records at start). An index that cannot be read
/// is an error, so a caller never gives up a pin on a guess.
pub(crate) fn published_cids(data_dir: &Path) -> anyhow::Result<BTreeSet<String>> {
    let _guard = PUBLISHED_INDEX_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = load_published_index(data_dir)?;
    let people = index.people.into_values().map(|reader| reader.cid);
    let publications = index.publications.into_values();
    Ok((publications.flat_map(|entry| entry.cids))
        .chain(people)
        .collect())
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn cid_is_published_here(data_dir: &Path, cid: &str) -> bool {
    published_cid_audience(data_dir, cid).is_some()
}

/// Leaves the published CID index unreadable, as a damaged file would.
#[cfg(test)]
pub(crate) fn break_published_index_for_test(data_dir: &Path) {
    let path = published_index_path(data_dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"not a published index").unwrap();
}

/// Rewrites `object_uri`'s publish record as alpha.25 withdrew it after an
/// Undo: withdrawn, without the publication id it never knew, and with the
/// index left as it was.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn withdraw_as_alpha25_for_test(data_dir: &Path, principal_id: &str, object_uri: &str) {
    let mut record = read_publish_record(data_dir, principal_id, object_uri).unwrap();
    record.publication_id = None;
    record.unpublished_at = Some(record.published_at + 1);
    let root = crate::auth::principal_localhost_root(principal_id);
    write_runtime_json(
        data_dir,
        principal_id,
        &publish_record_uri(&root, object_uri),
        &record,
    )
    .unwrap();
}

/// Rebuilds the index at start from the publish records alone: an entry
/// stays only while an active record backs it, whatever wrote it. A record
/// an earlier release rewrote (for example a withdrawal after Undo, which
/// drops the publication id) therefore can't leave its old entry behind, and
/// a record this Runtime cannot read is not served until it can.
pub fn reconcile_published_cids(data_dir: &Path) {
    #[cfg(unix)]
    let result = crate::home_key_custody::HomeKeyVault::run_startup(
        data_dir,
        crate::home_key_custody::StartupTask::PublishedCids,
        rebuild_published_cids,
    );
    #[cfg(not(unix))]
    let result = rebuild_published_cids(data_dir);
    if let Err(err) = result {
        tracing::warn!(error = %err, "library: published CID index not reconciled");
    }
}

fn rebuild_published_cids(data_dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    if matches!(
        crate::HomeKeyVault::inspect(data_dir)?,
        crate::home_key_custody::HomeKeyState::LockedWrapped(_)
    ) {
        return Err(crate::home_key_custody::HomeLockedError.into());
    }
    // Startup runs on a blocking thread. Keep both Runtime and helper
    // writers out from the first record read until the index is durable.
    let _serialized = futures_lite::future::block_on(PUBLICATIONS.lock());
    try_update_published_index(data_dir, |index| {
        let principals: BTreeSet<String> = crate::auth::list_passkey_principals(data_dir)?
            .into_iter()
            .map(|principal| principal.principal_id)
            .collect();
        let mut publications = std::collections::BTreeMap::<_, PublishedEntry>::new();
        let mut people = std::collections::BTreeMap::new();
        for principal in &principals {
            let context = match LibraryContext::existing(data_dir, principal) {
                Ok(context) => context,
                Err(error) => {
                    tracing::warn!(%error, "library: skipping unresolved publish-record principal");
                    continue;
                }
            };
            people.extend(person_share::readers_of(data_dir, principal)?);
            for record in publish_records_in_context(data_dir, &context)? {
                if record_is_published(&record) {
                    let mut entry = PublishedEntry::of(data_dir, principal, &record);
                    let key = published_index_key(principal, &record);
                    if let Some(mut other) = publications.remove(&key) {
                        entry.file_uris.append(&mut other.file_uris);
                    }
                    publications.insert(key, entry);
                }
            }
        }
        index.publications = publications;
        index.people = people;
        // Shares of an earlier version are noted here for the first time.
        index.note_what_is_shared();
        Ok(())
    })?;
    Ok(())
}

/// Lists `cid` as published on this Home for any peer, as a test fixture's
/// holder does.
#[cfg(test)]
pub(crate) fn publish_cid_for_test(data_dir: &Path, cid: &str) {
    update_published_index(data_dir, |index| {
        index.publications.insert(
            format!("test:{cid}"),
            PublishedEntry {
                principal_id: "test".to_string(),
                cids: BTreeSet::from([cid.to_string()]),
                any_peer: true,
                metadata_cid: None,
                cover_checked_at: 0,
                file_uris: BTreeSet::new(),
            },
        );
    })
    .unwrap();
}

/// Lists `cid` as `principal_id`'s Library publication, for their contacts.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn publish_cid_for_contacts_for_test(data_dir: &Path, principal_id: &str, cid: &str) {
    update_published_index(data_dir, |index| {
        index.publications.insert(
            format!("test:{cid}"),
            PublishedEntry {
                principal_id: principal_id.to_string(),
                cids: BTreeSet::from([cid.to_string()]),
                any_peer: false,
                metadata_cid: None,
                cover_checked_at: 0,
                file_uris: BTreeSet::new(),
            },
        );
    })
    .unwrap();
}

/// Withdraws what `publish_cid_for_test` listed.
#[cfg(test)]
pub(crate) fn withdraw_cid_for_test(data_dir: &Path, cid: &str) {
    update_published_index(data_dir, |index| {
        index.publications.remove(&format!("test:{cid}"));
    })
    .unwrap();
}

#[cfg(all(test, unix))]
fn assert_withdrawal_locked(data_dir: &Path) -> anyhow::Result<()> {
    let other = std::fs::OpenOptions::new()
        .write(true)
        .open(published_index_path(data_dir).with_extension("lock"))?;
    assert!(matches!(
        other.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    Ok(())
}

fn remove_publish_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    object_uri: &str,
) -> anyhow::Result<()> {
    #[cfg(all(test, unix))]
    if take_move_gap(3) {
        assert_withdrawal_locked(data_dir)?;
    }
    let root = context.root().to_string();
    remove_runtime_file(data_dir, &publish_record_uri(&root, object_uri))
}

/// Whether the file of a plain share is gone, as when Home stopped between a
/// move and the new record. Library has no file there to stop sharing, so that
/// share has ended, whatever version or program took the file away. A
/// protected publication does not depend on its file.
#[cfg(unix)]
fn share_lost_its_file(data_dir: &Path, record: &LibraryPublishRecord) -> anyhow::Result<bool> {
    Ok(!record_is_runtime_custody(record) && !library_file_is_there(data_dir, &record.object_uri)?)
}

fn library_file_is_there(data_dir: &Path, uri: &str) -> anyhow::Result<bool> {
    let path =
        rooted_localhost_fs_path(data_dir, uri).ok_or_else(|| anyhow!("invalid Library path"))?;
    // A case-insensitive lookup can find a different file at the old URI.
    let relative = path.strip_prefix(data_dir)?;
    let found = HeldName::hold(data_dir, relative).and_then(|held| {
        if held.kind()? != Some(NameKind::File) {
            return Ok(false);
        }
        #[cfg(target_vendor = "apple")]
        let exact = held.path_on_disk()?.ends_with(relative);
        #[cfg(not(target_vendor = "apple"))]
        let exact = relative.file_name() == Some(held.name_on_disk()?.as_os_str());
        Ok(exact)
    });
    match found {
        Ok(there) => Ok(there),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// A file removed outside Library can leave its publication behind until
/// startup. End it before a new file takes the same name.
/// Returns whether the file was present, so a move can reserve that name
/// for the existing file even if it disappears while the source is read.
fn withdraw_missing_publication(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<bool> {
    if library_file_is_there(data_dir, uri)? {
        return Ok(true);
    }
    for share in person_share::of_file(data_dir, context, uri)? {
        person_share::end_missing(data_dir, context, share)?;
    }
    if !library_file_is_there(data_dir, &publish_record_uri(context.root(), uri))? {
        return Ok(false);
    }
    let record = read_publish_record_in_context(data_dir, context, uri)?;
    if record_is_published(&record) && !record_is_runtime_custody(&record) {
        remove_missing_publication(data_dir, context, uri)?;
    }
    Ok(false)
}

fn remove_missing_publication(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<()> {
    let _withdrawal = update_published_index(data_dir, |index| {
        index
            .publications
            .retain(|_, entry| !entry.file_uris.remove(uri) || !entry.file_uris.is_empty());
    })?;
    remove_publish_record_in_context(data_dir, context, uri)
}

/// Each of these files leaves the served list before its record, so a new file
/// at its place is not shared. Without a note the stored copy stays: it can
/// hold the only bytes of a file that is gone. Caller holds `PUBLICATIONS`.
#[cfg(unix)]
fn remove_records_without_a_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<()> {
    person_share::finish_moves(data_dir, context)?;
    for record in publish_records_in_context(data_dir, context)? {
        if record_is_published(&record)
            && matches!(share_lost_its_file(data_dir, &record), Ok(true))
        {
            remove_missing_publication(data_dir, context, &record.object_uri)?;
        }
    }
    person_share::end_without_a_file(data_dir, context)
}

/// A plain publication moves with its file on rename and move, so Unpublish
/// keeps control of it. Protected publications keep their records as before.
///
/// Only active records must leave the old index before the new write.
/// A withdrawn record can safely stay until the destination is durable.
/// Between the two records a note names the stored copy, so the next start
/// releases it when Home stops there. Contacts are served nothing from before
/// the file moves until its new record is there.
fn move_publish_record_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    from_uri: &str,
    to_uri: &str,
    move_file: impl FnOnce(bool) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let occupied = withdraw_missing_publication(data_dir, context, to_uri)?;
    let Ok(mut record) = read_publish_record_in_context(data_dir, context, from_uri) else {
        return move_file(occupied);
    };
    if record_is_runtime_custody(&record) {
        return move_file(occupied);
    }
    prepare_publication_replacement(data_dir, context, to_uri)?;
    let active = record_is_published(&record);
    let note_uri = record
        .stored_root
        .as_ref()
        .filter(|_| active)
        .map(|root| retained_note_uri(context, root));
    if let Some(note_uri) = &note_uri {
        note_stored_copy(data_dir, context, note_uri, &record)?;
    }
    let owner = context.principal_id();
    let _withdrawal = active
        .then(|| set_published_index_entry(data_dir, owner, &record, false))
        .transpose()?;
    if let Err(error) = move_file(occupied) {
        #[cfg(unix)]
        drop(_withdrawal);
        if active {
            if let Err(error) = set_published_index_entry(data_dir, owner, &record, true) {
                tracing::warn!(%error, "library: a share is served again after the next start");
            }
        }
        return Err(error);
    }
    if active {
        remove_publish_record_in_context(data_dir, context, from_uri)?;
    }
    #[cfg(unix)]
    drop(_withdrawal);
    stop_before_new_publish_record()?;
    record.object_uri = to_uri.to_string();
    if let Some(object_uri) = record.content_security.get_mut("object_uri") {
        *object_uri = Value::String(to_uri.to_string());
    }
    write_publish_record_in_context(data_dir, context, &record)?;
    if !active {
        remove_publish_record_in_context(data_dir, context, from_uri)?;
    }
    if let Some(note_uri) = &note_uri {
        drop_copy_note(data_dir, note_uri);
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// How many more times Library may reach for a file before Home "stops".
    static STOP_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Only that one step fails, and Home goes on.
    static STOP_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Once stopped, nothing more is done until the test takes the stop away.
#[cfg(test)]
fn stop_here_when_armed() -> anyhow::Result<()> {
    STOP_AFTER.with(|left| match left.get() {
        Some(0) => {
            if STOP_ONCE.get() {
                left.set(None);
            }
            bail!("Home stopped here")
        }
        some => {
            left.set(some.map(|left| left - 1));
            Ok(())
        }
    })
}

#[cfg(test)]
thread_local! {
    static MOVE_GAP: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn arm_move_gap(kind: u8) {
    MOVE_GAP.with(|gap| gap.set(kind));
}

#[cfg(test)]
fn take_move_gap(kind: u8) -> bool {
    MOVE_GAP.with(|gap| {
        gap.get() == kind && {
            gap.set(0);
            true
        }
    })
}

#[cfg(test)]
fn stop_before_new_publish_record() -> anyhow::Result<()> {
    if take_move_gap(1) {
        bail!("move publish stopped before the new record");
    }
    Ok(())
}

#[cfg(not(test))]
fn stop_before_new_publish_record() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
fn stop_before_publish_index() -> anyhow::Result<()> {
    if take_move_gap(2) {
        bail!("publish index stopped after the record");
    }
    Ok(())
}

#[cfg(not(test))]
fn stop_before_publish_index() -> anyhow::Result<()> {
    Ok(())
}

/// Refuses to delete `uri` (a file, or a folder and everything in it) while it
/// holds an active plain publication: Unpublish withdraws it first. The shares of
/// a file whose move was stopped follow it before the look, and count also when
/// they cannot. Caller holds `PUBLICATIONS`.
fn refuse_deleting_published_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri: &str,
) -> anyhow::Result<()> {
    context.guard_mutation()?;
    let waiting = person_share::finish_moves(data_dir, context)?;
    let records = plain_publish_records_in_context(data_dir, context)?;
    let published = records.iter().filter(|record| record_is_published(record));
    let shares = person_share::all(data_dir, context)?;
    let shared = shares.iter().map(|share| share.object_uri.as_str());
    let shared = shared.chain(waiting.iter().map(String::as_str));
    let uris = published.map(|record| record.object_uri.as_str());
    refuse_published_uris(uri, uris.chain(shared))
}

/// A document that an earlier release published from Documents keeps its name
/// and place until it is unpublished: Library shows Unpublish on that file. The
/// Runtime checks this, because the object helper cannot read what Documents keeps.
fn refuse_moving_published_document(
    data_dir: &Path,
    request: &ObjectProviderRequest,
) -> anyhow::Result<()> {
    let (ObjectProviderRequest::Rename { uri, .. }
    | ObjectProviderRequest::Move { uri, .. }
    | ObjectProviderRequest::Trash { uri, .. }) = request
    else {
        return Ok(());
    };
    let principal_id = request.principal_id();
    let root = crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?;
    let uri = clean_library_uri(root.localhost_root(), uri)?;
    if crate::documents::published_document_in(data_dir, principal_id, &uri)? {
        return Err(library_refusal(
            "document_published",
            say!("server.this_document_is_still_published_unpublish_it"),
        ));
    }
    Ok(())
}

fn refuse_published_uris<'a>(
    uri: &str,
    published: impl Iterator<Item = &'a str>,
) -> anyhow::Result<()> {
    let folder = format!("{uri}/");
    for object_uri in published {
        if object_uri == uri {
            return Err(library_refusal(
                "published_withdraw_first",
                say!("server.unpublish_this_file_before_deleting_it"),
            ));
        }
        if object_uri.starts_with(&folder) {
            return Err(library_refusal(
                "published_withdraw_first",
                say!("server.this_folder_has_published_files_unpublish"),
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
fn library_events(
    data_dir: &Path,
    principal_id: &str,
    uri_filter: Option<&str>,
    since: Option<u64>,
    limit: Option<usize>,
) -> anyhow::Result<Vec<LibraryEvent>> {
    let context = LibraryContext::existing(data_dir, principal_id)?;
    library_events_in_context(data_dir, &context, uri_filter, since, limit)
}

fn library_events_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    uri_filter: Option<&str>,
    since: Option<u64>,
    limit: Option<usize>,
) -> anyhow::Result<Vec<LibraryEvent>> {
    let uri_filter = uri_filter
        .map(|uri| clean_library_uri(context.root(), uri))
        .transpose()?;
    let limit = limit.unwrap_or(64).clamp(1, MAX_LIBRARY_EVENTS);
    let mut events = read_library_events_with_root_in_context(data_dir, context)?;
    events.retain(|event| {
        since.map(|since| event.at > since).unwrap_or(true)
            && uri_filter
                .as_deref()
                .map(|uri| library_event_matches_uri(event, uri))
                .unwrap_or(true)
    });
    if events.len() > limit {
        let keep_from = events.len() - limit;
        events.drain(0..keep_from);
    }
    Ok(events)
}

// Runtime and the object provider share a stable lock outside the protected
// root, even when one replaces the event log.
fn hold_library_events(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<std::fs::File> {
    let root = hex::encode(Sha256::digest(context.root().as_bytes()));
    let path = Path::new("ElastOS/SystemServices/Library").join(format!("events-{root}.lock"));
    let lock = HeldName::hold_making_folders(data_dir, &path)?.open_for_lock()?;
    lock.lock()?;
    Ok(lock)
}

fn append_library_event_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    op: &str,
    uri: &str,
    details: Value,
) -> anyhow::Result<LibraryEvent> {
    let _lock = hold_library_events(data_dir, context)?;
    let mut events = read_library_events_with_root_in_context(data_dir, context)?;
    let event = LibraryEvent {
        schema: LIBRARY_EVENT_SCHEMA.to_string(),
        event_id: library_event_id(op, uri, &details),
        op: op.to_string(),
        uri: uri.to_string(),
        at: now_ts(),
        details,
    };
    events.push(event.clone());
    if events.len() > MAX_LIBRARY_EVENTS {
        let keep_from = events.len() - MAX_LIBRARY_EVENTS;
        events.drain(0..keep_from);
    }
    write_library_events_with_root_in_context(data_dir, context, &events)?;
    library_event_notifier().notify_waiters();
    Ok(event)
}

fn read_library_events_with_root_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
) -> anyhow::Result<Vec<LibraryEvent>> {
    let root = context.root();
    let event_uri = library_event_log_uri(root);
    let event_path = rooted_localhost_fs_path(data_dir, &event_uri)
        .ok_or_else(|| anyhow!("invalid library event log path"))?;
    // `Path::exists` is not an `fs::` read. Tests record the stat here.
    #[cfg(test)]
    crate::auth::principal_object_io::record_read(data_dir, &event_path);
    if !event_path.exists() {
        return Ok(Vec::new());
    }
    let bytes = context.read(data_dir, &event_uri, &event_path)?;
    let text = String::from_utf8(bytes).context("library event log must be utf-8 jsonl")?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("invalid library event entry"))
        .collect()
}

fn write_library_events_with_root_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    events: &[LibraryEvent],
) -> anyhow::Result<()> {
    let root = context.root();
    let event_uri = library_event_log_uri(root);
    let event_path = rooted_localhost_fs_path(data_dir, &event_uri)
        .ok_or_else(|| anyhow!("invalid library event log path"))?;
    make_parent_folders(data_dir, &event_path)?;
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, event)?;
        bytes.push(b'\n');
    }
    context.write(data_dir, &event_uri, &event_path, &bytes, false)
}

/// Another text once an event was added to the Library of this root. It reads
/// no event.
pub(crate) fn library_event_stamp(data_dir: &Path, localhost_root: &str) -> String {
    let log = rooted_localhost_fs_path(data_dir, &library_event_log_uri(localhost_root));
    let Some(found) = log.and_then(|log| fs::metadata(log).ok()) else {
        return String::new();
    };
    let at = found.modified().ok();
    let at = at.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    format!("{}:{}", found.len(), at.unwrap_or_default().as_nanos())
}

/// Like [`library_event_stamp`], and also another text once the log was put in
/// the place of an earlier one of the same size and time.
pub(crate) fn library_event_log_state(data_dir: &Path, localhost_root: &str) -> String {
    let log = rooted_localhost_fs_path(data_dir, &library_event_log_uri(localhost_root));
    let Some(found) = log.and_then(|log| fs::metadata(log).ok()) else {
        return String::new();
    };
    let at = found.modified().ok();
    let at = at.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let state = format!("{}:{}", found.len(), at.unwrap_or_default().as_nanos());
    #[cfg(unix)]
    let state = {
        use std::os::unix::fs::MetadataExt as _;
        format!(
            "{state}:{}:{}:{}:{}",
            found.dev(),
            found.ino(),
            found.ctime(),
            found.ctime_nsec()
        )
    };
    state
}

fn library_event_log_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/.AppData/LocalHost/.Runtime/Library/events.jsonl")
}

fn library_event_id(op: &str, uri: &str, details: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(now_nanos().to_be_bytes());
    hasher.update(op.as_bytes());
    hasher.update(uri.as_bytes());
    hasher.update(details.to_string().as_bytes());
    let digest = hasher.finalize();
    format!("library:event:{}", hex::encode(&digest[..16]))
}

fn library_event_matches_uri(event: &LibraryEvent, uri: &str) -> bool {
    uri_matches_filter(&event.uri, uri)
        || [
            "old_uri",
            "original_uri",
            "source_uri",
            "trash_uri",
            "target_uri",
        ]
        .into_iter()
        .any(|field| {
            event
                .details
                .get(field)
                .and_then(Value::as_str)
                .map(|value| uri_matches_filter(value, uri))
                .unwrap_or(false)
        })
        || event
            .details
            .get("object")
            .and_then(|object| object.get("uri"))
            .and_then(Value::as_str)
            .map(|value| uri_matches_filter(value, uri))
            .unwrap_or(false)
}

fn uri_matches_filter(uri: &str, filter: &str) -> bool {
    uri == filter
        || uri
            .strip_prefix(filter.trim_end_matches('/'))
            .is_some_and(|rest| rest.starts_with('/'))
}

fn directory_revision(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<String> {
    let LibraryTarget { path, uri, .. } = target;
    let mut hasher = Sha256::new();
    hasher.update(uri.as_bytes());
    let is_trash = is_trash_root_uri(&target.localhost_root, uri);
    if path.exists() {
        #[cfg(test)]
        crate::auth::principal_object_io::record_raw_read(path);
        for entry in held(data_dir, path)?.entries()? {
            hasher.update(entry.name.to_string_lossy().as_bytes());
            // A disk may call a later item in Trash the same. Its note does not.
            if is_trash {
                let item = format!("{uri}/{}", entry.name.to_string_lossy());
                hasher.update(numbered_in_trash(data_dir, context, &item, String::new()));
            }
            hasher.update(entry.size.to_be_bytes());
            // Seconds do not tell a later item from an earlier one with its name.
            if let Some((number, _, (seconds, nanos))) = entry.mark.map(|mark| mark.written()) {
                hasher.update(format!(":{number}:{seconds}:{nanos}").as_bytes());
            } else if let Some(modified) = entry.modified {
                hasher.update(modified.to_be_bytes());
            }
        }
    }
    Ok(format!("rev:{}", hex::encode(hasher.finalize())))
}

fn system_time_secs(time: Option<SystemTime>) -> Option<u64> {
    time.and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// Content type for one Library object name.
///
/// The `video/*` and `audio/*` arms are load-bearing beyond metadata: they are
/// the dispatch gate `library_publish` uses to route protected publishing to
/// the ffmpeg-backed media provider instead of the EPC1 object path, so a
/// media container missing here would be sealed as an object rather than
/// transcoded (and, until the object open/read path lands, could not be opened
/// at all). The media extensions are therefore taken from the provider's own
/// accepted input rather than guessed: `capsules/media-provider/src/lib.rs`
/// imposes no container restriction of its own (it runs `ffprobe`/`ffmpeg`
/// over a generic `-i input.bin` and only requires a video stream), so the set
/// below is ffmpeg's own container registry — the "Common extensions" line of
/// `ffmpeg -h demuxer=<name>` / `ffmpeg -h muxer=<name>` (ffmpeg 7.1.1) for the
/// A/V container formats. Image-only extensions that ffmpeg's `mov` demuxer
/// also claims (`avif`, `heic`, `heif`) are deliberately NOT treated as media.
/// The kind of a file by its name, as Library shows it.
pub(crate) fn media_type_for_name(name: &str) -> &'static str {
    mime_for_name(name)
}

fn mime_for_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    // Two-part suffix: checked before the single-extension table below.
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return "application/gzip";
    }
    let Some((_, extension)) = lower.rsplit_once('.') else {
        return "application/octet-stream";
    };
    match extension {
        "md" | "txt" => "text/plain",
        "html" => "text/html",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "tar" => "application/x-tar",
        "zip" => "application/zip",
        // Video containers (ffmpeg demuxers: mov, m4v, matroska, webm, ogg,
        // avi, flv, mpeg, mpegts, asf, vob).
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "3gp" | "3g2" => "video/3gpp",
        "mkv" | "mk3d" => "video/x-matroska",
        "webm" => "video/webm",
        // `ogv` is ffmpeg's `ogg` demuxer, the same one `ogg`/`oga` below
        // already route to the media path; it was publishable before the
        // media allowlist landed and is restored here.
        "ogv" => "video/ogg",
        // `asf` is ffmpeg's `asf` demuxer -- literally the same demuxer
        // `wmv` below already routes to the media path, so the provider
        // demonstrably handles it.
        "asf" => "video/x-ms-asf",
        "avi" => "video/x-msvideo",
        "flv" | "f4v" => "video/x-flv",
        "mpg" | "mpeg" | "vob" => "video/mpeg",
        "ts" | "m2t" | "m2ts" | "mts" => "video/mp2t",
        "wmv" => "video/x-ms-wmv",
        // Audio containers (ffmpeg demuxers: mp3, mov, aac, wav, flac, ogg,
        // opus, oga, matroska, asf). Audio follows the media path too: it is
        // transcoded to an fMP4 audio rendition rather than sealed as an
        // object.
        "mp3" | "mp2" | "m2a" | "mpa" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "mka" => "audio/x-matroska",
        "wma" => "audio/x-ms-wma",
        _ => "application/octet-stream",
    }
}

/// What this Home has installed and switched on for files. To find it out,
/// Home reads the description of every installed app. One answer asks once,
/// however many files are in it.
struct HomeOffers<'a> {
    data_dir: &'a Path,
    apps: std::cell::OnceCell<Vec<crate::api::browser_capsules::LaunchableBrowserCapsule>>,
    protects: std::cell::OnceCell<bool>,
}

impl<'a> HomeOffers<'a> {
    fn new(data_dir: &'a Path) -> Self {
        Self {
            data_dir,
            apps: Default::default(),
            protects: Default::default(),
        }
    }

    fn viewers(&self, name: &str) -> Vec<LibraryViewerOption> {
        // Viewer shows what no app has for its own.
        let shown = crate::file_viewer::opens(name).then_some(crate::file_viewer::FILE_VIEWER_APP);
        viewer_ids_for_name(name)
            .into_iter()
            .chain(shown)
            .filter_map(|id| self.viewer(id))
            .collect()
    }

    fn viewer(&self, id: &str) -> Option<LibraryViewerOption> {
        let installed = || {
            #[cfg(test)]
            APP_LISTS_READ.set(APP_LISTS_READ.get() + 1);
            crate::api::browser_capsules::list_launchable_browser_capsules(self.data_dir)
        };
        (self.apps.get_or_init(installed).iter())
            .find(|app| app.name == id && app.role == elastos_common::CapsuleRole::Viewer)
            .map(|app| LibraryViewerOption {
                id: app.name.clone(),
                label: viewer_label(&app.name).to_string(),
                description: app.description.clone(),
                default: true,
            })
    }

    fn protects(&self) -> bool {
        let read = || crate::protected_content_runtime::protected_content_enabled(self.data_dir);
        *self.protects.get_or_init(read)
    }
}

#[cfg(test)]
thread_local! {
    static APP_LISTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn viewer_options_for_name(data_dir: &Path, name: &str) -> Vec<LibraryViewerOption> {
    HomeOffers::new(data_dir).viewers(name)
}

/// The fence test writes this key. That file does not spell the product name.
#[cfg(all(test, not(elastos_unsupported_os_check)))]
pub(crate) use crate::protected_content_runtime::ENABLED_CONFIG_KEY as PROTECT_HOST_CONFIG_KEY;

/// Fill `viewer`, `viewers`, and the `protect` capability on library objects
/// the fenced object helper returned.
///
/// The helper's roots are `ElastOS/System`, `Users`, `UsersAI`, and
/// `ElastOS/SystemServices/Library` (published-CID index and event locks). It does not
/// receive `components.json`, `capsules`, or `config.toml`. The Runtime reads
/// those three and writes only these fields. It also takes `publish` away where the release
/// has nobody to share with. Every other `LibraryObject` field stays the helper's: `schema`, `uri`,
/// `name`, `kind`, `mime`, `size`, `created_at`, `modified_at`, `revision`, `thumbnail_uri`, `availability`,
/// `blocked_reason`, `content_cid`, `published_cid`, `metadata`, `published`, `publication` and `shared`.
pub fn fill_fenced_library_fields(data_dir: &Path, value: &mut Value) {
    fill_fenced_fields(&HomeOffers::new(data_dir), value);
    crate::release_left_out::without_sharing(data_dir, value);
}

fn fill_fenced_fields(offers: &HomeOffers<'_>, value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                fill_fenced_fields(offers, item);
            }
        }
        Value::Object(map) => {
            match map.get("schema").and_then(Value::as_str) {
                Some(LIBRARY_OBJECT_SCHEMA) => fill_one_fenced_library_object(offers, map),
                Some(search::FOUND_SCHEMA)
                    if map.get("kind").and_then(Value::as_str) == Some("file") =>
                {
                    let name = map.get("name").and_then(Value::as_str).unwrap_or_default();
                    let viewers = offers.viewers(name);
                    write_viewer_fields(map, &viewers);
                }
                Some(LIBRARY_ARCHIVE_PREVIEW_ENTRY_SCHEMA) => {
                    fill_archive_preview_viewers(offers, map);
                }
                _ => {}
            }
            for child in map.values_mut() {
                fill_fenced_fields(offers, child);
            }
        }
        _ => {}
    }
}

fn write_viewer_fields(map: &mut serde_json::Map<String, Value>, viewers: &[LibraryViewerOption]) {
    if viewers.is_empty() {
        map.remove("viewer");
        map.remove("viewers");
    } else {
        map.insert("viewer".to_string(), json!(viewers[0].id));
        map.insert("viewers".to_string(), json!(viewers));
    }
}

fn fill_archive_preview_viewers(offers: &HomeOffers<'_>, map: &mut serde_json::Map<String, Value>) {
    let path = map
        .get("entry")
        .and_then(|entry| entry.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let viewers = offers.viewers(&path);
    if let Some(entry) = map.get_mut("entry").and_then(Value::as_object_mut) {
        // The unfenced preview always has `viewers`, including an empty list.
        entry.insert("viewers".to_string(), json!(viewers));
    }
}

fn fill_one_fenced_library_object(
    offers: &HomeOffers<'_>,
    map: &mut serde_json::Map<String, Value>,
) {
    let name = map
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if is_webspace_uri(name.trim_end_matches('/')) {
        return;
    }
    let viewers = offers.viewers(&name);
    write_viewer_fields(map, &viewers);
    let file = map.get("kind").and_then(Value::as_str) == Some("file");
    let published = map.get("published").and_then(Value::as_bool) == Some(true);
    let blocked = map.get("blocked_reason").is_some();
    let can_publish = map
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some("publish")));
    if file && !published && !blocked && can_publish && offers.protects() {
        if let Some(caps) = map.get_mut("capabilities").and_then(Value::as_array_mut) {
            if !caps.iter().any(|cap| cap.as_str() == Some("protect")) {
                caps.push(json!("protect"));
            }
        }
    }
}

fn viewer_ids_for_name(name: &str) -> Vec<&'static str> {
    let lower = name.to_lowercase();
    if archive_family_for_name(&lower).is_some() {
        vec!["archive-manager"]
    } else if lower.ends_with(".md") || lower.ends_with(".txt") {
        vec!["documents"]
    } else if lower.ends_with(".gba") {
        vec!["gba-emulator"]
    } else if [".cbz", ".epub", ".glb", ".obj", ".stl"]
        .iter()
        .any(|it| lower.ends_with(it))
    {
        vec!["media-viewer"]
    } else {
        Vec::new()
    }
}

fn viewer_label(id: &str) -> &str {
    match id {
        "documents" => "Documents",
        "gba-emulator" => "GBA Emulator",
        "archive-manager" => "Archive",
        "media-viewer" => "Media Viewer",
        crate::file_viewer::FILE_VIEWER_APP => "Viewer",
        _ => id,
    }
}

fn provider_ok(data: Value) -> Value {
    json!({
        "status": "ok",
        "data": data,
    })
}

fn provider_error(code: &str, message: &str) -> Value {
    json!({
        "status": "error",
        "code": code,
        "message": message,
    })
}

/// The `message` a caller receives when the error's own text would show a
/// local file path or a raw OS or parse error.
const LIBRARY_INTERNAL_ERROR_MESSAGE: &str =
    say!("server.library_request_failed_on_this_runtime_the");

/// The cause of a failure, from the confined helper to Home. The helper has no
/// log of its own.
const FAILURE_CAUSE: &str = "_failure_cause";
const MAX_FAILURE_CAUSE_CHARS: usize = 2_000;

/// Writes the helper's cause to the Runtime log, on one line, and takes it out
/// of the answer, so no caller receives it.
fn log_failure_cause(answer: &mut Value) {
    let cause = answer
        .as_object_mut()
        .and_then(|answer| answer.remove(FAILURE_CAUSE));
    if let Some(cause) = cause.as_ref().and_then(Value::as_str) {
        let cause: String = cause.chars().take(MAX_FAILURE_CAUSE_CHARS).collect();
        let cause = crate::auth::printable_text(&cause);
        tracing::warn!("Library request failed: {cause}");
    }
}

/// Error envelope for a failed provider request. `message` is the outermost
/// error's own sentence, with the refusal code and reason when there is one.
/// When that sentence names an absolute local path, or is itself a raw OS or
/// parse error, the caller gets one fixed sentence instead. The cause chain
/// beneath it goes to the Runtime log only, never to the caller.
fn provider_error_from(code: &str, error: &anyhow::Error) -> Value {
    #[cfg(unix)]
    if error.is::<crate::home_key_custody::HomeLockedError>() {
        return provider_error("home_locked", "home_locked");
    }
    let refusal = find_library_refusal(error);
    let text = error.to_string();
    let hidden = hides_a_local_path(&text) || is_raw_fault(error);
    let message = if hidden && is_full_disk(error) {
        FULL_DISK_MESSAGE
    } else if hidden {
        LIBRARY_INTERNAL_ERROR_MESSAGE
    } else {
        text.as_str()
    };
    let mut response = provider_error(refusal.map_or(code, |refusal| refusal.code), message);
    if hidden || error.chain().nth(1).is_some() {
        if elastos_identity::object_helper_process() {
            response[FAILURE_CAUSE] = Value::String(format!("{error:#}"));
        } else {
            tracing::warn!("Library request failed: {error:#}");
        }
    }
    attach_typed_library_error(&mut response, error);
    if let Some(reason) = refusal.and_then(|refusal| refusal.reason) {
        response["reason"] = Value::String(reason.to_string());
    }
    response
}

#[cfg(test)]
pub(crate) fn provider_error_from_for_test(error: &anyhow::Error) -> Value {
    provider_error_from("library_error", error)
}

fn attach_typed_library_error(response: &mut Value, error: &anyhow::Error) {
    // The typed error's own sentence. It is product text for the caller.
    // A generic cause chain stays in the Runtime log.
    let mut typed_sentence = quorum_listing::attach_handoff_recovery(response, error);
    if let Some(blocked) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyCreatorMintBlocked>()
    {
        response["creator_mint"] = blocked.as_json();
        typed_sentence = Some(blocked.to_string());
    }
    // An attempt that cannot continue as it stands. Refused, and answered by
    // Start over: the field is what tells an app to offer it.
    if let Some(conflict) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyAttemptConflict>()
    {
        response["attempt_conflict"] = conflict.as_json();
        if let Some(failure) = conflict.media_failure() {
            response["media_preparation"] = json!({"reason": failure.code()});
        }
        typed_sentence = Some(conflict.to_string());
    }
    if let Some(unusable) = error
        .downcast_ref::<crate::protected_content_runtime::RuntimeCustodyWalletDefaultUnusable>(
    ) {
        response["wallet_default"] = unusable.as_json();
        typed_sentence = Some(unusable.to_string());
    }
    // A mint bound to an account the wallet no longer defaults to. Its own key,
    // not `wallet_default`: the default here is fine, and an app that conflated
    // the two would tell the creator to set a default they have already set.
    if let Some(drift) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyCreatorWalletDrift>()
    {
        response["wallet_drift"] = drift.as_json();
        typed_sentence = Some(drift.to_string());
    }
    // A waiting state, not a failure. Carried as data so an app stops deciding
    // control flow by matching the word "pending" in a sentence written for a
    // person to read.
    if let Some(pending) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyEffectPending>()
    {
        response["effect_pending"] = pending.as_json();
        typed_sentence = Some(pending.to_string());
    }
    // The buy twin of `open_progress`. A purchase is a sequence of waits, and
    // an app has to tell "approve this in your wallet" from "the network is
    // confirming it" from "you declined". All three arrived as one sentence
    // that Marketplace then dropped, so a purchase in progress read as a
    // purchase that had failed.
    if let Some(progress) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyBuyProgress>()
    {
        response["buy_progress"] = progress.as_json();
        typed_sentence = Some(progress.to_string());
    }
    // A market buy refused before anything was raised (§5.3). Its typed code
    // replaces the generic one: `code` is the field Marketplace branches on,
    // and `terms_changed` carries the offer the buyer has to decide on anew.
    if let Some(refusal) = error.downcast_ref::<crate::api::gateway::RuntimeMarketBuyRefusal>() {
        refusal.project_onto(response);
    }
    // An item whose pool this Home cannot reach (Plan B T4.7): the page says
    // so from `code` rather than reporting a failure.
    if crate::protected_content_runtime::RuntimeCustodyElsewhere::is(error) {
        response["code"] = Value::String(
            crate::protected_content_runtime::RuntimeCustodyElsewhere::CODE.to_string(),
        );
    }
    // Plan B T4.5 (C3): a pool session at its end. The Player or Reader
    // keeps its place and runs the open once, from `code`.
    if crate::protected_content_runtime::RuntimeCustodyPoolSessionRenewalRequired::is(error) {
        response["code"] = Value::String(
            crate::protected_content_runtime::RuntimeCustodyPoolSessionRenewalRequired::CODE
                .to_string(),
        );
    }
    // OPEN-LOOP F2: a pool open that failed after the Wallet signed. The
    // Player or Reader offers Retry and opens nothing on its own, from `code`.
    if crate::protected_content_runtime::RuntimeCustodyPoolContentUnavailable::is(error) {
        response["code"] = Value::String(
            crate::protected_content_runtime::RuntimeCustodyPoolContentUnavailable::CODE
                .to_string(),
        );
    }
    // J3-F10 (D6): a pool read that got no part before the session's end.
    // The Player asks it again a few times on a short backoff, from `code`.
    if crate::protected_content_runtime::RuntimeCustodyPoolReadUnavailable::is(error) {
        response["code"] = Value::String(
            crate::protected_content_runtime::RuntimeCustodyPoolReadUnavailable::CODE.to_string(),
        );
    }
    // A download refused for a reason a person can act on: the page says
    // what is missing from `code`.
    if let Some(refusal) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyDownloadRefusal>()
    {
        response["code"] = Value::String(refusal.code().to_string());
    }
    // The opposite of pending: an approval that is finished and did not
    // succeed. Its own key, so an app polling for completion can tell "stop
    // waiting" from "keep waiting" without reading either sentence.
    if let Some(closed) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyApprovalClosed>()
    {
        response["approval_closed"] = closed.as_json();
        typed_sentence = Some(closed.to_string());
    }
    // How far an open has got. A viewer reads `resumable` here to choose
    // between waiting for the person's Wallet approval and offering them a
    // retry, so that choice stops depending on the words in `message`.
    if let Some(progress) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyOpenProgress>()
    {
        response["open_progress"] = progress.as_json();
        typed_sentence = Some(progress.to_string());
    }
    // A mint whose metadata did not reach the public IPFS store, so no
    // approval was raised: the typed code says why, and its progress names
    // the `public_metadata` stage that failed.
    if let Some(failure) =
        error.downcast_ref::<crate::public_metadata_publisher::PublicMetadataFailure>()
    {
        response["public_metadata"] = failure.as_json();
        typed_sentence = Some(failure.to_string());
    }
    // STAB-33: a pool node refused the mint's key share for its host storage.
    // Creator names the pool and the host action, and offers the publish again.
    if let Some(refused) =
        error.downcast_ref::<crate::protected_content_runtime::RuntimeCustodyMintPoolNodeRefused>()
    {
        response["pool_node_refused"] = refused.as_json();
        typed_sentence = Some(refused.to_string());
    }
    if let Some(sentence) = typed_sentence {
        if !sentence.is_empty() && !hides_a_local_path(&sentence) {
            response["detail"] = Value::String(sentence);
        }
    }
}

fn provider_error_with_detail(code: &str, error: &anyhow::Error, detail: String) -> Value {
    let text = error.to_string();
    let hidden = hides_a_local_path(&text) || is_raw_fault(error);
    if hidden || error.chain().nth(1).is_some() {
        if crate::protected_content_runtime::is_expected_wait(error) {
            tracing::debug!("Library request is waiting: {error:#}");
        } else {
            tracing::warn!("Library request failed: {error:#}");
        }
    }
    let message = if hidden {
        LIBRARY_INTERNAL_ERROR_MESSAGE
    } else {
        text.as_str()
    };
    let mut response = provider_error(code, message);
    if !detail.is_empty() && !hides_a_local_path(&detail) {
        response["detail"] = Value::String(detail);
    }
    attach_typed_library_error(&mut response, error);
    response
}

/// The error envelope for any object request; for a Marketplace buy (`buy`,
/// `buy_offer`) with every account address taken out of the text (R31).
fn marketplace_buy_error_from(marketplace_buy: bool, error: &anyhow::Error) -> Value {
    if !marketplace_buy {
        return provider_error_from("library_error", error);
    }
    // R42: the whole cause chain is redacted before it is bounded, so the
    // bound can never cut an address into a run too short to be recognised.
    let detail = bounded_error_detail(redact_evm_address_runs(&error_cause_chain(error)));
    let mut response = provider_error_with_detail("library_error", error, detail);
    redact_account_addresses(&mut response);
    response
}

/// The cause chain beneath the outermost error, outermost first.
fn error_cause_chain(error: &anyhow::Error) -> String {
    error
        .chain()
        .skip(1)
        .map(|cause| cause.to_string())
        .collect::<Vec<_>>()
        .join(" <- ")
}

/// `detail` bounded to 1024 bytes, cut on a character boundary.
fn bounded_error_detail(mut detail: String) -> String {
    const MAX_DETAIL_BYTES: usize = 1024;
    if detail.len() > MAX_DETAIL_BYTES {
        detail.truncate(detail.floor_char_boundary(MAX_DETAIL_BYTES));
    }
    detail
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn home_file_picker_lists_only_visible_files_in_the_active_principal_root() {
        use super::{file_picker_entries, file_picker_target};
        let dir = tempfile::tempdir().unwrap();
        let owner = "did:key:z6MkPickerOwner";
        let other = "did:key:z6MkPickerOther";
        for id in [owner, other] {
            crate::auth::store_test_human_principal(dir.path(), id);
        }
        let (_, owner_root) = file_picker_target(dir.path(), owner, "").unwrap();
        let (_, other_root) = file_picker_target(dir.path(), other, "").unwrap();
        std::fs::create_dir_all(owner_root.join("Documents")).unwrap();
        std::fs::create_dir_all(other_root.join("Documents")).unwrap();
        let foreign = other_root.join("Documents/private.txt");
        std::fs::write(&foreign, "private").unwrap();
        std::fs::write(owner_root.join("Documents/choice.txt"), "choice").unwrap();
        std::fs::write(owner_root.join("Documents/.hidden"), "hidden").unwrap();
        std::os::unix::fs::symlink(foreign, owner_root.join("Documents/link.txt")).unwrap();

        let rows = file_picker_entries(dir.path(), owner, "Documents", 0).unwrap();
        assert_eq!(
            rows["entries"],
            serde_json::json!([
                { "name": "choice.txt", "uri": "Documents/choice.txt", "directory": false }
            ])
        );
        for rejected in [
            "Documents/../private.txt",
            "Documents/link.txt",
            "Documents/*",
            ".AppData/keys",
        ] {
            assert!(
                file_picker_target(dir.path(), owner, rejected).is_err(),
                "{rejected}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn home_file_picker_puts_a_name_with_an_accent_beside_its_letter() {
        use super::{file_picker_entries, file_picker_target};
        let dir = tempfile::tempdir().unwrap();
        let owner = "did:key:z6MkPickerAccents";
        crate::auth::store_test_human_principal(dir.path(), owner);
        let (_, root) = file_picker_target(dir.path(), owner, "").unwrap();
        let documents = root.join("Documents");
        std::fs::create_dir_all(&documents).unwrap();
        for name in ["Zebra.txt", "Äpfel.txt", "Birne.txt", "日本.txt"] {
            std::fs::write(documents.join(name), name).unwrap();
        }
        let page = file_picker_entries(dir.path(), owner, "Documents", 0).unwrap();
        let rows = page["entries"].as_array().unwrap();
        let listed: Vec<_> = rows
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, ["Äpfel.txt", "Birne.txt", "Zebra.txt", "日本.txt"]);
        assert!(rows.iter().all(|row| row["uri"].is_string()), "{page}");
    }

    /// Forty files and a folder, over three pages: in the order of their names,
    /// forwards and back. A name that cannot be shared is there and says so.
    #[cfg(unix)]
    #[test]
    fn home_file_picker_pages_through_a_folder_in_the_order_of_names() {
        use super::{file_picker_entries, file_picker_target};
        let dir = tempfile::tempdir().unwrap();
        let owner = "did:key:z6MkPickerPages";
        crate::auth::store_test_human_principal(dir.path(), owner);
        let (_, root) = file_picker_target(dir.path(), owner, "").unwrap();
        let documents = root.join("Documents");
        std::fs::create_dir_all(documents.join("zoo")).unwrap();
        // Neither made in the order of their names nor all in small letters.
        let mut names: Vec<String> = (0..38).map(|n| format!("note {n:02}.txt")).collect();
        names.extend(["Invoice #12.pdf".into(), "Zebra.txt".into()]);
        for name in names.iter().rev() {
            std::fs::write(documents.join(name), name).unwrap();
        }
        std::fs::write(documents.join(".hidden"), "hidden").unwrap();
        names.sort_by_key(|name| name.to_lowercase());
        names.insert(0, "zoo".into());

        let (mut shown, mut starts, mut start) = (Vec::new(), Vec::new(), Some(0));
        while let Some(at) = start {
            let page = file_picker_entries(dir.path(), owner, "Documents", at).unwrap();
            let before = page["previous"].as_u64();
            assert_eq!(before, starts.last().map(|at| u64::from(*at)), "{page}");
            starts.push(at);
            shown.extend(page["entries"].as_array().unwrap().clone());
            start = page["next"].as_u64().map(|next| next as u16);
        }
        assert_eq!(starts, [0, 16, 32]);
        let listed: Vec<_> = shown
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, names);
        for row in shown {
            let name = row["name"].as_str().unwrap();
            let shared = format!("Documents/{name}");
            let can = file_picker_target(dir.path(), owner, &shared).is_ok();
            assert_eq!(can, !name.contains('#'), "{name}");
            assert_eq!(row["uri"], serde_json::json!(can.then_some(shared)));
            assert_eq!(row["directory"], name == "zoo");
        }
        // The folder became smaller meanwhile: an empty page still leads back.
        let page = file_picker_entries(dir.path(), owner, "Documents", 64).unwrap();
        assert_eq!(page["entries"], serde_json::json!([]));
        assert_eq!(page["previous"], 48);
        assert!(page["next"].is_null(), "{page}");
    }

    /// Home's own window for choosing shows this person's pictures, and says of
    /// anything else only that there is a file.
    #[cfg(unix)]
    #[test]
    fn homes_window_for_choosing_shows_only_the_persons_own_pictures() {
        use super::{file_picker_picture, file_picker_target};
        let dir = tempfile::tempdir().unwrap();
        let owner = "did:key:z6MkPickerOwner";
        crate::auth::store_test_human_principal(dir.path(), owner);
        let (_, root) = file_picker_target(dir.path(), owner, "").unwrap();
        std::fs::create_dir_all(root.join("Pictures")).unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
        std::fs::write(root.join("Pictures/cake.png"), &png).unwrap();
        // The name of a file does not make it a picture.
        std::fs::write(root.join("Pictures/page.png"), b"<svg onload='x()'>").unwrap();
        let secret = dir.path().join("secret.png");
        std::fs::write(&secret, &png).unwrap();
        std::os::unix::fs::symlink(&secret, root.join("Pictures/link.png")).unwrap();
        let picture = |name: &str| file_picker_picture(dir.path(), owner, name);
        assert_eq!(
            picture("Pictures/cake.png").unwrap(),
            Some(("image/png", png))
        );
        assert_eq!(picture("Pictures/page.png").unwrap(), None);
        assert_eq!(picture("Pictures").unwrap(), None);
        for refused in [
            "Pictures/link.png",
            "../secret.png",
            "Pictures/none.png",
            ".AppData/a",
        ] {
            assert!(picture(refused).is_err(), "{refused}");
        }
    }

    /// A minted item must land on the shelf its own kind lives on, and every
    /// shelf named here must be reachable from the sidebar -- an item filed
    /// into a folder that is not a Library root is an item the creator cannot
    /// get to.
    #[test]
    fn minted_items_are_filed_by_kind_onto_reachable_shelves() {
        for (mime, expected) in [
            ("image/png", "Pictures"),
            ("IMAGE/JPEG", "Pictures"),
            ("video/mp4", "Videos"),
            ("audio/mpeg", "Music"),
            ("  audio/aac  ", "Music"),
            ("application/pdf", "Documents"),
            ("text/plain", "Documents"),
            ("", "Documents"),
        ] {
            let folder = super::library_folder_for_mime(mime);
            assert_eq!(folder, expected, "mime={mime}");
            let dir = tempfile::tempdir().unwrap();
            let human = crate::auth::PrincipalKind::Human;
            crate::auth::r4_fixture::store(dir.path(), human);
            let context = crate::object_store::LibraryContext::existing(
                dir.path(),
                crate::auth::r4_fixture::principal_id(human),
            )
            .unwrap();
            let roots = super::library_roots_in_context(dir.path(), &context).unwrap();
            assert!(
                roots
                    .iter()
                    .any(|root| root.uri.ends_with(&format!("/{folder}"))),
                "{folder} must be a Library root, or a {mime} mint lands out of reach"
            );
        }
    }

    /// The capsule drops the source extension (its own `.ddrm` names the kind
    /// of item it is) and never lets a name escape its folder.
    #[test]
    fn capsule_names_drop_the_source_extension_and_cannot_traverse() {
        for (display_name, expected) in [
            ("holiday.jpeg", "holiday"),
            ("report.final.pdf", "report.final"),
            ("no-extension", "no-extension"),
            ("../../etc/passwd", "passwd"),
            ("..", "protected-content"),
            (".hidden", ".hidden"),
            ("", "protected-content"),
        ] {
            let base = super::runtime_custody_capsule_base_name(display_name);
            assert_eq!(base, expected, "display_name={display_name}");
            assert!(!base.contains('/'), "display_name={display_name}");
        }
    }

    #[test]
    fn viewer_ids_for_name_only_names_installed_capsule_ids() {
        for name in ["clip.mp4", "photo.png", "photo.jpg", "art.gif", "song.mp3"] {
            assert!(
                super::viewer_ids_for_name(name).is_empty(),
                "{name} must not name a phantom viewer"
            );
        }
        assert_eq!(super::viewer_ids_for_name("notes.md"), vec!["documents"]);
        // Documents shows text only; a PDF opens in Viewer (`file_viewer::opens`).
        assert!(super::viewer_ids_for_name("paper.pdf").is_empty());
        assert_eq!(super::viewer_ids_for_name("game.gba"), vec!["gba-emulator"]);
        for name in ["story.epub", "Comic 1.CBZ", "box.stl", "box.obj", "box.glb"] {
            assert_eq!(super::viewer_ids_for_name(name), vec!["media-viewer"]);
        }
        assert_eq!(
            super::viewer_ids_for_name("bundle.zip"),
            vec!["archive-manager"]
        );
    }

    #[test]
    fn marketplace_buy_errors_redact_every_account_address() {
        let address = "0x19E7e376E7C213B7E7e7e46cc70A5dD086DAff2A";
        let error = anyhow::anyhow!("insufficient funds: address {address} have 0")
            .context("Runtime custody purchase is unavailable");
        let redacted = super::marketplace_buy_error_from(true, &error);
        assert_eq!(
            redacted["detail"],
            "insufficient funds: address 0x\u{2026} have 0"
        );
        assert_eq!(
            redacted["message"],
            "Runtime custody purchase is unavailable"
        );
        // Another op keeps the cause in the Runtime log. The response has no detail.
        let plain = super::marketplace_buy_error_from(false, &error);
        assert!(plain.get("detail").is_none());
        assert!(!plain["message"].as_str().unwrap_or("").contains(address));
        // Short hex (a quantity, a code) is not an address; a longer run (a
        // transaction hash) is redacted all the same.
        assert_eq!(
            super::redact_evm_address_runs("value 0x2710 code 0x3 é"),
            "value 0x2710 code 0x3 é"
        );
        assert_eq!(
            super::redact_evm_address_runs(&format!("tx 0x{} done", "ab".repeat(32))),
            "tx 0x\u{2026} done"
        );
    }

    /// R42 (m1): the bound on `detail` never cuts an address into a run too
    /// short to be recognised. The whole cause chain is redacted first, and
    /// only then bounded.
    #[test]
    fn marketplace_buy_errors_redact_an_address_the_detail_bound_would_cut() {
        let address = "0x19E7e376E7C213B7E7e7e46cc70A5dD086DAff2A";
        for pad in [1000, 1010, 1020, 1023] {
            let error = anyhow::anyhow!("{} {address} have 0", "n".repeat(pad))
                .context("Runtime custody purchase is unavailable");
            let redacted = super::marketplace_buy_error_from(true, &error);
            let detail = redacted["detail"].as_str().unwrap();
            assert!(detail.len() <= 1024, "pad {pad}: {} bytes", detail.len());
            assert!(
                !detail.contains("0x19"),
                "pad {pad}: part of the address survived: {detail:?}"
            );
        }
    }

    /// The bound on `detail` lands on a character boundary, whatever the text.
    #[test]
    fn error_detail_bound_keeps_multibyte_text_whole() {
        // One ASCII byte first, so byte 1024 falls inside a two-byte 'é'.
        let error = anyhow::anyhow!("a{}", "é".repeat(700)).context("outer");
        let hidden = super::marketplace_buy_error_from(false, &error);
        assert!(hidden.get("detail").is_none());
        let value = super::marketplace_buy_error_from(true, &error);
        let detail = value["detail"].as_str().unwrap();
        assert!(detail.len() <= 1024);
        assert!(detail.chars().skip(1).all(|ch| ch == 'é'));
    }

    #[test]
    fn archive_preview_viewers_match_the_unfenced_answer_including_an_empty_list() {
        let data = tempfile::tempdir().unwrap();
        let capsule = data.path().join("capsules/documents");
        std::fs::create_dir_all(&capsule).unwrap();
        // Documents as it ships: a sealed app.
        let manifest = include_str!("../../../../capsules/documents/capsule.json");
        std::fs::write(capsule.join("capsule.json"), manifest).unwrap();
        std::fs::write(capsule.join("documents.component.wasm"), b"\0asm").unwrap();
        std::fs::write(
            data.path().join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": {
                    "documents": { "install_path": "capsules/documents", "platforms": {} }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        for name in ["note.txt", "blob.bin", ""] {
            let unfenced = super::viewer_options_for_name(data.path(), name);
            let mut value = serde_json::json!({
                "schema": super::LIBRARY_ARCHIVE_PREVIEW_ENTRY_SCHEMA,
                "entry": { "path": name, "viewers": ["stale"] }
            });
            super::fill_fenced_library_fields(data.path(), &mut value);
            assert_eq!(
                value["entry"]["viewers"],
                serde_json::json!(unfenced),
                "{name}"
            );
            assert!(value["entry"].get("viewers").is_some(), "{name}");
            assert!(value["entry"].get("viewer").is_none(), "{name}");
        }
        assert!(
            !super::viewer_options_for_name(data.path(), "note.txt").is_empty(),
            "the documents capsule is the unfenced viewer for a text entry"
        );
        assert!(super::viewer_options_for_name(data.path(), "blob.bin").is_empty());
    }

    /// A5-S3c-0b, class I: the object provider request no longer carries a
    /// client-named principal; the Runtime supplies the resolved root.
    /// Expected-fail: it deserializes an id. Flipped by A5-S3c-4.
    #[test]
    #[ignore = "expected-fail until A5-S3c-4"]
    fn an_object_provider_request_naming_a_principal_is_refused() {
        let named = serde_json::json!({"op": "roots", "principal_id": "person:local:x"});
        let parsed = serde_json::from_value::<super::ObjectProviderRequest>(named);
        assert!(parsed.is_err(), "{parsed:?}");
    }
    #[cfg(unix)]
    /// A5-S3c-0a: the Roots handler returns this stored Agent's UsersAI root.
    #[test]
    fn a_stored_agents_library_roots_are_under_its_usersai_root() {
        use crate::auth::{r4_fixture, PrincipalKind};
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            r4_fixture::store(dir.path(), kind);
            let request = super::ObjectProviderRequest::Roots {
                principal_id: r4_fixture::principal_id(kind).into(),
            };
            let roots = super::handle_library_request(dir.path(), request).unwrap();
            let roots = roots["roots"].as_array().unwrap();
            assert!(roots.len() > 1, "{roots:?}");
            for entry in roots.iter().filter(|r| r["kind"] != "webspace-root") {
                let uri = entry["uri"].as_str().unwrap();
                assert!(uri == root || uri.starts_with(&format!("{root}/")), "{uri}");
            }
        }
        let absent = tempfile::tempdir().unwrap();
        let decoy = super::r5a_tests::id_rule_decoy(
            absent.path(),
            "localhost://Users/b2caa01d2e3d5fb2ec0d1478/Documents/id-rule.txt",
            b"id-rule roots",
        );
        let result = super::handle_library_request(
            absent.path(),
            super::ObjectProviderRequest::Roots {
                principal_id: r4_fixture::ID.into(),
            },
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[test]
    fn provider_error_from_keeps_the_stable_message_and_not_the_cause_chain() {
        let error = anyhow::anyhow!("(400, \"upstream_rpc_error: reverted\")")
            .context("gateway_provider_proxy.rs:1")
            .context("Runtime custody purchase is unavailable");
        let value = super::provider_error_from("library_error", &error);
        assert_eq!(
            value,
            serde_json::json!({
                "status": "error",
                "code": "library_error",
                "message": "Runtime custody purchase is unavailable",
            })
        );
        let plain = super::provider_error_from("library_error", &anyhow::anyhow!("only"));
        assert_eq!(plain["message"], "only");
        assert!(plain.get("detail").is_none());
    }

    #[test]
    fn provider_error_from_keeps_the_stable_message_and_hides_the_cause_chain() {
        let error = anyhow::anyhow!("(400, \"upstream_rpc_error: reverted\")")
            .context("gateway_provider_proxy.rs:1")
            .context("Runtime custody purchase is unavailable");
        let value = super::provider_error_from("library_error", &error);
        assert_eq!(value["message"], "Runtime custody purchase is unavailable");
        assert!(value.get("detail").is_none());
        assert!(!value.to_string().contains("upstream_rpc_error"));
    }

    #[test]
    fn provider_error_from_answers_a_fixed_sentence_for_a_local_path_or_raw_fault() {
        let fixed = serde_json::json!({
            "status": "error",
            "code": "library_error",
            "message": super::LIBRARY_INTERNAL_ERROR_MESSAGE,
        });
        let io = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let error = anyhow::Error::new(io).context("failed to list \"/data/Users/abc/Documents\"");
        assert_eq!(super::provider_error_from("library_error", &error), fixed);
        let parse = serde_json::from_slice::<serde_json::Value>(b"not json").unwrap_err();
        let error = anyhow::Error::new(parse).context("failed to parse auth state \"/data/x\"");
        assert_eq!(super::provider_error_from("library_error", &error), fixed);
        let raw = anyhow::Error::new(std::io::Error::other("os text"));
        assert_eq!(super::provider_error_from("library_error", &raw), fixed);
        let windows = anyhow::anyhow!("failed to read C:\\Users\\abc\\file");
        assert_eq!(super::provider_error_from("library_error", &windows), fixed);
    }

    #[test]
    fn provider_error_from_keeps_a_sentence_without_a_local_path() {
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let error =
            anyhow::Error::new(missing).context("library share requires a published object");
        let value = super::provider_error_from("library_error", &error);
        assert_eq!(
            value["message"],
            "library share requires a published object"
        );
        assert!(value.get("detail").is_none());
        for kept in [
            "Documents/a.txt does not carry the label",
            "uri must be under localhost://Users/abc",
            "path a / b",
        ] {
            assert!(!super::text_names_a_local_path(kept), "{kept}");
        }
        for notice in [
            format!(
                "{}: Documents/a.txt is damaged. Restore it, or move it out of /data/Users/abc/Documents.",
                crate::auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED
            ),
            "Documents/big.bin is not encrypted and is 17 MiB. Move it out of /data/Users/abc/Documents and try again.".to_string(),
        ] {
            assert!(super::hides_a_local_path(&notice), "{notice}");
        }
        assert!(super::hides_a_local_path(
            "failed to list \"/data/Users/abc\""
        ));
        for named in [
            "at /var/x",
            "\"/tmp/y\"",
            "(/home/z)",
            "/etc/passwd",
            "D:\\data",
        ] {
            assert!(super::text_names_a_local_path(named), "{named}");
        }
    }

    #[test]
    fn provider_error_path_spellings_use_fixed_response() {
        let mut shown = Vec::new();
        for text in [
            "prefix{/data/private}",
            "prefix</data/private>",
            "prefix|/data/private",
            "prefix@/data/private",
            "file://localhost/data/private",
        ] {
            let error = anyhow::anyhow!("{text}");
            let answer = super::provider_error_from("library_error", &error);
            if answer["message"] != super::LIBRARY_INTERNAL_ERROR_MESSAGE {
                shown.push(text);
            }
            assert_eq!(answer["code"], "library_error");
            assert_eq!(answer["status"], "error");
        }
        assert!(shown.is_empty(), "paths shown: {shown:?}");
        for kept in [
            "resource localhost://Users/person/Documents/a.txt",
            "Documents/a.txt needs recovery",
        ] {
            let answer = super::provider_error_from("library_error", &anyhow::anyhow!(kept));
            assert_eq!(answer["message"], kept);
        }
    }

    #[test]
    fn local_path_after_punctuation_is_hidden() {
        for text in [
            "file:///Users/alice/private",
            "file:/Users/alice/private",
            "at:/Users/alice/private",
            "at,/Users/alice/private",
            "at;/Users/alice/private",
        ] {
            assert!(super::hides_a_local_path(text), "{text}");
        }
    }

    #[test]
    fn owner_recovery_notice_keeps_the_import_steps_without_disk_path() {
        let notice = crate::auth::PrincipalRootObjectNotice::new(
            std::path::Path::new("/Users/private/Home"),
            "localhost://Users/person",
            "localhost://Users/person/Documents/a.txt",
            crate::auth::PrincipalRootObjectDamage::NoKey,
        );
        let error = crate::auth::principal_root_object_damaged_error(&notice);
        let answer = super::provider_error_from("library_error", &error);
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("Documents/a.txt"), "{message}");
        assert!(
            message.contains("Import the matching Recovery Kit"),
            "{message}"
        );
        assert!(message.contains("This Home → Security"), "{message}");
        assert!(!message.contains("/Users/private"), "{message}");
    }

    /// A refusal that carries its reason as data must reach the caller as data.
    /// Apps decide what to offer from this field; the sentence is only a
    /// fallback, and matching patterns against it is what once turned a
    /// recoverable state into a dead end.
    #[test]
    fn provider_error_from_carries_the_typed_creator_mint_refusal() {
        let recorded = elastos_protected_content_runtime::RuntimeMintCreatorState::new(
            elastos_protected_content_runtime::RuntimeMintCreatorDesiredTerms::new(
                "wallet-account-1",
                "0xa",
                "0xf4240",
                Vec::new(),
                elastos_protected_content_runtime::RuntimeMintAccessMethod::BuyOnce,
                None,
                String::new(),
                String::new(),
            )
            .unwrap(),
            "bafycreatorcid",
            "ipfs://bafymetadata/metadata.json",
        )
        .unwrap();
        let blocked = crate::protected_content_runtime::RuntimeCustodyCreatorMintBlocked::new(
            elastos_protected_content_contracts::Digest32::new([0x11; 32]),
            &recorded,
        );
        let sentence = blocked.to_string();
        let value = super::provider_error_from("library_error", &anyhow::Error::new(blocked));

        assert_eq!(value["status"], "error");
        assert_eq!(value["message"], sentence);
        assert_eq!(value["creator_mint"]["state"], "recorded_only");
        assert_eq!(value["creator_mint"]["recorded_copies"], "0xa");
        assert_eq!(value["creator_mint"]["recorded_price"], "0xf4240");
        assert_eq!(value["creator_mint"]["can_start_over"], false);

        // Every other failure keeps the envelope it always had.
        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("creator_mint").is_none());
    }

    /// Each fail-closed refusal of an unfinished attempt keeps its sentence and
    /// adds the code Creator answers with Start over.
    #[test]
    fn provider_error_from_carries_the_typed_attempt_conflict() {
        use crate::protected_content_runtime::{
            RuntimeCustodyAttemptConflict, RuntimeCustodyAttemptConflictReason,
        };
        for (reason, wire, sentence) in [
            (
                RuntimeCustodyAttemptConflictReason::SourceChanged,
                "source_changed",
                "Runtime custody media preparation conflicts with existing authority",
            ),
            (
                RuntimeCustodyAttemptConflictReason::AuthorityChanged,
                "authority_changed",
                "Runtime custody mint intent conflicts with existing authority",
            ),
            (
                RuntimeCustodyAttemptConflictReason::DispatchUncertain,
                "dispatch_uncertain",
                "Runtime custody mint requires cleanup reconciliation",
            ),
            (
                RuntimeCustodyAttemptConflictReason::MediaPreparationFailed,
                "media_preparation_failed",
                "Runtime custody media preparation failed",
            ),
            (
                RuntimeCustodyAttemptConflictReason::ApprovalHandoffExpired,
                "approval_handoff_expired",
                crate::protected_content_runtime::RUNTIME_CUSTODY_APPROVAL_HANDOFF_EXPIRED_MESSAGE,
            ),
        ] {
            let value = super::provider_error_from(
                "library_error",
                &RuntimeCustodyAttemptConflict::error(reason).context("outer"),
            );
            assert_eq!(value["attempt_conflict"]["reason"], wire);
            // Start over is offered only once the gateway has asked whether
            // the attempt could be set aside.
            assert_eq!(value["attempt_conflict"]["can_start_over"], false);
            let mut error = RuntimeCustodyAttemptConflict::error(reason);
            error
                .downcast_mut::<RuntimeCustodyAttemptConflict>()
                .unwrap()
                .set_can_start_over(true);
            let value = super::provider_error_from("library_error", &error);
            assert_eq!(value["attempt_conflict"]["can_start_over"], true);
            assert_eq!(value["message"], sentence);
        }
        // One over a closed approval is found below the words of the publish,
        // and the answer keeps what became of the approval.
        let closed = crate::protected_content_runtime::RuntimeCustodyApprovalClosed::new(
            crate::protected_content_runtime::RuntimeCustodyApprovalClosedReason::SaidNotSent,
        );
        let mut error = anyhow::Error::new(closed)
            .context(RuntimeCustodyAttemptConflict::handoff_expired())
            .context("outer");
        for can_start_over in [true, false] {
            error
                .downcast_mut::<RuntimeCustodyAttemptConflict>()
                .unwrap()
                .set_can_start_over(can_start_over);
            let value = super::provider_error_from("library_error", &error);
            assert_eq!(value["attempt_conflict"]["can_start_over"], can_start_over);
            assert_eq!(value["approval_closed"]["reason"], "maybe_sent");
            assert_eq!(
                value["detail"],
                crate::protected_content_runtime::RUNTIME_CUSTODY_SAID_NOT_SENT_MESSAGE
            );
        }
        // The two refusals that need the Wallet or an operator are never
        // answered by Start over.
        for reason in [
            RuntimeCustodyAttemptConflictReason::ApprovalOpen,
            RuntimeCustodyAttemptConflictReason::ListingUnreadable,
        ] {
            let mut error = RuntimeCustodyAttemptConflict::error(reason);
            error
                .downcast_mut::<RuntimeCustodyAttemptConflict>()
                .unwrap()
                .set_can_start_over(true);
            let value = super::provider_error_from("library_error", &error);
            assert_eq!(value["attempt_conflict"]["can_start_over"], false);
        }
        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("attempt_conflict").is_none());
    }

    /// The wallet-default refusal is additive: the opaque sentence every caller
    /// already matches on stays the `message`, and the typed field beneath it
    /// says which of the five conditions failed and names the network, so an
    /// app can offer "link your wallet" rather than "unavailable".
    #[test]
    fn provider_error_from_carries_the_typed_wallet_default_refusal() {
        let unusable =
            crate::protected_content_runtime::RuntimeCustodyWalletDefaultUnusable::new(
                crate::protected_content_runtime::RuntimeCustodyWalletDefaultReason::DefaultAccountSigningUnavailable,
                "eip155:8453",
            );
        let actionable = unusable.to_string();
        let value = super::provider_error_from(
            "library_error",
            &anyhow::Error::new(unusable).context("Runtime custody creator mint is unavailable"),
        );

        assert_eq!(value["status"], "error");
        assert_eq!(
            value["message"],
            "Runtime custody creator mint is unavailable"
        );
        assert_eq!(
            value["wallet_default"]["schema"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_WALLET_DEFAULT_UNUSABLE_SCHEMA_V1
        );
        assert_eq!(
            value["wallet_default"]["reason"],
            "default_account_signing_unavailable"
        );
        assert_eq!(value["wallet_default"]["chain_namespace"], "eip155:8453");

        // The actionable sentence rides in the cause chain, never displacing
        // the stable one, and it names the way out rather than the cause only.
        assert_eq!(value["detail"], actionable);
        assert!(actionable.contains("eip155:8453"));
        assert!(actionable.contains("link it in Wallet"));

        // Nothing sensitive travels: the answer is a reason and a network.
        let fields = value["wallet_default"]
            .as_object()
            .expect("the typed answer must be an object");
        assert_eq!(fields.len(), 3);

        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("wallet_default").is_none());
    }

    /// Wallet drift gets its own key, not `wallet_default`. The default is
    /// perfectly usable in this case -- it is simply not the account the mint
    /// already started on -- so an app that read this as a default problem
    /// would tell the creator to set a default they have already set.
    #[test]
    fn provider_error_from_carries_the_typed_wallet_drift_refusal() {
        let bound = "0x7ba979fa244b930c01bdc84de851e5bca64b9f81";
        let current_default = "0xab5028bdbb0826ad6f1885478e421db677b0001a";
        let drift = crate::protected_content_runtime::RuntimeCustodyCreatorWalletDrift::new(
            "eip155:8453",
            bound,
            current_default,
        );
        let actionable = drift.to_string();
        let value = super::provider_error_from(
            "library_error",
            &anyhow::Error::new(drift).context("Runtime custody creator mint is unavailable"),
        );

        assert_eq!(value["status"], "error");
        assert_eq!(
            value["message"],
            "Runtime custody creator mint is unavailable"
        );
        assert_eq!(
            value["wallet_drift"]["schema"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_CREATOR_WALLET_DRIFT_SCHEMA_V1
        );
        assert_eq!(
            value["wallet_drift"]["reason"],
            "creator_mint_bound_account_is_not_the_transaction_default"
        );
        assert_eq!(value["wallet_drift"]["chain_namespace"], "eip155:8453");

        // Both accounts travel, and they are the point: a refusal that says
        // "these two differ" without naming them leaves an app nothing to show.
        assert_eq!(value["wallet_drift"]["bound_address"], bound);
        assert_eq!(value["wallet_drift"]["default_address"], current_default);

        // The sentence names both ways out, not just the cause.
        assert_eq!(value["detail"], actionable);
        assert!(actionable.contains(bound), "{actionable}");
        assert!(actionable.contains(current_default), "{actionable}");
        assert!(
            actionable.contains("discard the recorded terms"),
            "{actionable}"
        );

        // Drift is not a default problem; the two answers stay separate so an
        // app branching on one never sees the other.
        assert!(value.get("wallet_default").is_none());
        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("wallet_drift").is_none());
    }

    /// A waiting state carried as data. The distinction the typed answer adds
    /// over the old shared sentence is `awaits_person`: one of these needs the
    /// creator to go and approve something, and the other needs them to do
    /// nothing at all.
    /// A failed media preparation answers with its fixed reason code and the
    /// sentence for it, never with the generic "could not protect" text.
    #[test]
    fn provider_error_from_carries_the_media_preparation_reason() {
        use crate::protected_content_runtime::{
            RuntimeCustodyAttemptConflict, RuntimeMediaPreparationFailure,
        };
        let failure = RuntimeMediaPreparationFailure::ToolsUnavailable;
        let value = super::provider_error_from(
            "library_error",
            &RuntimeCustodyAttemptConflict::media_preparation_failed(Some(failure)),
        );
        assert_eq!(value["media_preparation"]["reason"], "tools_unavailable");
        assert_eq!(
            value["attempt_conflict"]["reason"],
            "media_preparation_failed"
        );
        assert_eq!(value["message"], failure.sentence());
        // Without a known reason: the conflict alone, with the plain sentence.
        let value = super::provider_error_from(
            "library_error",
            &RuntimeCustodyAttemptConflict::media_preparation_failed(None),
        );
        assert!(value.get("media_preparation").is_none());
        assert_eq!(
            value["attempt_conflict"]["reason"],
            "media_preparation_failed"
        );
        assert_eq!(value["message"], "Runtime custody media preparation failed");
    }

    /// Waiting for a wallet or for finality is the expected state of a mint,
    /// not a fault: it is told apart so the log keeps WARN for real failures.
    #[test]
    fn an_expected_wait_is_told_apart_from_a_failure() {
        use crate::protected_content_runtime::{
            is_expected_wait, provider_refusal_is_expected_wait, RuntimeCustodyEffectPending,
        };
        let pending = anyhow::Error::new(RuntimeCustodyEffectPending::awaiting_finality(1))
            .context("Runtime custody creator mint is pending exact Wallet or Chain settlement");
        assert!(is_expected_wait(&pending));
        assert!(!is_expected_wait(&anyhow::anyhow!(
            "chain provider is unavailable"
        )));
        assert!(provider_refusal_is_expected_wait("item_binding_not_final"));
        assert!(provider_refusal_is_expected_wait(
            "protected_content_mint_receipt_pending"
        ));
        assert!(!provider_refusal_is_expected_wait("internal_error"));
    }

    #[test]
    fn provider_error_from_carries_the_typed_effect_pending_state() {
        let external =
            crate::protected_content_runtime::RuntimeCustodyEffectPending::awaiting_wallet_approval(
                true,
                Some("metamask"),
            );
        assert!(external.awaits_person());
        let actionable = external.to_string();
        let value = super::provider_error_from(
            "library_error",
            &anyhow::Error::new(external).context(
                "Runtime custody creator mint is pending exact Wallet or Chain settlement",
            ),
        );
        assert_eq!(
            value["message"],
            "Runtime custody creator mint is pending exact Wallet or Chain settlement"
        );
        assert_eq!(
            value["effect_pending"]["schema"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_EFFECT_PENDING_SCHEMA_V1
        );
        assert_eq!(value["effect_pending"]["reason"], "wallet_approval");
        assert_eq!(value["effect_pending"]["awaits_person"], true);
        assert_eq!(value["effect_pending"]["connector_id"], "metamask");
        // Names where to go, not merely that something is pending.
        assert_eq!(value["detail"], actionable);
        assert!(actionable.contains("metamask"), "{actionable}");

        // A managed approval is outstanding too, but nobody has to act on it.
        let managed =
            crate::protected_content_runtime::RuntimeCustodyEffectPending::awaiting_wallet_approval(
                false, None,
            );
        assert!(!managed.awaits_person());
        let value = super::provider_error_from("library_error", &anyhow::Error::new(managed));
        assert_eq!(value["effect_pending"]["awaits_person"], false);

        // A chain wait states no signer at all: the signer already did their
        // part, and the site that raises it has no account in hand to describe.
        let chain = crate::protected_content_runtime::RuntimeCustodyEffectPending::
            awaiting_chain_settlement();
        assert!(!chain.awaits_person());
        let value = super::provider_error_from("library_error", &anyhow::Error::new(chain));
        assert_eq!(value["effect_pending"]["reason"], "chain_settlement");
        assert_eq!(value["effect_pending"]["awaits_person"], false);
        assert!(value["effect_pending"].get("external_signer").is_none());
        assert!(value["effect_pending"].get("connector_id").is_none());
        assert!(value["effect_pending"].get("wait").is_none());
        assert!(value["effect_pending"].get("ready_at").is_none());

        // A confirmed transaction waiting for finality says so, with when to
        // expect it, and its sentence no longer claims it is unconfirmed.
        let finality =
            crate::protected_content_runtime::RuntimeCustodyEffectPending::awaiting_finality(
                1_796_934_178,
            );
        assert!(!finality.awaits_person());
        assert_eq!(finality.reason_label(), "chain_settlement");
        let value = super::provider_error_from("library_error", &anyhow::Error::new(finality));
        assert_eq!(value["effect_pending"]["reason"], "chain_settlement");
        assert_eq!(value["effect_pending"]["wait"], "finality");
        assert_eq!(value["effect_pending"]["ready_at"], 1_796_934_178_u64);
        let sentence =
            crate::protected_content_runtime::RuntimeCustodyEffectPending::awaiting_finality(1)
                .to_string();
        assert!(sentence.contains("confirmed"), "{sentence}");
        assert!(
            !sentence.contains("waiting for the network to confirm"),
            "{sentence}"
        );

        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("effect_pending").is_none());
    }

    /// How far an open has got, carried as data. The fact a viewer needs is
    /// `resumable`: one of these means "ask again once the person answers the
    /// Wallet" and another means "asking again answers the same". Both used to
    /// arrive as one sentence, so the viewer showed the sentence and stopped --
    /// which turned the ordinary first open of every protected item into a dead
    /// end, because every first rights-signature request needs an approval.
    #[test]
    fn provider_error_from_carries_the_typed_open_progress_state() {
        let external =
            crate::protected_content_runtime::RuntimeCustodyOpenProgress::awaiting_rights_approval(
                true,
                Some("metamask"),
                "approval-7",
                1_700_000_290,
            );
        assert!(external.awaits_person());
        assert_eq!(external.stage_label(), "rights_approval");
        let actionable = external.to_string();
        let value = super::provider_error_from(
            "library_error",
            &anyhow::Error::new(external)
                .context("Runtime custody viewer release is pending exact Wallet approval"),
        );
        assert_eq!(
            value["message"],
            "Runtime custody viewer release is pending exact Wallet approval"
        );
        assert_eq!(
            value["open_progress"]["schema"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_OPEN_PROGRESS_SCHEMA_V1
        );
        assert_eq!(value["open_progress"]["stage"], "rights_approval");
        assert_eq!(value["open_progress"]["resumable"], true);
        assert_eq!(value["open_progress"]["awaits_person"], true);
        assert_eq!(value["open_progress"]["connector_id"], "metamask");
        // The exact approval the person answers, as data. It already reached
        // callers inside the cause chain; a viewer can now name it without
        // parsing it back out of a sentence.
        assert_eq!(value["open_progress"]["approval_request_id"], "approval-7");
        assert_eq!(value["open_progress"]["expires_at"], 1_700_000_290u64);
        // Names where to go, not merely that something is pending.
        assert_eq!(value["detail"], actionable);
        assert!(actionable.contains("metamask"), "{actionable}");

        // A managed approval is outstanding too, and nobody has to act on it.
        // The open still resumes, so the viewer keeps waiting either way.
        let managed =
            crate::protected_content_runtime::RuntimeCustodyOpenProgress::awaiting_rights_approval(
                false,
                None,
                "approval-8",
                1_700_000_290,
            );
        assert!(!managed.awaits_person());
        let value = super::provider_error_from("library_error", &anyhow::Error::new(managed));
        assert_eq!(value["open_progress"]["awaits_person"], false);
        assert_eq!(value["open_progress"]["resumable"], true);
        assert_eq!(
            value["open_progress"]["connector_id"],
            serde_json::Value::Null
        );

        // Absent for now: the same open can succeed later, and nobody is being
        // waited on, so no approval is described.
        let unavailable =
            crate::protected_content_runtime::RuntimeCustodyOpenProgress::unavailable();
        let value = super::provider_error_from("library_error", &anyhow::Error::new(unavailable));
        assert_eq!(value["open_progress"]["stage"], "unavailable");
        assert_eq!(value["open_progress"]["resumable"], true);
        assert_eq!(value["open_progress"]["awaits_person"], false);
        assert!(value["open_progress"].get("approval_request_id").is_none());
        assert!(value["open_progress"].get("expires_at").is_none());

        // Refused: this is the one a viewer must not keep asking about.
        let denied = crate::protected_content_runtime::RuntimeCustodyOpenProgress::denied();
        let value = super::provider_error_from("library_error", &anyhow::Error::new(denied));
        assert_eq!(value["open_progress"]["stage"], "denied");
        assert_eq!(value["open_progress"]["resumable"], false);
        assert_eq!(value["open_progress"]["awaits_person"], false);

        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("open_progress").is_none());
    }

    /// How far a purchase has got, carried as data. A buyer's three waits look
    /// the same from the outside and mean different things: one asks them to
    /// answer their wallet, one asks nothing while the network confirms, and
    /// one is their own refusal. All three used to arrive as the same sentence,
    /// which Marketplace then dropped for containing the word "Runtime", so a
    /// purchase that was proceeding normally read as one that had failed.
    #[test]
    fn provider_error_from_carries_the_typed_buy_progress_state() {
        use crate::protected_content_runtime::{RuntimeCustodyBuyProgress, RuntimeCustodyBuyStage};

        let external = RuntimeCustodyBuyProgress::awaiting_approval(
            RuntimeCustodyBuyStage::PurchaseApproval,
            true,
            Some("wallet-metamask"),
        );
        assert!(external.awaits_person());
        assert_eq!(external.stage_label(), "purchase_approval");
        let actionable = external.to_string();
        let value = super::provider_error_from(
            "library_error",
            &anyhow::Error::new(external).context(
                crate::protected_content_runtime::RUNTIME_CUSTODY_PURCHASE_PENDING_MESSAGE,
            ),
        );
        assert_eq!(
            value["message"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_PURCHASE_PENDING_MESSAGE,
            "the sentence older callers match on stays outermost"
        );
        assert_eq!(
            value["buy_progress"]["schema"],
            crate::protected_content_runtime::RUNTIME_CUSTODY_BUY_PROGRESS_SCHEMA_V1
        );
        assert_eq!(value["buy_progress"]["stage"], "purchase_approval");
        assert_eq!(value["buy_progress"]["resumable"], true);
        assert_eq!(value["buy_progress"]["awaits_person"], true);
        assert_eq!(value["buy_progress"]["connector_id"], "wallet-metamask");
        // Names where to go, not merely that something is pending.
        assert_eq!(value["detail"], actionable);
        assert!(actionable.contains("wallet-metamask"), "{actionable}");

        // An allowance is a different approval from the purchase, and a buyer
        // asked for two in a row needs to know which one they are answering.
        let allowance = RuntimeCustodyBuyProgress::awaiting_approval(
            RuntimeCustodyBuyStage::AllowanceApproval,
            true,
            None,
        );
        assert!(allowance.to_string().contains("Allow the payment"));
        let value = super::provider_error_from("library_error", &anyhow::Error::new(allowance));
        assert_eq!(value["buy_progress"]["stage"], "allowance_approval");
        assert_eq!(value["buy_progress"]["awaits_person"], true);

        // A managed account has an approval outstanding too, and nobody has to
        // act on it.
        let managed = RuntimeCustodyBuyProgress::awaiting_approval(
            RuntimeCustodyBuyStage::PurchaseApproval,
            false,
            None,
        );
        assert!(!managed.awaits_person());
        let value = super::provider_error_from("library_error", &anyhow::Error::new(managed));
        assert_eq!(value["buy_progress"]["awaits_person"], false);
        assert_eq!(value["buy_progress"]["resumable"], true);

        // Two waits that name nobody: the chain, and the right becoming
        // readable. The signer has already done everything asked of them.
        for (stage, wire) in [
            (RuntimeCustodyBuyStage::ChainSettlement, "chain_settlement"),
            (RuntimeCustodyBuyStage::AccessEvidence, "access_evidence"),
        ] {
            let waiting = RuntimeCustodyBuyProgress::waiting(stage);
            assert!(!waiting.awaits_person());
            let value = super::provider_error_from("library_error", &anyhow::Error::new(waiting));
            assert_eq!(value["buy_progress"]["stage"], wire);
            assert_eq!(value["buy_progress"]["resumable"], true);
            assert!(value["buy_progress"].get("external_signer").is_none());
            assert!(value["buy_progress"].get("connector_id").is_none());
        }

        // Declining is an answer, and asking again cannot change it. That is
        // what stops an app polling a purchase that will never settle.
        let declined = RuntimeCustodyBuyProgress::declined();
        assert!(!declined.awaits_person());
        assert_eq!(declined.stage_label(), "declined");
        let value = super::provider_error_from("library_error", &anyhow::Error::new(declined));
        assert_eq!(value["buy_progress"]["stage"], "declined");
        assert_eq!(value["buy_progress"]["resumable"], false);

        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("buy_progress").is_none());
    }

    fn listing_request(json: serde_json::Value) -> super::LibraryPublishListingRequest {
        serde_json::from_value(json).expect("fixture must parse")
    }

    fn valid_listing_json() -> serde_json::Value {
        json!({
            "title": "  My asset  ",
            "description": " What it is ",
            "category": "art",
            "tags": ["one", "  ", "two"],
            "royalties": [
                { "address": "0xAB5028BDBB0826AD6F1885478E421DB677B0001A", "units": 900 },
                { "address": "0x7ba979fa244b930c01bdc84de851e5bca64b9f81", "units": 50 }
            ],
            "adult": false
        })
    }

    /// Listing terms are claims the listing makes publicly, so each rule fails
    /// closed rather than normalising: a silently corrected royalty split or a
    /// dropped over-size cover produces a listing that says something the
    /// creator never asked for.
    #[test]
    fn listing_terms_are_normalised_and_accepted_when_every_rule_holds() {
        let terms = super::validate_runtime_custody_listing(listing_request(valid_listing_json()))
            .expect("a complete, consistent listing must be accepted");
        assert_eq!(terms.title, "My asset");
        assert_eq!(terms.description, "What it is");
        // Blank tags are dropped, real ones trimmed and kept in order.
        assert_eq!(terms.tags, vec!["one".to_string(), "two".to_string()]);
        // Addresses are lowercased so two spellings of one payee cannot read
        // as two payees downstream.
        assert_eq!(
            terms.royalties[0].address,
            "0xab5028bdbb0826ad6f1885478e421db677b0001a"
        );
        assert_eq!(terms.royalties.len(), 2);
    }

    /// More than the contract takes would cost the person the upload and the fee,
    /// and never become an item.
    #[test]
    fn listing_terms_take_the_share_that_the_contract_takes() {
        for (cut, takes) in [
            (0, true),
            (900, true),
            (950, true),
            (951, false),
            (1000, false),
        ] {
            let mut value = valid_listing_json();
            value["access_method"] = json!("buy_and_resell");
            value["reseller_cut"] = json!(cut);
            let terms = super::validate_runtime_custody_listing(listing_request(value));
            assert_eq!(terms.is_ok(), takes, "{cut}");
        }
    }

    #[test]
    fn listing_terms_require_a_title() {
        for title in ["", "   "] {
            let mut value = valid_listing_json();
            value["title"] = json!(title);
            super::validate_runtime_custody_listing(listing_request(value))
                .expect_err("a listing with no title must fail closed");
        }
    }

    #[test]
    fn listing_royalties_must_total_exactly_the_creator_share() {
        // The chain applies 9500 to the creator and 500 to the protocol. A
        // split that does not total 9500 is not one the chain can honour, so
        // showing it would describe a payout that will not happen.
        for total in [949_u32, 951, 1000] {
            let mut value = valid_listing_json();
            value["royalties"] = json!([
                { "address": "0xab5028bdbb0826ad6f1885478e421db677b0001a", "units": total }
            ]);
            super::validate_runtime_custody_listing(listing_request(value))
                .expect_err("a split that does not total the creator share must fail closed");
        }
        let mut value = valid_listing_json();
        value["royalties"] = json!([
            { "address": "0xab5028bdbb0826ad6f1885478e421db677b0001a", "units": 950 }
        ]);
        super::validate_runtime_custody_listing(listing_request(value))
            .expect("a split totalling exactly the creator share is accepted");
    }

    #[test]
    fn listing_royalties_reject_a_malformed_payee_or_an_empty_share() {
        for address in [
            "0xnothex",
            "ab5028bdbb0826ad6f1885478e421db677b0001a",
            "0xab50",
            "",
        ] {
            let mut value = valid_listing_json();
            value["royalties"] = json!([
                { "address": address, "units": 950 }
            ]);
            super::validate_runtime_custody_listing(listing_request(value))
                .expect_err("a malformed payee address must fail closed");
        }
        // A zero share is a payee who is owed nothing: almost certainly a
        // mistake, and never something to encode on chain.
        let mut value = valid_listing_json();
        value["royalties"] = json!([
            { "address": "0xab5028bdbb0826ad6f1885478e421db677b0001a", "units": 950 },
            { "address": "0x7ba979fa244b930c01bdc84de851e5bca64b9f81", "units": 0 }
        ]);
        super::validate_runtime_custody_listing(listing_request(value))
            .expect_err("a zero-share payee must fail closed");
    }

    #[test]
    fn listing_royalties_may_be_omitted_entirely() {
        // Absent is not the same as an invalid split: a caller that says
        // nothing gets the chain's own default, and nothing is claimed.
        let mut value = valid_listing_json();
        value["royalties"] = json!([]);
        let terms = super::validate_runtime_custody_listing(listing_request(value))
            .expect("an absent split is not an invalid one");
        assert!(terms.royalties.is_empty());
    }

    #[test]
    fn listing_thumbnail_must_be_an_image_within_the_byte_cap() {
        use base64::Engine as _;
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);

        let mut value = valid_listing_json();
        value["thumbnail"] = json!({ "mime": "image/png", "bytes_base64": encode(b"cover") });
        let terms = super::validate_runtime_custody_listing(listing_request(value))
            .expect("a small image cover is accepted");
        assert_eq!(terms.thumbnail.as_ref().unwrap().mime, "image/png");
        assert_eq!(terms.thumbnail.as_ref().unwrap().bytes, b"cover");

        // Not an image: the cover is published, so its type is a claim too.
        let mut value = valid_listing_json();
        value["thumbnail"] = json!({ "mime": "application/pdf", "bytes_base64": encode(b"x") });
        super::validate_runtime_custody_listing(listing_request(value))
            .expect_err("a non-image cover must fail closed");

        // Empty, unparseable, and over the cap.
        for bad in [
            json!({ "mime": "image/png", "bytes_base64": "" }),
            json!({ "mime": "image/png", "bytes_base64": "!!not base64!!" }),
        ] {
            let mut value = valid_listing_json();
            value["thumbnail"] = bad;
            super::validate_runtime_custody_listing(listing_request(value))
                .expect_err("an unusable cover must fail closed");
        }
        let mut value = valid_listing_json();
        value["thumbnail"] = json!({
            "mime": "image/png",
            "bytes_base64": encode(&vec![0u8; super::RUNTIME_CUSTODY_THUMBNAIL_MAX_BYTES + 1]),
        });
        super::validate_runtime_custody_listing(listing_request(value))
            .expect_err("a cover past the byte cap must fail closed");
    }

    /// A caller that sends a field this build does not understand is asking
    /// for something it will not get; dropping it silently is how a listing
    /// ends up claiming terms nobody applied.
    #[test]
    fn listing_terms_reject_an_unknown_field() {
        let mut value = valid_listing_json();
        value["resale_royalty_percent"] = json!(10);
        serde_json::from_value::<super::LibraryPublishListingRequest>(value)
            .expect_err("an unknown listing field must be refused, not ignored");
    }

    /// A publish with no listing block keeps the pre-listing behaviour, so an
    /// existing caller is unaffected.
    #[test]
    fn a_publish_without_listing_terms_still_parses() {
        let request: super::LibraryPublishProtectionRequest = serde_json::from_value(json!({
            "mode": "runtime_custody",
            "copies": "0x1",
            "price": "0x1"
        }))
        .expect("the pre-listing shape must still parse");
        let super::LibraryPublishProtectionRequest::RuntimeCustody(terms) = request else {
            panic!("a runtime custody publish must parse as one");
        };
        assert!(terms.listing.is_none());
    }

    /// A resume names no terms, and cannot be made to: the record supplies
    /// them, so a resume that also carried some would be asking for terms it
    /// will not get.
    #[test]
    fn a_resume_carries_no_terms() {
        let request: super::LibraryPublishProtectionRequest =
            serde_json::from_value(json!({ "mode": "runtime_custody_resume" }))
                .expect("a resume parses");
        assert!(matches!(
            request,
            super::LibraryPublishProtectionRequest::RuntimeCustodyResume {}
        ));
        assert!(
            serde_json::from_value::<super::LibraryPublishProtectionRequest>(json!({
                "mode": "runtime_custody_resume",
                "copies": "0x1"
            }))
            .is_err()
        );
    }

    /// The opposite of pending, and it used to be indistinguishable from it: a
    /// declined transaction answered "transaction approval is not completed",
    /// exactly like one the person simply had not got to, so anything polling
    /// for completion waited on it forever.
    #[test]
    fn provider_error_from_carries_a_closed_wallet_approval() {
        for (reason, wire, expected_words) in [
            (
                crate::protected_content_runtime::RuntimeCustodyApprovalClosedReason::Rejected,
                "approval_rejected",
                "declined",
            ),
            (
                crate::protected_content_runtime::RuntimeCustodyApprovalClosedReason::Expired,
                "approval_expired",
                "expired",
            ),
            (
                crate::protected_content_runtime::RuntimeCustodyApprovalClosedReason::SaidNotSent,
                "maybe_sent",
                "before you start again",
            ),
        ] {
            let closed =
                crate::protected_content_runtime::RuntimeCustodyApprovalClosed::new(reason);
            let actionable = closed.to_string();
            let value = super::provider_error_from(
                "library_error",
                &anyhow::Error::new(closed).context("Runtime custody creator mint is unavailable"),
            );
            assert_eq!(
                value["approval_closed"]["schema"],
                crate::protected_content_runtime::RUNTIME_CUSTODY_APPROVAL_CLOSED_SCHEMA_V1
            );
            assert_eq!(value["approval_closed"]["reason"], wire);
            assert_eq!(value["detail"], actionable);
            assert!(actionable.contains(expected_words), "{actionable}");
            // Terminal and pending are separate answers, so an app polling for
            // completion can stop on one without parsing the other.
            assert!(value.get("effect_pending").is_none());
        }

        let plain = super::provider_error_from("library_error", &anyhow!("only"));
        assert!(plain.get("approval_closed").is_none());
    }

    use super::*;

    /// The media families the ffmpeg-backed media provider accepts must be
    /// recognised as `video/*`/`audio/*`, because `library_publish` uses that
    /// prefix to keep protected publishing on the media transcode path. Before
    /// this table was widened only `.mp4`/`.mp3` were, so every other
    /// container silently fell through to the EPC1 object path — a real
    /// regression that no test caught, since every protected-content test uses
    /// `.mp4` or `.mp3` filenames.
    #[test]
    fn mime_for_name_routes_every_media_family_to_the_media_path() {
        for name in [
            "clip.mov",
            "CLIP.MOV",
            "clip.mkv",
            "clip.webm",
            "clip.m4v",
            "clip.mp4",
            "clip.avi",
            "clip.3gp",
            "clip.flv",
            "clip.mpg",
            "clip.mpeg",
            "clip.ts",
            "clip.m2ts",
            "clip.wmv",
            "clip.vob",
        ] {
            let mime = mime_for_name(name);
            assert!(
                mime.starts_with("video/"),
                "{name} must stay on the media path, got {mime}"
            );
        }
        for name in [
            "song.mp3",
            "song.m4a",
            "song.aac",
            "song.wav",
            "song.flac",
            "song.ogg",
            "song.oga",
            "song.opus",
            "song.mka",
            "song.wma",
        ] {
            let mime = mime_for_name(name);
            assert!(
                mime.starts_with("audio/"),
                "{name} must stay on the media path, got {mime}"
            );
        }
    }

    /// Non-media names must NOT leak onto the media path, and anything the
    /// table does not know must stay `application/octet-stream` so
    /// `library_publish` refuses it instead of minting an un-openable object.
    /// `avif`/`heic`/`heif` matter specifically: ffmpeg's `mov` demuxer claims
    /// them, so a naive "whatever ffmpeg reads is media" list would capture
    /// still images.
    #[test]
    fn mime_for_name_keeps_non_media_off_the_media_path() {
        for (name, expected) in [
            ("notes.md", "text/plain"),
            ("notes.txt", "text/plain"),
            ("page.html", "text/html"),
            ("data.json", "application/json"),
            ("shot.png", "image/png"),
            ("shot.jpg", "image/jpeg"),
            ("shot.jpeg", "image/jpeg"),
            ("shot.gif", "image/gif"),
            ("book.pdf", "application/pdf"),
            ("bundle.tar", "application/x-tar"),
            ("bundle.tar.gz", "application/gzip"),
            ("bundle.tgz", "application/gzip"),
            ("bundle.zip", "application/zip"),
            ("shot.avif", "application/octet-stream"),
            ("shot.heic", "application/octet-stream"),
            ("shot.heif", "application/octet-stream"),
            ("model.glb", "application/octet-stream"),
            ("noextension", "application/octet-stream"),
        ] {
            assert_eq!(mime_for_name(name), expected, "{name}");
        }
    }

    /// The three protected viewer operations bind a session to
    /// `executable_actor`, which only the gateway proxy verifies. On the raw
    /// provider route every request field is caller-supplied, so they must be
    /// refused there rather than trust it.
    #[tokio::test]
    async fn raw_object_provider_route_refuses_protected_viewer_operations() {
        let registry = Arc::new(ProviderRegistry::new());
        let temp = tempfile::tempdir().unwrap();
        let provider = ObjectProvider::new(temp.path().to_path_buf(), Arc::downgrade(&registry));
        for request in [
            json!({
                "op": "open_viewer",
                "principal_id": "person:local:raw-viewer",
                "mint_id": "00".repeat(32),
                "executable_actor": "elacity-player",
            }),
            json!({
                "op": "read_viewer",
                "principal_id": "person:local:raw-viewer",
                "mint_id": "00".repeat(32),
                "viewer_session_handle": "00".repeat(32),
                "executable_actor": "elacity-player",
            }),
            json!({
                "op": "close_viewer",
                "principal_id": "person:local:raw-viewer",
                "mint_id": "00".repeat(32),
                "viewer_session_handle": "00".repeat(32),
                "executable_actor": "elacity-player",
            }),
        ] {
            let response = provider.send_raw(&request).await.unwrap();
            assert_eq!(response["status"], "error", "{request}");
            assert_eq!(
                response["message"], RUNTIME_CUSTODY_VIEWER_ROUTE_DENIED_MESSAGE,
                "{request}"
            );
        }
    }

    /// `chunk_index` is now a DECLARED and honoured selector on `read_viewer`
    /// (it names the object chunk to decrypt), so a request carrying one must
    /// no longer be refused as an unknown field — it must reach the ordinary
    /// viewer-route gate, which still refuses viewer operations on the raw
    /// provider route. An undeclared selector must still be a request error,
    /// which is what keeps a future third selector from being accepted and
    /// silently ignored.
    #[tokio::test]
    async fn raw_object_provider_route_parses_a_chunk_index_selector_and_denies_the_route() {
        let registry = Arc::new(ProviderRegistry::new());
        let temp = tempfile::tempdir().unwrap();
        let provider = ObjectProvider::new(temp.path().to_path_buf(), Arc::downgrade(&registry));
        let response = provider
            .send_raw(&json!({
                "op": "read_viewer",
                "principal_id": "person:local:raw-viewer",
                "mint_id": "00".repeat(32),
                "viewer_session_handle": "00".repeat(32),
                "executable_actor": "elacity-reader",
                "chunk_index": 0,
            }))
            .await
            .unwrap();
        assert_eq!(response["status"], "error", "{response}");
        assert_eq!(
            response["message"], RUNTIME_CUSTODY_VIEWER_ROUTE_DENIED_MESSAGE,
            "{response}"
        );

        let unknown_selector = provider
            .send_raw(&json!({
                "op": "read_viewer",
                "principal_id": "person:local:raw-viewer",
                "mint_id": "00".repeat(32),
                "viewer_session_handle": "00".repeat(32),
                "executable_actor": "elacity-reader",
                "frame_index": 0,
            }))
            .await
            .unwrap();
        assert_eq!(unknown_selector["status"], "error");
        assert_eq!(unknown_selector["code"], "invalid_request");
        assert!(
            unknown_selector["message"]
                .as_str()
                .unwrap_or_default()
                .contains("frame_index"),
            "{unknown_selector}"
        );
    }

    /// Documents edits text: a name routes to it only when its manifest
    /// accepts that extension, so a PDF or other binary never opens as text.
    #[test]
    fn documents_is_offered_only_for_extensions_its_manifest_accepts() {
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../capsules/documents/capsule.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let accepted: Vec<String> = manifest["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|interface| interface["methods"].as_array().unwrap().iter())
            .filter(|method| method["id"] == "document.open")
            .flat_map(|method| method["input_schema"]["accepts"].as_array().unwrap().iter())
            .flat_map(|accept| accept["extensions"].as_array().unwrap().iter())
            .map(|extension| extension.as_str().unwrap().to_string())
            .collect();
        assert!(!accepted.is_empty());
        for name in [
            "note.md",
            "note.txt",
            "letter.pdf",
            "photo.png",
            "bundle.zip",
            "clip.mp4",
            "song.mp3",
            "data.json",
            "page.html",
            "game.gba",
            "blob.bin",
        ] {
            let routed = super::viewer_ids_for_name(name).contains(&"documents");
            let accepts = accepted
                .iter()
                .any(|extension| name.ends_with(extension.as_str()));
            assert_eq!(
                routed, accepts,
                "{name}: Documents routing must match its manifest"
            );
        }
    }

    /// #449: a folder added to a copy or move source after the tree check
    /// is refused by the writer itself.
    #[cfg(unix)]
    #[test]
    fn copy_and_move_writers_refuse_a_folder_added_after_the_tree_check() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:library-late-child";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let rule = StartWalkRule::new(dir.path(), &root);
        let mut parent = format!("{root}/Documents");
        for level in 1..=14 {
            parent.push_str(&format!("/{level}"));
        }
        for writer in ["copy", "move"] {
            let from = library_target(
                dir.path(),
                principal_id,
                &format!("{root}/Documents/Source-{writer}"),
            )
            .unwrap();
            let to =
                library_target(dir.path(), principal_id, &format!("{parent}/{writer}")).unwrap();
            fs::create_dir_all(&from.path).unwrap();
            // The empty source lands 15 folders deep: allowed.
            rule.tree(dir.path(), &from.path, &to.uri).unwrap();
            // A folder added now would land 16 deep.
            fs::create_dir(from.path.join("late")).unwrap();
            let result = if writer == "copy" {
                copy_library_directory(dir.path(), principal_id, &rule, &from, &to)
            } else {
                move_library_directory(dir.path(), principal_id, &rule, &from, &to)
            };
            let message = result.unwrap_err().to_string();
            assert!(
                message.ends_with(&format!(
                    "{writer}/late was not saved: it would be more than 16 folders deep in \
                     Documents, and Home does not start with folders that deep. Save it fewer \
                     folders down."
                )),
                "{writer}: {message}"
            );
            assert!(!to.path.join("late").exists(), "{writer}");
            assert!(from.path.join("late").is_dir(), "{writer}");
        }
    }

    /// #449: an entry larger than its declared size is read at most one byte
    /// past the limit, then refused.
    #[test]
    fn archive_expansion_stops_reading_an_entry_larger_than_it_declares() {
        #[cfg(unix)]
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let mut expansion = ArchiveExpansion::new("Lies.zip");
        let mut body = std::io::Read::take(std::io::repeat(0), MAX_ARCHIVE_ENTRY_BYTES + 10);
        let message = expansion
            .read("lie.bin", 1, &mut body)
            .unwrap_err()
            .to_string();
        assert_eq!(
            message,
            "lie.bin in Lies.zip would be more than 100 MiB once extracted; Library extracts \
             files of up to 100 MiB from an archive."
        );
        assert_eq!(body.limit(), 9);
    }

    /// #449: the Spaces keep budget is enforced while a file is read: the
    /// read stops one byte past what is left.
    #[test]
    fn archive_keep_budget_stops_reading_at_what_is_left() {
        let mut expansion = ArchiveExpansion::with_keep_budget("Pack.zip", 10);
        let mut first = std::io::Read::take(std::io::repeat(1), 4);
        assert_eq!(expansion.read("a", 4, &mut first).unwrap().len(), 4);
        // Declares 4, holds 1 MiB: 6 bytes are left, so 7 are read.
        let mut second = std::io::Read::take(std::io::repeat(1), 1024 * 1024);
        let message = expansion.read("b", 4, &mut second).unwrap_err().to_string();
        assert_eq!(
            message,
            "The files selected in Pack.zip are more than 256 MiB; Spaces takes up to 256 MiB \
             from one archive at a time. Select fewer files."
        );
        assert_eq!(second.limit(), 1024 * 1024 - 7);
        // A declared size over what is left is refused before any read.
        let mut third = std::io::Read::take(std::io::repeat(1), 100);
        assert!(expansion.read("c", 100, &mut third).is_err());
        assert_eq!(third.limit(), 100);
    }

    /// #449: a tar whose long name or PAX record is over 1 MiB is refused by
    /// every tar reader before the record is held in memory.
    #[test]
    fn tar_readers_refuse_an_oversized_name_or_header_record() {
        const RECORD: u64 = 2 * 1024 * 1024;
        let refusal = "Big.tar.gz holds an entry name or header of more than 1 MiB; Library \
                       does not open archives like that.";
        for kind in [tar::EntryType::GNULongName, tar::EntryType::XHeader] {
            let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::default(),
            ));
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_size(RECORD);
            header.set_mode(0o644);
            header.as_gnu_mut().unwrap().name[..13].copy_from_slice(b"././@LongLink");
            header.set_cksum();
            builder
                .append(&header, std::io::Read::take(std::io::repeat(b'a'), RECORD))
                .unwrap();
            let mut file = tar::Header::new_gnu();
            file.set_size(1);
            file.set_mode(0o644);
            builder.append_data(&mut file, "x.txt", &b"x"[..]).unwrap();
            let bytes = builder.into_inner().unwrap().finish().unwrap();

            let listed =
                list_tar_archive_entries("Big.tar.gz", bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES);
            assert_eq!(listed.unwrap_err().to_string(), refusal, "{kind:?}");
            let previewed = preview_tar_archive_entry("Big.tar.gz", bytes.clone(), "x.txt");
            assert_eq!(previewed.err().unwrap().to_string(), refusal, "{kind:?}");
            let mut outcome = ArchiveExtractOutcome::new(BTreeSet::from(["x.txt".to_string()]));
            let mut written = 0;
            let selected = read_selected_archive_entries(
                "Big.tar.gz",
                bytes,
                None,
                &mut outcome,
                &mut |_, _| {
                    written += 1;
                    Ok(())
                },
            );
            assert_eq!(selected.unwrap_err().to_string(), refusal, "{kind:?}");
            assert_eq!(written, 0, "{kind:?}");
        }
    }

    /// #449: a GNU sparse entry is refused by every tar reader before the
    /// reader goes on, so its logical size cannot open room for a large
    /// long name after it.
    #[test]
    fn tar_readers_refuse_a_sparse_entry_before_a_large_long_name() {
        const LOGICAL: u64 = 512 * 1024 * 1024;
        const RECORD: u64 = 2 * 1024 * 1024;
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        // A sparse file of 512 MiB that stores no bytes.
        let mut sparse = tar::Header::new_gnu();
        sparse.set_entry_type(tar::EntryType::GNUSparse);
        sparse.set_path("hole.bin").unwrap();
        sparse.set_size(0);
        sparse.set_mode(0o644);
        let gnu = sparse.as_gnu_mut().unwrap();
        gnu.set_real_size(LOGICAL);
        gnu.sparse[0].set_offset(LOGICAL);
        gnu.sparse[0].set_length(0);
        sparse.set_cksum();
        builder.append(&sparse, std::io::empty()).unwrap();
        let mut long_name = tar::Header::new_gnu();
        long_name.set_entry_type(tar::EntryType::GNULongName);
        long_name.set_size(RECORD);
        long_name.set_mode(0o644);
        long_name.as_gnu_mut().unwrap().name[..13].copy_from_slice(b"././@LongLink");
        long_name.set_cksum();
        builder
            .append(
                &long_name,
                std::io::Read::take(std::io::repeat(b'a'), RECORD),
            )
            .unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(1);
        file.set_mode(0o644);
        builder.append_data(&mut file, "x.txt", &b"x"[..]).unwrap();
        let bytes = builder.into_inner().unwrap().finish().unwrap();
        let refusal =
            "Sparse.tar.gz holds a sparse file entry; Library does not open archives like that.";

        let listed =
            list_tar_archive_entries("Sparse.tar.gz", bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES);
        assert_eq!(listed.unwrap_err().to_string(), refusal);
        let previewed = preview_tar_archive_entry("Sparse.tar.gz", bytes.clone(), "x.txt");
        assert_eq!(previewed.err().unwrap().to_string(), refusal);
        let mut outcome = ArchiveExtractOutcome::new(BTreeSet::from(["x.txt".to_string()]));
        let mut written = 0;
        let selected = read_selected_archive_entries(
            "Sparse.tar.gz",
            bytes,
            None,
            &mut outcome,
            &mut |_, _| {
                written += 1;
                Ok(())
            },
        );
        assert_eq!(selected.unwrap_err().to_string(), refusal);
        assert_eq!(written, 0);
    }

    /// #449: a PAX sparse entry (a regular file header with `GNU.sparse.*`
    /// attributes) is refused by every tar reader, as a GNU sparse one is.
    #[cfg(unix)]
    #[test]
    fn tar_readers_refuse_a_pax_sparse_entry() {
        let pax_record = |key: &str, value: &str| {
            let body = format!(" {key}={value}\n");
            let mut len = body.len() + 1;
            while format!("{len}{body}").len() != len {
                len += 1;
            }
            format!("{len}{body}")
        };
        let records = [
            pax_record("GNU.sparse.major", "1"),
            pax_record("GNU.sparse.minor", "0"),
            pax_record("GNU.sparse.name", "hole.bin"),
            pax_record("GNU.sparse.realsize", "1048576"),
        ]
        .concat();
        let mut builder = tar::Builder::new(Vec::new());
        let mut pax = tar::Header::new_ustar();
        pax.set_entry_type(tar::EntryType::XHeader);
        pax.set_path("PaxHeaders/hole.bin").unwrap();
        pax.set_size(records.len() as u64);
        pax.set_mode(0o644);
        pax.set_cksum();
        builder.append(&pax, records.as_bytes()).unwrap();
        let mut file = tar::Header::new_ustar();
        file.set_path("GNUSparseFile.0/hole.bin").unwrap();
        file.set_size(4);
        file.set_mode(0o644);
        file.set_cksum();
        builder.append(&file, &b"0\n\n\n"[..]).unwrap();
        let bytes = builder.into_inner().unwrap();
        let refusal =
            "Pax.tar holds a sparse file entry; Library does not open archives like that.";

        let listed = list_tar_archive_entries("Pax.tar", bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES);
        assert_eq!(listed.unwrap_err().to_string(), refusal);
        let previewed =
            preview_tar_archive_entry("Pax.tar", bytes.clone(), "GNUSparseFile.0/hole.bin");
        assert_eq!(previewed.err().unwrap().to_string(), refusal);
        let mut outcome =
            ArchiveExtractOutcome::new(BTreeSet::from(["GNUSparseFile.0/hole.bin".to_string()]));
        let mut written = 0;
        let selected = read_selected_archive_entries(
            "Pax.tar",
            bytes.clone(),
            None,
            &mut outcome,
            &mut |_, _| {
                written += 1;
                Ok(())
            },
        );
        assert_eq!(selected.unwrap_err().to_string(), refusal);
        assert_eq!(written, 0);

        let dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:library-pax-sparse";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let root = crate::auth::principal_localhost_root(principal_id);
        let archive_uri = format!("{root}/Documents/Pax.tar");
        write_library_file_bytes(
            dir.path(),
            principal_id,
            &archive_uri,
            None,
            None,
            false,
            &bytes,
        )
        .unwrap();
        let target = library_target(dir.path(), principal_id, &archive_uri).unwrap();
        let context = LibraryContext::existing(dir.path(), principal_id).unwrap();
        let whole = extract_library_archive(dir.path(), &context, &target);
        assert_eq!(
            whole.unwrap_err().to_string(),
            "Documents/Pax.tar holds a sparse file entry; Library does not open archives like \
             that."
        );
    }

    /// A tar of a PAX global header with `global` bytes of records, an
    /// optional local PAX header with `local` bytes, and one file `x.txt`.
    fn tar_with_pax_headers(global: usize, local: Option<usize>) -> Vec<u8> {
        let record = |len: usize| {
            // "<len> comment=<value>\n", exactly `len` bytes.
            let digits = len.to_string().len();
            format!("{len} comment={}\n", "a".repeat(len - digits - 10))
        };
        let mut builder = tar::Builder::new(Vec::new());
        for (kind, len) in [
            (tar::EntryType::XGlobalHeader, Some(global)),
            (tar::EntryType::XHeader, local),
        ] {
            let Some(len) = len else { continue };
            let body = record(len);
            assert_eq!(body.len(), len);
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(kind);
            header.set_path("pax_global_header").unwrap();
            header.set_size(len as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, body.as_bytes()).unwrap();
        }
        let mut file = tar::Header::new_ustar();
        file.set_path("x.txt").unwrap();
        file.set_size(1);
        file.set_mode(0o644);
        file.set_cksum();
        builder.append(&file, &b"x"[..]).unwrap();
        builder.into_inner().unwrap()
    }

    /// #449: bytes a reader reads while inspecting a global PAX header are
    /// charged to the header allowance, so a 512 KiB global header cannot
    /// let a 1.25 MiB local one through.
    #[test]
    fn tar_readers_charge_a_global_pax_header_to_the_header_allowance() {
        const KIB: usize = 1024;
        let bytes = tar_with_pax_headers(512 * KIB, Some(1280 * KIB));
        let refusal = "Global.tar holds an entry name or header of more than 1 MiB; Library \
                       does not open archives like that.";
        let listed =
            list_tar_archive_entries("Global.tar", bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES);
        assert_eq!(listed.unwrap_err().to_string(), refusal);
        let previewed = preview_tar_archive_entry("Global.tar", bytes.clone(), "x.txt");
        assert_eq!(previewed.err().unwrap().to_string(), refusal);
        let mut outcome = ArchiveExtractOutcome::new(BTreeSet::from(["x.txt".to_string()]));
        let mut written = 0;
        let selected =
            read_selected_archive_entries("Global.tar", bytes, None, &mut outcome, &mut |_, _| {
                written += 1;
                Ok(())
            });
        assert_eq!(selected.unwrap_err().to_string(), refusal);
        assert_eq!(written, 0);
    }

    /// A list has as many entries as a caller asks for, and never more than
    /// can be extracted, or than 8 MiB of names.
    #[test]
    fn a_list_of_an_archive_ends_where_the_caller_or_its_names_say() {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let zip_of = |count: usize, name: &str| {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            for index in 0..count {
                zip.start_file(format!("{index:05}{name}"), options)
                    .unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let mut tar = tar::Builder::new(Vec::new());
        for index in 0..600 {
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            header.set_mode(0o644);
            tar.append_data(&mut header, format!("{index:05}"), &b""[..])
                .unwrap();
        }
        let (zip, tar) = (zip_of(600, ""), tar.into_inner().unwrap());
        for (most, wanted, truncated) in [
            (7, 7, Some("list_limit")),
            (600, 600, None),
            (10_000, 600, None),
        ] {
            let zip = list_zip_archive_entries(zip.clone(), most).unwrap();
            let tar = list_tar_archive_entries("Many.tar", tar.clone(), most).unwrap();
            assert_eq!((zip.0.len(), zip.1), (wanted, truncated), "zip, {most}");
            assert_eq!((tar.0.len(), tar.1), (wanted, truncated), "tar, {most}");
        }
        let name = "n".repeat(59_995);
        let (rows, truncated) = list_zip_archive_entries(zip_of(200, &name), 10_000).unwrap();
        assert_eq!(rows.len(), MAX_ARCHIVE_LIST_NAME_BYTES / 60_000);
        assert_eq!(truncated, Some("name_limit"));
    }

    /// #449: a small global PAX header, as `git archive` writes, still
    /// lists and previews.
    #[test]
    fn tar_readers_accept_a_git_archive_global_pax_header() {
        let bytes = tar_with_pax_headers(52, None);
        let (rows, truncated) =
            list_tar_archive_entries("Git.tar", bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES).unwrap();
        assert_eq!(truncated, None);
        assert!(
            rows.iter()
                .any(|row| row["path"] == "x.txt" && row["safety"]["status"] == "safe"),
            "{rows:?}"
        );
        let preview = preview_tar_archive_entry("Git.tar", bytes, "x.txt").unwrap();
        assert_eq!(preview.bytes, b"x");
    }

    /// #449: a folder made at the extraction's destination by another
    /// request after the check refuses the extraction; nothing is written
    /// and the other request's file stays.
    #[cfg(unix)]
    #[test]
    fn whole_extraction_refuses_a_destination_made_after_the_check() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:library-destination-race";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let root = crate::auth::principal_localhost_root(principal_id);
        let archive_uri = format!("{root}/Documents/Pack.zip");
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file("ok.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"extracted").unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        write_library_file_bytes(
            dir.path(),
            principal_id,
            &archive_uri,
            None,
            None,
            false,
            &bytes,
        )
        .unwrap();
        let target = library_target(dir.path(), principal_id, &archive_uri).unwrap();

        EXTRACT_BEFORE_WRITE_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|destination: &Path| {
                fs::create_dir(destination).unwrap();
                fs::write(destination.join("ok.txt"), b"theirs").unwrap();
            }));
        });
        let context = LibraryContext::existing(dir.path(), principal_id).unwrap();
        let message = extract_library_archive(dir.path(), &context, &target)
            .unwrap_err()
            .to_string();
        assert_eq!(
            message,
            "Documents/Pack appeared while the archive was being checked, so nothing was \
             extracted. Try again."
        );
        let theirs = library_target(
            dir.path(),
            principal_id,
            &format!("{root}/Documents/Pack/ok.txt"),
        )
        .unwrap();
        assert_eq!(fs::read(&theirs.path).unwrap(), b"theirs");
    }

    #[test]
    fn archive_entry_path_refuses_root_drive_and_climb_on_every_platform() {
        let refused = [
            "/a.txt",
            "\\a.txt",
            "C:\\a.txt",
            "C:/a.txt",
            "C:a.txt",
            "c:",
            "\\\\server\\share\\a.txt",
            "//server/share/a.txt",
            "\\\\?\\C:\\a.txt",
            "\\\\.\\C:\\a.txt",
            "../a.txt",
            "..\\a.txt",
            "Nested/../../a.txt",
            "Nested/../a.txt",
            "Nested\\..\\..\\a.txt",
            "a\0.txt",
        ];
        let accepted: Vec<&str> = refused
            .into_iter()
            .filter(|name| archive_entry_path(name).is_ok())
            .collect();
        assert!(accepted.is_empty(), "accepted hostile names: {accepted:?}");

        for (name, path) in [
            ("a.txt", "a.txt"),
            ("./a.txt", "a.txt"),
            ("Nested/a.txt", "Nested/a.txt"),
            ("Nested/", "Nested"),
            ("Nested/C:a.txt", "Nested/C:a.txt"),
            ("./", ""),
        ] {
            assert_eq!(archive_entry_path(name).unwrap(), path, "{name:?}");
        }
    }

    /// The list, preview and selected-extract readers, called directly (past
    /// the check on the entry a person asks for): an entry whose name is
    /// rooted, has a drive or UNC prefix, or climbs is shown as blocked and is
    /// never matched, previewed or written, in ZIP and in tar.
    #[test]
    fn archive_readers_block_root_drive_unc_and_climb_entry_names() {
        use std::io::Write as _;

        let reason = "library archive entry path must be relative and safe";
        let mut failures = Vec::new();
        for entry_name in [
            "C:/drive-slash-escape.txt",
            "C:\\drive-backslash-escape.txt",
            "\\\\server\\share\\unc-escape.txt",
            "/etc/absolute-escape.txt",
            "../dotdot-escape.txt",
        ] {
            let leaf = entry_name.rsplit(['/', '\\']).next().unwrap();
            for archive_name in ["Case.zip", "Case.tar"] {
                let label = format!("{archive_name} {entry_name:?}");
                let bytes = if archive_name.ends_with(".zip") {
                    let options = zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Stored);
                    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
                    writer.start_file(entry_name, options).unwrap();
                    writer.write_all(b"escape").unwrap();
                    writer.start_file("safe.txt", options).unwrap();
                    writer.write_all(b"safe").unwrap();
                    writer.finish().unwrap().into_inner()
                } else {
                    // `tar::Builder` refuses these names, so write the header
                    // name byte for byte.
                    let mut builder = tar::Builder::new(Vec::new());
                    for (name, body) in [(entry_name, b"escape".as_slice()), ("safe.txt", b"safe")]
                    {
                        let mut header = tar::Header::new_gnu();
                        header.as_gnu_mut().unwrap().name[..name.len()]
                            .copy_from_slice(name.as_bytes());
                        header.set_entry_type(tar::EntryType::Regular);
                        header.set_size(body.len() as u64);
                        header.set_mode(0o644);
                        header.set_cksum();
                        builder.append(&header, body).unwrap();
                    }
                    builder.into_inner().unwrap()
                };
                let zip = archive_name.ends_with(".zip");

                let (rows, _) = if zip {
                    list_zip_archive_entries(bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES)
                } else {
                    list_tar_archive_entries(archive_name, bytes.clone(), MAX_ARCHIVE_LIST_ENTRIES)
                }
                .unwrap();
                let hostile_rows: Vec<&Value> = rows
                    .iter()
                    .filter(|row| row["path"] != "safe.txt")
                    .collect();
                if hostile_rows.len() != 1
                    || hostile_rows[0]["kind"] != "blocked"
                    || hostile_rows[0]["safety"]["reason"] != reason
                {
                    failures.push(format!("{label} list: {hostile_rows:?}"));
                }

                for selected in [entry_name, leaf] {
                    let preview = if zip {
                        preview_zip_archive_entry(bytes.clone(), selected)
                    } else {
                        preview_tar_archive_entry(archive_name, bytes.clone(), selected)
                    };
                    if let Ok(preview) = preview {
                        failures.push(format!(
                            "{label} preview {selected:?}: {:?}",
                            String::from_utf8_lossy(&preview.bytes)
                        ));
                    }
                }

                let requested = BTreeSet::from([entry_name.to_string(), leaf.to_string()]);
                let mut outcome = ArchiveExtractOutcome::new(requested);
                let mut writes = Vec::new();
                read_selected_archive_entries(
                    archive_name,
                    bytes,
                    None,
                    &mut outcome,
                    &mut |write, _| {
                        writes.push(write);
                        Ok(())
                    },
                )
                .unwrap();
                if !writes.is_empty()
                    || outcome.blocked.len() != 1
                    || outcome.blocked[0]["reason"] != reason
                {
                    failures.push(format!(
                        "{label} selected: writes={writes:?} blocked={:?}",
                        outcome.blocked
                    ));
                }
            }
            if selected_archive_entries(&[entry_name.to_string()]).is_ok() {
                failures.push(format!("selection {entry_name:?} accepted"));
            }
        }
        assert!(
            failures.is_empty(),
            "{} reader checks failed:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn object_provider_exposes_object_scheme_only() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = ObjectProvider::new(PathBuf::new(), Arc::downgrade(&registry));
        let schemes = provider.schemes();

        assert!(schemes.contains(&"object"));
        assert!(!schemes.contains(&"library"));
        assert_eq!(provider.name(), "object-provider");
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires ELASTOS_LIVE_IPFS_PROVIDER_BIN and ELASTOS_LIVE_IPFS_DATA_DIR"]
    async fn library_live_ipfs_publish_provider_route_smoke() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let Ok(ipfs_provider_bin) = std::env::var("ELASTOS_LIVE_IPFS_PROVIDER_BIN") else {
            eprintln!("skipping live Library publish smoke: ELASTOS_LIVE_IPFS_PROVIDER_BIN unset");
            return;
        };
        let Ok(ipfs_data_dir) = std::env::var("ELASTOS_LIVE_IPFS_DATA_DIR") else {
            eprintln!("skipping live Library publish smoke: ELASTOS_LIVE_IPFS_DATA_DIR unset");
            return;
        };
        let ipfs_provider_bin = PathBuf::from(ipfs_provider_bin);
        let ipfs_data_dir = PathBuf::from(ipfs_data_dir);
        assert!(
            ipfs_provider_bin.is_file(),
            "ipfs-provider missing: {}",
            ipfs_provider_bin.display()
        );
        assert!(
            ipfs_data_dir.is_dir(),
            "IPFS data dir missing: {}",
            ipfs_data_dir.display()
        );

        let dir = Arc::new(tempfile::tempdir().unwrap());
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let ipfs_config = elastos_runtime::provider::BridgeProviderConfig {
            base_path: ipfs_data_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let bridge = Arc::new(
            crate::test_support::on_provider_runtime(
                elastos_runtime::provider::ProviderBridge::spawn_ipfs(
                    &crate::test_support::fixture_executable(&ipfs_provider_bin),
                    ipfs_config,
                    &ipfs_data_dir,
                ),
            )
            .await
            .expect("spawn live ipfs-provider"),
        );
        let settling = bridge.clone();
        let dir_hold = dir.clone();
        heavy.keep_until_released(dir_hold);
        heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let ipfs_provider: Arc<dyn Provider> = Arc::new(
            elastos_runtime::provider::CapsuleProvider::with_scheme(Arc::clone(&bridge), "ipfs"),
        );
        registry
            .register_sub_provider("ipfs", ipfs_provider)
            .await
            .unwrap();
        let content_provider = Arc::new(crate::content::ContentProvider::new(
            dir.path().to_path_buf(),
            Arc::downgrade(&registry),
        ));
        crate::provider_claims::replace_builtin(&registry, "test", content_provider.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("content", content_provider)
            .await
            .unwrap();

        let principal_id = "did:key:z6MklibraryLiveIpfsSmoke";
        let roots = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "roots",
                "principal_id": principal_id,
            }),
        )
        .await;
        assert_eq!(roots["status"], "ok", "{roots}");
        let public_uri = roots["data"]["roots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|root| root["id"] == "public")
            .and_then(|root| root["uri"].as_str())
            .expect("public Library root")
            .to_string();

        let body = format!("Library live IPFS provider route smoke {}\n", now_ts());
        let file_uri = format!("{public_uri}/library-live-ipfs-provider-smoke.txt");
        let write = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "data": base64::engine::general_purpose::STANDARD.encode(body.as_bytes()),
            }),
        )
        .await;
        assert_eq!(write["status"], "ok", "{write}");
        let revision = write["data"]["object"]["revision"]
            .as_str()
            .expect("write revision")
            .to_string();

        let publish = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "publish",
                "principal_id": principal_id,
                "uri": file_uri,
                "if_revision": revision,
            }),
        )
        .await;
        assert_eq!(publish["status"], "ok", "{publish}");
        let cid = publish["data"]["cid"].as_str().expect("publish cid");
        assert!(!cid.trim().is_empty());
        assert_eq!(publish["data"]["uri"], format!("elastos://{cid}"));
        assert_eq!(publish["data"]["availability"]["status"], "local_pinned");
        assert_eq!(publish["data"]["object"]["published_cid"], cid);

        let status = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "status",
                "principal_id": principal_id,
                "uri": file_uri,
            }),
        )
        .await;
        assert_eq!(status["status"], "ok", "{status}");
        assert_eq!(status["data"]["published"]["cid"], cid);

        bridge
            .shutdown()
            .await
            .expect("shutdown live ipfs-provider");
        println!("library live IPFS provider route cid={cid}");
    }

    /// Agent journals live under `.AppData/Agents/` and are written only by the
    /// Runtime's protected storage with a revision precondition. No Library
    /// operation may read, write, move, copy, rename into, or trash them.
    #[cfg(unix)]
    #[tokio::test]
    async fn agent_journals_are_not_library_objects() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkAgentsAreaLibrary";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let root = crate::auth::principal_localhost_root(principal_id);
        let journal = format!("{root}/.AppData/Agents/demo-agent/tasks/task-1/journal");
        let doc = format!("{root}/Documents/x.txt");
        let call = |request: Value| {
            let registry = Arc::clone(&registry);
            let dir = dir.path().to_path_buf();
            async move { handle_object_provider_runtime_request(&dir, registry, &request).await }
        };
        let data = base64::engine::general_purpose::STANDARD.encode(b"forged");
        let wrote = call(json!({
            "op": "write", "principal_id": principal_id, "uri": doc, "data": data,
        }))
        .await;
        assert_eq!(wrote["status"], "ok", "{wrote}");
        let made = call(json!({
            "op": "mkdir", "principal_id": principal_id,
            "parent_uri": format!("{root}/.AppData"), "name": "Agentz",
        }))
        .await;
        assert_eq!(made["status"], "ok", "{made}");
        for request in [
            json!({ "op": "write", "principal_id": principal_id, "uri": journal, "data": data }),
            json!({
                "op": "write", "principal_id": principal_id, "data": data,
                "uri": format!("{root}/.appdata/AGENTS/demo-agent/tasks/task-1/journal"),
            }),
            json!({ "op": "read", "principal_id": principal_id, "uri": journal }),
            json!({ "op": "stat", "principal_id": principal_id, "uri": journal }),
            json!({ "op": "list", "principal_id": principal_id, "uri": format!("{root}/.AppData/Agents") }),
            json!({ "op": "trash", "principal_id": principal_id, "uri": journal }),
            json!({
                "op": "mkdir", "principal_id": principal_id,
                "parent_uri": format!("{root}/.AppData/Agents"), "name": "demo-agent",
            }),
            json!({
                "op": "move", "principal_id": principal_id, "uri": doc,
                "target_parent_uri": format!("{root}/.AppData/Agents"),
            }),
            json!({
                "op": "copy", "principal_id": principal_id, "uri": doc,
                "target_parent_uri": format!("{root}/.AppData/Agents/demo-agent"),
            }),
            json!({
                "op": "rename", "principal_id": principal_id,
                "uri": format!("{root}/.AppData/Agentz"), "name": "Agents",
            }),
        ] {
            let response = call(request.clone()).await;
            assert_eq!(response["status"], "error", "{request} -> {response}");
        }
        let agents = rooted_localhost_fs_path(
            dir.path(),
            format!("{root}/.AppData/Agents")
                .strip_prefix("localhost://")
                .unwrap(),
        )
        .unwrap();
        assert!(
            !agents.exists(),
            "nothing may create the Agents folder through Library"
        );
        let doc_path =
            rooted_localhost_fs_path(dir.path(), doc.strip_prefix("localhost://").unwrap())
                .unwrap();
        assert!(doc_path.exists(), "the document stays where it was");
    }

    /// One of every request, with an address in every field that takes text.
    /// The list below makes the requests and the match, so a new request or a
    /// new field does not compile until it stands here.
    macro_rules! one_of_every_request {
        ($($variant:ident { $($field:ident: $value:expr),* $(,)? }),* $(,)?) => {
            fn one_of_every_request() -> Vec<ObjectProviderRequest> {
                vec![$(ObjectProviderRequest::$variant { $($field: $value),* }),*]
            }
            fn is_in_the_list(request: &ObjectProviderRequest) {
                match request { $(ObjectProviderRequest::$variant { .. } => {}),* }
            }
        };
    }

    fn at() -> String {
        crate::app_data::tests::ADDRESS.into()
    }
    fn maybe() -> Option<String> {
        Some(at())
    }
    fn open() -> Option<Value> {
        Some(json!({"any": [at()], "data": at(), "content": {"data": at()}}))
    }
    fn item() -> crate::protected_content_market::RuntimeMarketBuyItemClaim {
        crate::protected_content_market::RuntimeMarketBuyItemClaim {
            chain_namespace: at(),
            network: at(),
            ledger: at(),
            token_id: at(),
            kid: maybe(),
        }
    }
    fn terms() -> Option<Box<LibraryPublishProtectionRequest>> {
        let listing = LibraryPublishListingRequest {
            title: at(),
            description: at(),
            category: at(),
            tags: vec![at()],
            thumbnail: Some(LibraryPublishThumbnailRequest {
                mime: at(),
                bytes_base64: at(),
            }),
            royalties: vec![LibraryPublishRoyaltyRequest {
                address: at(),
                units: 1,
            }],
            access_method: maybe(),
            reseller_cut: Some(1),
            adult: false,
            licensing: open(),
            legal_attestation: open(),
        };
        let terms = RuntimeCustodyPublishTerms {
            copies: at(),
            price: at(),
            channel: at(),
            pay_token: maybe(),
            listing: Some(listing),
            new_attempt: false,
            pool_did: maybe(),
        };
        let request = LibraryPublishProtectionRequest::RuntimeCustody(Box::new(terms));
        Some(Box::new(request))
    }

    one_of_every_request! {
        Roots { principal_id: at() },
        List { principal_id: at(), uri: maybe(), from: 0, max: None, ahead: false, rows: false },
        Stat { principal_id: at(), uri: at() },
        Search { principal_id: at(), query: at(), limit: None, look: false },
        Read { principal_id: at(), uri: at() },
        Download { principal_id: at(), uri: at() },
        ExtractArchive { principal_id: at(), uri: at(), if_revision: maybe() },
        ArchiveEntries { principal_id: at(), uri: at(), most: None },
        ArchivePreviewEntry { principal_id: at(), uri: at(), entry: at(), entry_number: Some(0), if_revision: maybe() },
        ArchiveExtractEntries { principal_id: at(), uri: at(), destination_uri: at(),
            entries: vec![at()], entry_numbers: Some(BTreeSet::from([0])), conflict_policy: maybe(),
            if_revision: maybe(), cancel: false, create_new_destination: false, if_destination: maybe() },
        CompressArchive { principal_id: at(), uri: maybe(), uris: vec![at()], if_revision: maybe() },
        Write { principal_id: at(), uri: at(), data: at(), mime: maybe(), if_revision: maybe(),
            create_only: false },
        Mkdir { principal_id: at(), parent_uri: at(), name: at() },
        Rename { principal_id: at(), uri: at(), name: at(), if_revision: maybe() },
        Move { principal_id: at(), uri: at(), target_parent_uri: at(), if_revision: maybe() },
        Copy { principal_id: at(), uri: at(), target_parent_uri: at(), if_revision: maybe() },
        Trash { principal_id: at(), uri: at(), if_revision: maybe() },
        Restore { principal_id: at(), uri: at(), target_uri: maybe(), if_revision: maybe() },
        DeletePermanently { principal_id: at(), uri: at(), if_revision: maybe() },
        EmptyTrash { principal_id: at(), if_revision: maybe(), stays: vec![at()] },
        Status { principal_id: at(), uri: at() },
        Sync { principal_id: at(), uri: at() },
        Events { principal_id: at(), uri: maybe(), since: None, limit: None },
        Publish { principal_id: at(), uri: at(), if_revision: maybe(), protection: terms() },
        PublishProgress { principal_id: at(), uri: at(), custody_mint_id: maybe() },
        Unpublish { principal_id: at(), uri: at(), if_revision: maybe() },
        Repair { principal_id: at(), uri: at(), only_shared: false },
        DiscardProtection { principal_id: at(), uri: at() },
        UnfinishedProtections { principal_id: at(), uri: at() },
        Share { principal_id: at(), uri: at(), recipients: vec![at()], policy: maybe(),
            key_release_policy: maybe() },
        SharedAccess { principal_id: at(), uri: at(), recipient: at(), recipient_proof: open() },
        ListRuntimeCustody { principal_id: at() },
        ImportRuntimeCustody { principal_id: at(), listing_uri: at() },
        Buy { principal_id: at(), mint_id: at() },
        BuyOffer { principal_id: at(), item: item(), asset_uri: at(), seller: at(),
            agreed: crate::protected_content_market::RuntimeMarketAgreedTerms {
                price: at(), pay_token: at(), quantity: at() } },
        DownloadOwnedCopy { principal_id: at(), mint_id: maybe(), item: Some(item()) },
        OpenViewer { principal_id: at(), mint_id: at(), executable_actor: maybe(),
            launch_id: maybe(), proof_binding_id: maybe(), session_id: maybe(),
            grant_id: maybe() },
        ReadViewer { principal_id: at(), mint_id: at(), viewer_session_handle: at(),
            executable_actor: maybe(), launch_id: maybe(), proof_binding_id: maybe(),
            session_id: maybe(), grant_id: maybe(), segment_index: None, chunk_index: None },
        CloseViewer { principal_id: at(), mint_id: at(), viewer_session_handle: at(),
            executable_actor: maybe(), launch_id: maybe(), proof_binding_id: maybe(),
            session_id: maybe(), grant_id: maybe() },
    }

    /// No request of an app carries the address of another app's folder to
    /// Library, in any field at any depth.
    #[test]
    fn no_library_request_carries_the_address_of_another_app() {
        let mut texts = 0;
        for request in one_of_every_request() {
            is_in_the_list(&request);
            let mut body = serde_json::to_value(&request).unwrap();
            let op = body["op"].as_str().unwrap().to_owned();
            body.as_object_mut().unwrap().remove("op");
            texts += body.to_string().matches(&at()).count();
            // The one field that holds the bytes of a file.
            let saved: &[&str] = match op.as_str() {
                "write" => &["/data"],
                _ => &[],
            };
            let uri = format!("elastos://object/{op}");
            crate::app_data::tests::no_field_leads_to_another_app(&uri, &op, &body, saved);
        }
        assert!(texts > 150, "the requests hold only {texts} addresses");
    }

    /// Home may stop at any moment of a restore, also between the move and the
    /// answer. The second restore ends in the same place, with everything in it
    /// and nothing left in Trash. What another folder there holds stays as it is.
    #[cfg(unix)]
    #[test]
    fn a_restore_that_stopped_anywhere_ends_in_the_same_place() {
        let principal_id = "did:key:z6MkStoppedRestore";
        let read_link = |path: PathBuf| std::fs::read_link(path).unwrap();
        for (occupied, linked, folder) in [
            (false, true, true),
            (true, true, true),
            (false, false, true),
            (true, false, true),
            (false, false, false),
            (true, false, false),
        ] {
            let mut stops_after_the_move = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the restore never ends");
                let case = format!("occupied {occupied}, links {linked}, folder {folder}, {steps}");
                let dir = tempfile::tempdir().unwrap();
                crate::auth::store_test_human_principal(dir.path(), principal_id);
                let root = crate::auth::principal_localhost_root(principal_id);
                let place = |below: &str| {
                    rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap()
                };
                let run = |mut request: Value| {
                    request["principal_id"] = json!(principal_id);
                    let request = ObjectProviderRequest::deserialize(&request).unwrap();
                    handle_library_request(dir.path(), request)
                };
                let files: &[&str] = match folder {
                    true => &["/photo.txt", "/inner/note.txt"],
                    false => &[""],
                };
                std::fs::create_dir_all(place("Documents")).unwrap();
                for file in files {
                    let uri = format!("{root}/Documents/tour{file}");
                    run(json!({"op": "write", "uri": uri, "data": "eA=="})).unwrap();
                }
                let links: &[&str] = match linked {
                    true => &["/way", "/inner/way", "/only/way"],
                    false => &[],
                };
                for link in links {
                    let link = place(&format!("Documents/tour{link}"));
                    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                    std::os::unix::fs::symlink("elsewhere", link).unwrap();
                }
                let tour = format!("{root}/Documents/tour");
                let trashed = run(json!({"op": "trash", "uri": tour})).unwrap();
                let in_trash = trashed["object"]["uri"].as_str().unwrap().to_string();
                if occupied {
                    std::fs::create_dir(place("Documents/tour")).unwrap();
                    std::fs::write(place("Documents/tour/other.txt"), b"another").unwrap();
                }

                let restore = json!({"op": "restore", "uri": in_trash});
                STOP_AFTER.with(|left| left.set(Some(steps)));
                let first = run(restore.clone());
                let stopped = STOP_AFTER.with(|left| left.replace(None)) == Some(0);
                let trash = || std::fs::read_dir(place(".Trash")).unwrap().count();
                if trash() > 0 {
                    assert!(stopped, "{case}: {first:?}");
                    let gone = |file: &&str| !place(&format!(".Trash/tour{file}")).exists();
                    stops_after_the_move += usize::from(files.iter().all(gone));
                    let second = run(restore).unwrap_or_else(|error| panic!("{case}: {error:#}"));
                    assert!(
                        second.get("links_left_behind").is_none(),
                        "{case}: {second}"
                    );
                }
                assert_eq!(trash(), 0, "{case}");
                let entries = std::fs::read_dir(place("Documents")).unwrap();
                let mut names: Vec<_> = entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect();
                names.sort();
                assert_eq!(names.len(), 1 + usize::from(occupied), "{case}: {names:?}");
                assert_eq!(names[0], "tour", "{case}");
                if occupied {
                    let other = std::fs::read_dir(place("Documents/tour")).unwrap();
                    assert_eq!(other.count(), 1, "{case}");
                    let other = std::fs::read(place("Documents/tour/other.txt")).unwrap();
                    assert_eq!(other, b"another", "{case}");
                }
                let restored = format!("Documents/{}", names.last().unwrap());
                for file in files {
                    let file = place(&format!("{restored}{file}"));
                    assert_eq!(std::fs::read(file).unwrap(), b"x", "{case}");
                }
                for link in links {
                    let link = read_link(place(&format!("{restored}{link}")));
                    assert_eq!(link, Path::new("elsewhere"), "{case}");
                }
                if !stopped {
                    break;
                }
            }
            assert!(
                !linked || stops_after_the_move > 0,
                "no stop after the move"
            );
        }
    }

    /// Home may stop at any moment of a rename or a move of a folder, also
    /// between the move and the answer. The same request then finishes it: one
    /// folder holds everything, and what is beside it stays as it is.
    #[cfg(unix)]
    #[test]
    fn a_folder_whose_rename_or_move_stopped_anywhere_is_whole_again() {
        let principal_id = "did:key:z6MkStoppedRename";
        let files = ["/photo.txt", "/inner/note.txt"];
        for (moves, linked) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut finished = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the move never ends");
                let case = format!("moves {moves}, links {linked}, {steps}");
                let dir = tempfile::tempdir().unwrap();
                crate::auth::store_test_human_principal(dir.path(), principal_id);
                let root = crate::auth::principal_localhost_root(principal_id);
                let place = |below: &str| {
                    rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap()
                };
                let run = |mut request: Value| {
                    request["principal_id"] = json!(principal_id);
                    let request = ObjectProviderRequest::deserialize(&request).unwrap();
                    handle_library_request(dir.path(), request)
                };
                let tour = format!("{root}/Documents/tour");
                for file in files {
                    let uri = format!("{tour}{file}");
                    run(json!({"op": "write", "uri": uri, "data": "eA=="})).unwrap();
                }
                let links: &[&str] = match linked {
                    true => &["/way", "/inner/way", "/only/way"],
                    false => &[],
                };
                for link in links {
                    let link = place(&format!("Documents/tour{link}"));
                    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
                    std::os::unix::fs::symlink("elsewhere", link).unwrap();
                }
                // The move finds this name taken and takes another one.
                std::fs::create_dir_all(place("Pictures/tour")).unwrap();
                std::fs::write(place("Pictures/tour/other.txt"), b"another").unwrap();
                let request = match moves {
                    true => json!({
                        "op": "move", "uri": tour, "target_parent_uri": format!("{root}/Pictures"),
                    }),
                    false => json!({"op": "rename", "uri": tour, "name": "tour 2025"}),
                };

                STOP_AFTER.with(|left| left.set(Some(steps)));
                let first = run(request.clone());
                let stopped = STOP_AFTER.with(|left| left.replace(None)) == Some(0);
                if place("Documents/tour").exists() {
                    assert!(stopped, "{case}: {first:?}");
                    let second = run(request).unwrap_or_else(|error| panic!("{case}: {error:#}"));
                    assert!(second.get("links_left_behind").is_none(), "{case}");
                    finished += 1;
                }
                assert!(!place("Documents/tour").exists(), "{case}");
                let new = match moves {
                    true => {
                        let folders = std::fs::read_dir(place("Pictures")).unwrap();
                        let mut names: Vec<_> = folders
                            .map(|folder| folder.unwrap().file_name().into_string().unwrap())
                            .collect();
                        names.sort();
                        assert_eq!(names.len(), 2, "{case}: {names:?}");
                        assert_eq!(names[0], "tour", "{case}");
                        format!("Pictures/{}", names[1])
                    }
                    false => "Documents/tour 2025".to_string(),
                };
                for file in files {
                    let file = place(&format!("{new}{file}"));
                    assert_eq!(std::fs::read(file).unwrap(), b"x", "{case}");
                }
                for link in links {
                    let link = std::fs::read_link(place(&format!("{new}{link}"))).unwrap();
                    assert_eq!(link, Path::new("elsewhere"), "{case}");
                }
                let other = std::fs::read(place("Pictures/tour/other.txt")).unwrap();
                assert_eq!(other, b"another", "{case}");
                if !stopped {
                    break;
                }
            }
            assert!(
                finished > 10,
                "moves {moves}: only {finished} stops in the middle"
            );
        }
    }

    /// Home may stop at any moment while "Trip.jpg" becomes "trip.jpg". Whatever was
    /// reached, the person sees every file, with its ending, and can finish it.
    #[cfg(unix)]
    #[test]
    fn a_letter_case_rename_that_stopped_anywhere_hides_nothing() {
        let id = "did:key:z6MkStoppedCaseRename";
        for (old, new, files) in [
            ("Trip.jpg", "trip.jpg", &[""][..]),
            ("Tour", "tour", &["/photo.txt", "/inner/note.txt"][..]),
        ] {
            let mut between = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the rename never ends");
                let case = format!("{old}, {steps}");
                let dir = tempfile::tempdir().unwrap();
                crate::auth::store_test_human_principal(dir.path(), id);
                let context = LibraryContext::existing(dir.path(), id).unwrap();
                let parent = format!("{}/Documents", context.root());
                let run = |mut request: Value| {
                    request["principal_id"] = json!(id);
                    let request = ObjectProviderRequest::deserialize(&request).unwrap();
                    handle_library_request(dir.path(), request)
                };
                for file in files {
                    let uri = format!("{parent}/{old}{file}");
                    run(json!({"op": "write", "uri": uri, "data": "eA=="})).unwrap();
                }
                let folder = rooted_localhost_fs_path(dir.path(), &parent).unwrap();
                let names = || -> Vec<String> {
                    let entries = std::fs::read_dir(&folder).unwrap();
                    let names = entries.map(|entry| entry.unwrap().file_name());
                    let names = names.map(|name| name.into_string().unwrap());
                    names.filter(|name| !name.starts_with('.')).collect()
                };
                let to = format!("{parent}/{new}");
                // Both steps even on a disk that tells letter case apart.
                let through_a_free_name = || -> anyhow::Result<()> {
                    let from = format!("{parent}/{old}");
                    let from = library_target_in_context(dir.path(), &context, &from)?;
                    let note = move_note(dir.path(), &context, &from)?;
                    rename_through_a_free_name(dir.path(), &context, &from, &parent, &to, note)?;
                    Ok(())
                };
                STOP_AFTER.with(|left| left.set(Some(steps)));
                let first = through_a_free_name();
                let stopped = STOP_AFTER.with(|left| left.replace(None)) == Some(0);
                assert!(stopped || first.is_ok(), "{case}: {first:?}");
                let seen = names();
                for file in files {
                    let there = |name: &String| folder.join(format!("{name}{file}")).exists();
                    assert!(seen.iter().any(there), "{case}: {file} is hidden: {seen:?}");
                }
                let ending = Path::new(old).extension();
                let keeps = |name: &String| Path::new(name).extension() == ending;
                assert!(seen.iter().all(keeps), "{case}: {seen:?}");
                if seen.iter().any(|name| name == old) {
                    through_a_free_name().unwrap_or_else(|error| panic!("{case}: {error:#}"));
                } else if let Some(name) = seen.iter().find(|name| *name != new) {
                    between += 1;
                    let uri = format!("{parent}/{name}");
                    let request = json!({"op": "rename", "uri": uri, "name": new});
                    run(request).unwrap_or_else(|error| panic!("{case}: {error:#}"));
                }
                assert_eq!(names(), [new], "{case}");
                for file in files {
                    let file = std::fs::read(folder.join(format!("{new}{file}"))).unwrap();
                    assert_eq!(file, b"x", "{case}");
                }
                if !stopped {
                    break;
                }
            }
            assert!(between > 0, "{old}: no stop between the two names");
        }
        assert_eq!(passing_name(".env"), ".env (renaming)");
        assert_eq!(
            passing_name("v1.0 of the plan, whole"),
            "v1.0 of the plan, whole (renaming)"
        );
        let long = format!("{}.jpg", "\u{e9}".repeat(125));
        assert!(
            passing_name(&long).len() < 200 && passing_name(&long).ends_with(" (renaming).jpg")
        );
    }

    #[cfg(unix)]
    #[test]
    fn case_rename_with_links_preserves_an_earlier_event_at_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let id = "did:key:z6MkCaseLinks";
        crate::auth::store_test_human_principal(dir.path(), id);
        let context = LibraryContext::existing(dir.path(), id).unwrap();
        let parent = format!("{}/Documents", context.root());
        let from = format!("{parent}/Tour");
        let to = format!("{parent}/tour");
        let folder = rooted_localhost_fs_path(dir.path(), &from).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink("elsewhere", folder.join("way")).unwrap();
        let prior = append_library_event(
            dir.path(),
            id,
            "move",
            &to,
            json!({"object":{"uri":to,"revision":"prior"}}),
        )
        .unwrap();
        // Exercise both steps even on a case-sensitive disk.
        let target = library_target_in_context(dir.path(), &context, &from).unwrap();
        let note = move_note(dir.path(), &context, &target).unwrap();
        rename_through_a_free_name(dir.path(), &context, &target, &parent, &to, note).unwrap();
        let moved = rooted_localhost_fs_path(dir.path(), &to).unwrap();
        assert_eq!(
            std::fs::read_link(moved.join("way")).unwrap(),
            Path::new("elsewhere")
        );
        let events = read_library_events_with_root(dir.path(), id, context.root()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, prior.event_id);
        assert_eq!(events[0].details, prior.details);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_refresh_keeps_an_intervening_library_write() {
        let dir = tempfile::tempdir().unwrap();
        let id = "did:key:z6MkInterveningWrite";
        crate::auth::store_test_human_principal(dir.path(), id);
        let root = crate::auth::principal_localhost_root(id);
        let uri = format!("{root}/Documents/tour");
        let folder = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let mut answer = json!({"object":{"uri":uri, "revision":"before"}});
        append_library_event(dir.path(), id, "move", &uri, answer.clone()).unwrap();
        let other = format!("{root}/Documents/other.txt");
        let write = append_library_event(
            dir.path(),
            id,
            "write",
            &other,
            json!({"object":{"uri":other}}),
        )
        .unwrap();
        std::os::unix::fs::symlink("elsewhere", folder.join("way")).unwrap();
        refresh_revision_after_links(dir.path(), id, answer.as_object_mut().unwrap());
        let events = read_library_events_with_root(dir.path(), id, &root).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event_id, write.event_id);
        assert_ne!(answer["object"]["revision"], "before");
        assert_eq!(events[0].details["object"], answer["object"]);
    }

    /// A folder's revision is of what it holds. Links come after the first
    /// answer, so the next action must still accept that answer's revision.
    #[cfg(unix)]
    #[test]
    fn a_moved_folder_keeps_the_revision_after_its_links_are_placed() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkFolderLinksRevision";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let place =
            |below: &str| rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap();
        let run = |mut request: Value| {
            request["principal_id"] = json!(principal_id);
            let request = ObjectProviderRequest::deserialize(&request).unwrap();
            handle_library_request(dir.path(), request)
        };
        let tour = format!("{root}/Documents/tour");
        run(json!({"op": "write", "uri": format!("{tour}/note.txt"), "data": "eA=="})).unwrap();
        std::fs::create_dir_all(place("Documents/tour")).unwrap();
        std::os::unix::fs::symlink("elsewhere", place("Documents/tour/way")).unwrap();
        let renamed = run(json!({"op": "rename", "uri": tour, "name": "tour 2025"})).unwrap();
        let uri = renamed["object"]["uri"].as_str().unwrap().to_string();
        let revision = renamed["object"]["revision"].as_str().unwrap().to_string();
        assert!(
            std::fs::symlink_metadata(place("Documents/tour 2025/way")).is_ok(),
            "the link came with the folder"
        );
        let events = read_library_events_with_root(dir.path(), principal_id, &root).unwrap();
        let recorded = events
            .iter()
            .rev()
            .find(|event| event.op == "rename")
            .expect("rename event");
        assert_eq!(
            recorded.details["object"]["revision"], revision,
            "{recorded:?}"
        );
        let again = run(json!({
            "op": "rename",
            "uri": uri,
            "name": "tour 2026",
            "if_revision": revision,
        }));
        assert!(again.is_ok(), "{again:?}");
    }

    /// On a disk that folds letter case, `Notes` and `notes` are one entry.
    /// Rename must change the spelling through a free name in the same folder.
    #[cfg(unix)]
    #[test]
    fn a_rename_that_only_changes_letter_case_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkRenameLetterCase";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let place =
            |below: &str| rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap();
        let run = |mut request: Value| {
            request["principal_id"] = json!(principal_id);
            let request = ObjectProviderRequest::deserialize(&request).unwrap();
            handle_library_request(dir.path(), request)
        };
        let from = format!("{root}/Documents/Notes.txt");
        run(json!({"op": "write", "uri": from, "data": "eA=="})).unwrap();
        let folded = place("Documents/notes.txt");
        if !folded.exists() {
            return;
        }
        let renamed = run(json!({"op": "rename", "uri": from, "name": "notes.txt"}));
        assert!(renamed.is_ok(), "{renamed:?}");
        let names: Vec<_> = std::fs::read_dir(place("Documents"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(
            names.iter().any(|name| name == "notes.txt"),
            "the file keeps the new spelling: {names:?}"
        );
        assert_eq!(std::fs::read(place("Documents/notes.txt")).unwrap(), b"x");
    }

    /// Only the folder whose rename stopped may join the new name. A later folder
    /// with the old name is another one, and so is any folder without a stop.
    #[cfg(unix)]
    #[test]
    fn a_rename_joins_no_folder_that_it_did_not_begin() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkRenameJoinsNothing";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let tour = format!("{root}/Documents/tour");
        let run = |mut request: Value| {
            request["principal_id"] = json!(principal_id);
            let request = ObjectProviderRequest::deserialize(&request).unwrap();
            handle_library_request(dir.path(), request)
        };
        let save = |uri: String| run(json!({"op": "write", "uri": uri, "data": "eA=="})).unwrap();
        let rename = || run(json!({"op": "rename", "uri": tour, "name": "tour 2025"}));
        save(format!("{tour}/first.txt"));
        let target = library_target(dir.path(), principal_id, &tour).unwrap();
        let context = LibraryContext::existing(dir.path(), principal_id).unwrap();
        let note = move_note(dir.path(), &context, &target).unwrap();
        rename().unwrap();
        // As a stop leaves it when only the note was not taken away yet.
        let mut note = note.unwrap();
        note.restored_to = Some(format!("{root}/Documents/tour 2025"));
        let there = format!("{root}/Documents/tour 2025");
        let there = library_target(dir.path(), principal_id, &there).unwrap();
        note.put_there = moving::what_is_at(dir.path(), &there).unwrap();
        write_trash_record(dir.path(), principal_id, &note).unwrap();

        save(format!("{tour}/second.txt"));
        let refused = rename().unwrap_err().to_string();
        assert_eq!(refused, "library destination already exists");
        for file in ["tour/second.txt", "tour 2025/first.txt"] {
            let uri = format!("{root}/Documents/{file}");
            run(json!({"op": "stat", "uri": uri})).unwrap();
        }
    }

    /// A file that Home cannot open stops a rename, a move and a copy of its
    /// folder before anything is in a new place.
    #[cfg(unix)]
    #[test]
    fn a_folder_with_a_damaged_file_stays_whole() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkDamagedFolder";
        let protection =
            crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
        let root = protection.localhost_root;
        let tour = format!("{root}/Documents/tour");
        let ask = |mut request: Value| {
            request["principal_id"] = json!(principal_id);
            admitted_local_request(dir.path(), &request)
        };
        for name in ["a.txt", "b.txt"] {
            let saved =
                ask(json!({"op": "write", "uri": format!("{tour}/{name}"), "data": "eA=="}));
            assert_eq!(saved["status"], "ok", "{saved}");
        }
        let damaged = rooted_localhost_fs_path(dir.path(), &format!("{tour}/b.txt")).unwrap();
        let bytes = std::fs::read(&damaged).unwrap();
        std::fs::write(&damaged, &bytes[..bytes.len() - 9]).unwrap();
        let pictures = format!("{root}/Pictures");
        for (request, words) in [
            (
                json!({"op": "rename", "uri": tour, "name": "tour 2025"}),
                ("moved", "move"),
            ),
            (
                json!({"op": "move", "uri": tour, "target_parent_uri": pictures}),
                ("moved", "move"),
            ),
            (
                json!({"op": "copy", "uri": tour, "target_parent_uri": pictures}),
                ("copied", "copy"),
            ),
        ] {
            let (done, does) = words;
            let answer = ask(request);
            assert_eq!(
                answer["message"],
                format!(
                    "Home cannot open Documents/tour/b.txt, so nothing in this folder was {done}. \
                     You can still {does} the other files one by one."
                )
            );
            for place in ["Documents/tour 2025", "Pictures/tour"] {
                let place = rooted_localhost_fs_path(dir.path(), &format!("{root}/{place}"));
                assert!(!place.unwrap().exists());
            }
        }
        assert!(damaged.with_file_name("a.txt").exists());
    }

    /// The place of a stopped restore is joined only where nothing is in the way:
    /// a file that the owner wrote there since stays, and so does the one in Trash.
    #[cfg(unix)]
    #[test]
    fn a_stopped_restore_replaces_nothing_that_is_there_since() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkStoppedRestoreNewer";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let place =
            |below: &str| rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap();
        let tour = format!("{root}/Documents/tour");
        for (index, newer) in ["photo.txt", "a folder", "a link"].into_iter().enumerate() {
            let run = |mut request: Value| {
                request["principal_id"] = json!(principal_id);
                let request = ObjectProviderRequest::deserialize(&request).unwrap();
                handle_library_request(dir.path(), request).unwrap()
            };
            let photo = format!("{tour}/photo.txt");
            run(json!({"op": "write", "uri": photo, "data": "eA=="}));
            let trashed = run(json!({"op": "trash", "uri": tour}));
            let in_trash = trashed["object"]["uri"].as_str().unwrap();
            let mut record = read_trash_record(dir.path(), principal_id, in_trash).unwrap();
            record.restored_to = Some(tour.clone());
            let at = place("Documents/tour/photo.txt");
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            let there = library_target(dir.path(), principal_id, &tour).unwrap();
            record.put_there = moving::what_is_at(dir.path(), &there).unwrap();
            write_trash_record(dir.path(), principal_id, &record).unwrap();
            match index {
                0 => std::fs::write(&at, b"newer").unwrap(),
                1 => std::fs::create_dir(&at).unwrap(),
                _ => std::os::unix::fs::symlink("elsewhere", &at).unwrap(),
            }
            let before = std::fs::symlink_metadata(&at).unwrap().file_type();
            let restored = run(json!({"op": "restore", "uri": in_trash}));
            let uri = restored["object"]["uri"].as_str().unwrap();
            assert!(uri.starts_with(&format!("{tour} (")), "{newer}: {uri}");
            let copy = place(&format!("{}/photo.txt", &uri[root.len() + 1..]));
            assert_eq!(std::fs::read(copy).unwrap(), b"x", "{newer}");
            let after = std::fs::symlink_metadata(&at).unwrap().file_type();
            assert_eq!(after, before, "{newer}");
            if index == 0 {
                assert_eq!(std::fs::read(&at).unwrap(), b"newer");
            }
            std::fs::remove_dir_all(place("Documents")).unwrap();
        }
    }

    /// A restore of a link that stopped with the link at both places ends at the
    /// first one. Another link that is there since stays.
    #[cfg(unix)]
    #[test]
    fn a_link_whose_restore_stopped_keeps_its_name() {
        let principal_id = "did:key:z6MkStoppedLinkRestore";
        for (there, same) in [("elsewhere", true), ("another", false)] {
            let dir = tempfile::tempdir().unwrap();
            crate::auth::store_test_human_principal(dir.path(), principal_id);
            let root = crate::auth::principal_localhost_root(principal_id);
            let place = |below: &str| {
                rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap()
            };
            let run = |mut request: Value| {
                request["principal_id"] = json!(principal_id);
                let request = ObjectProviderRequest::deserialize(&request).unwrap();
                handle_library_request(dir.path(), request)
            };
            let way = format!("{root}/Documents/way");
            std::fs::create_dir_all(place("Documents")).unwrap();
            std::os::unix::fs::symlink("elsewhere", place("Documents/way")).unwrap();
            let trashed = run(json!({"op": "trash", "uri": way})).unwrap();
            let in_trash = trashed["object"]["uri"].as_str().unwrap();
            let record = || read_trash_record(dir.path(), principal_id, in_trash).unwrap();
            // The first restore stops when its place is written down.
            for steps in 0.. {
                assert!(steps < 1_000, "the restore writes down no place");
                STOP_AFTER.with(|left| left.set(Some(steps)));
                let stopped = run(json!({"op": "restore", "uri": in_trash}));
                STOP_AFTER.with(|left| left.set(None));
                if record().restored_to.is_some() {
                    assert_eq!(record().restored_to.as_ref(), Some(&way), "{stopped:?}");
                    break;
                }
            }
            std::os::unix::fs::symlink(there, place("Documents/way")).unwrap();

            let restored = run(json!({"op": "restore", "uri": in_trash})).unwrap();
            let uri = restored["object"]["uri"].as_str().unwrap();
            assert_eq!(uri == way, same, "{uri}");
            let says = |path: PathBuf| std::fs::read_link(path).unwrap();
            assert_eq!(says(place("Documents/way")), Path::new(there));
            assert_eq!(says(place(&uri[root.len() + 1..])), Path::new("elsewhere"));
            let count = |folder: &str| std::fs::read_dir(place(folder)).unwrap().count();
            assert_eq!(count("Documents"), if same { 1 } else { 2 });
            assert_eq!(count(".Trash"), 0);
        }
    }

    /// An app's saved data is not a Library object, for anybody and in any
    /// spelling. No call lists, reads, changes or takes it, and no archive
    /// unpacks into it.
    /// The Runtime takes along the links of the moved object and no others,
    /// whatever the helper's answer names.
    #[cfg(unix)]
    #[test]
    fn only_the_links_of_the_moved_object_are_taken_along() {
        let dir = tempfile::tempdir().unwrap();
        let principal_id = "did:key:z6MkLinksOfTheMove";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        let place =
            |below: &str| rooted_localhost_fs_path(dir.path(), &format!("{root}/{below}")).unwrap();
        for folder in [
            "Documents/a",
            "Documents/b",
            "Pictures",
            ".AppData/x",
            ".Trash/a",
        ] {
            std::fs::create_dir_all(place(folder)).unwrap();
        }
        // Every forged new place is there, so only the rule keeps the link away.
        let forged = [
            "Pictures/a",
            "Pictures/a/Documents/a",
            "Pictures/x",
            "Documents/c",
            "Documents/d",
            ".AppData/a",
            ".appdata/a",
            ".Trash/a",
        ];
        for folder in forged {
            std::fs::create_dir_all(place(folder)).unwrap();
        }
        for link in ["Documents/a/way", "Documents/b/way", ".AppData/x/way"] {
            std::os::unix::fs::symlink("nowhere", place(link)).unwrap();
        }
        let there = |below: &str| std::fs::symlink_metadata(place(below)).is_ok();
        let run = |request: Value, moved: &str, links: Value, folders: Value| {
            let mut request = request;
            request["principal_id"] = json!(principal_id);
            for name in ["uri", "target_parent_uri", "target_uri"] {
                if let Some(below) = request[name].as_str().map(str::to_owned) {
                    let uri = format!("{root}/{below}");
                    request[name] = json!(uri.trim_end_matches('/'));
                }
            }
            let request = ObjectProviderRequest::deserialize(&request).unwrap();
            let full = |list: Value| -> Vec<String> {
                let list = list.as_array().unwrap().iter();
                list.map(|below| format!("{root}/{}", below.as_str().unwrap()))
                    .map(|uri| uri.trim_end_matches('/').to_string())
                    .collect()
            };
            let mut answer = json!({
                "object": {"uri": format!("{root}/{moved}")},
                LEFT_LINKS: full(links), LEFT_FOLDERS: full(folders),
            });
            place_moved_links(dir.path(), LinksMove::asked(&request), &mut answer);
            assert!(answer.get(LEFT_LINKS).is_none() && answer.get(LEFT_FOLDERS).is_none());
            answer["links_left_behind"].as_u64().unwrap_or(0)
        };
        let to_pictures =
            json!({"op": "move", "uri": "Documents/a", "target_parent_uri": "Pictures"});
        let rename = json!({"op": "rename", "uri": "Documents/a", "name": "c"});
        let trash = json!({"op": "trash", "uri": "Documents/a"});
        let way = json!(["Documents/a/way"]);
        for (request, moved, links, folders) in [
            // A link or a folder that is not in the moved object.
            (
                &to_pictures,
                "Pictures/a",
                json!(["Documents/b/way"]),
                json!([]),
            ),
            (
                &to_pictures,
                "Pictures/a",
                json!([".AppData/x/way"]),
                json!([]),
            ),
            (
                &to_pictures,
                "Pictures/a",
                json!(["Documents/a/way"]),
                json!(["Documents/b"]),
            ),
            (
                &to_pictures,
                "Pictures/a",
                json!(["Documents/a/way"]),
                json!([""]),
            ),
            // A new place that the request does not name.
            (&to_pictures, "Documents/c", way.clone(), json!([])),
            (&to_pictures, ".AppData/a", way.clone(), json!([])),
            (&rename, "Documents/d", way.clone(), json!([])),
            (&trash, "Pictures/a", way.clone(), json!([])),
            // Requests that move the whole folder, or Home's own, or nothing.
            (
                &json!({"op": "move", "uri": "", "target_parent_uri": "Pictures"}),
                "Pictures/a",
                way.clone(),
                json!([""]),
            ),
            (
                &json!({"op": "move", "uri": ".AppData/x", "target_parent_uri": "Pictures"}),
                "Pictures/x",
                json!([".AppData/x/way"]),
                json!([]),
            ),
            (
                &json!({"op": "move", "uri": "Documents/a", "target_parent_uri": ".appdata"}),
                ".appdata/a",
                way.clone(),
                json!([]),
            ),
            (
                &json!({"op": "delete_permanently", "uri": "Documents/a"}),
                "Pictures/a",
                way.clone(),
                json!(["Documents/a"]),
            ),
        ] {
            assert_eq!(
                run(request.clone(), moved, links.clone(), folders),
                1,
                "{request} {moved}"
            );
            for link in ["Documents/a/way", "Documents/b/way", ".AppData/x/way"] {
                assert!(there(link), "{request} {moved} {links}: {link}");
            }
            assert!(there("Documents/b") && there("Documents/a"));
            for folder in forged {
                assert!(
                    !there(&format!("{folder}/way")),
                    "{request} {moved}: {folder}"
                );
            }
        }
        let many = json!(vec!["Documents/a/way"; MOST_LEFT_LINKS + 1]);
        assert_eq!(run(rename.clone(), "Documents/c", many, json!([])), 4_097);
        assert!(there("Documents/a/way"));

        assert_eq!(run(rename, "Documents/c", way, json!(["Documents/a"])), 0);
        assert!(there("Documents/c/way") && !there("Documents/a"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_folders_of_apps_are_not_library_objects() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkAppFoldersLibrary";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        let root = crate::auth::principal_localhost_root(principal_id);
        crate::auth::store_test_principal_root_protection_for(dir.path(), principal_id, &root);
        let app = crate::app_data::AppData::new("did:key:zA", "notes");
        let note = format!("{root}/.AppData/notes/note.txt");
        let note = app.own_address(&note).unwrap();
        let folder = note.strip_suffix("/note.txt").unwrap();
        let inside = folder.strip_prefix(&format!("{root}/")).unwrap();
        let path = rooted_localhost_fs_path(dir.path(), &note).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"the note").unwrap();

        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let entry = format!("{inside}/note.txt");
        writer.start_file(&entry, options).unwrap();
        writer.write_all(b"planted").unwrap();
        let archive = writer.finish().unwrap().into_inner();
        let call = |mut request: Value| {
            request["principal_id"] = json!(principal_id);
            let (dir, registry) = (dir.path().to_path_buf(), Arc::clone(&registry));
            async move { handle_object_provider_runtime_request(&dir, registry, &request).await }
        };
        let documents = format!("{root}/Documents");
        let (doc, zip) = (format!("{documents}/x.txt"), format!("{documents}/x.zip"));
        for (uri, bytes) in [(&doc, &b"mine"[..]), (&zip, &archive)] {
            let wrote = call(json!({"op": "write", "uri": uri, "data": encode(bytes)})).await;
            assert_eq!(wrote["status"], "ok", "{wrote}");
        }
        let odd = folder
            .replace(".AppData", ".APPDATA")
            .replace("/notes.", "//NOTES.");
        let low = folder.replace("localhost://Users/", "localhost://users/");
        for place in [folder, &odd, &low] {
            let file = format!("{place}/note.txt");
            for request in [
                json!({"op": "list", "uri": place}),
                json!({"op": "stat", "uri": file}),
                json!({"op": "read", "uri": file}),
                json!({"op": "download", "uri": file}),
                json!({"op": "write", "uri": file, "data": encode(b"forged")}),
                json!({"op": "mkdir", "parent_uri": place, "name": "more"}),
                json!({"op": "rename", "uri": file, "name": "other.txt"}),
                json!({"op": "move", "uri": file, "target_parent_uri": documents}),
                json!({"op": "copy", "uri": file, "target_parent_uri": documents}),
                json!({"op": "copy", "uri": place, "target_parent_uri": documents}),
                json!({"op": "copy", "uri": format!("{root}/.AppData"), "target_parent_uri": documents}),
                json!({"op": "copy", "uri": doc, "target_parent_uri": place}),
                json!({"op": "move", "uri": doc, "target_parent_uri": place}),
                json!({"op": "trash", "uri": file}),
                json!({"op": "delete_permanently", "uri": file}),
                json!({"op": "publish", "uri": file}),
                json!({"op": "archive_extract_entries", "uri": zip, "destination_uri": place,
                    "entries": [entry]}),
                json!({"op": "archive_extract_entries", "uri": zip, "destination_uri": root,
                    "entries": [entry], "conflict_policy": "replace"}),
            ] {
                let answer = call(request.clone()).await;
                assert_eq!(answer["status"], "error", "{request} -> {answer}");
                assert!(
                    !answer.to_string().contains(&encode(b"the note")),
                    "{answer}"
                );
            }
        }
        // The owner still lists the place the folders are in. A file of the
        // owner's own stays usable, whatever its name looks like.
        let place = format!("{root}/.AppData");
        let mut renamed = Vec::new();
        for name in ["My backup", "backup"] {
            let name = format!("{name}.0123456789abcdef0123456789abcdef");
            let mine = format!("{place}/{name}");
            let there = rooted_localhost_fs_path(dir.path(), &mine).unwrap();
            crate::auth::write_principal_root_object(
                dir.path(),
                principal_id,
                &root,
                &mine,
                &there,
                b"mine",
            )
            .unwrap();
            for request in [
                json!({"op": "read", "uri": mine}),
                json!({"op": "write", "uri": mine, "data": encode(b"mine too")}),
                json!({"op": "list", "uri": place}),
                json!({"op": "rename", "uri": mine, "name": format!("{name}.old")}),
            ] {
                let answer = call(request.clone()).await;
                assert_eq!(answer["status"], "ok", "{request} -> {answer}");
                if request["op"] == "list" {
                    let mut listed: Vec<_> = answer["data"]["objects"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|object| object["name"].as_str().unwrap().to_owned())
                        .collect();
                    // Library's own records, and then the owner's files so
                    // far by their exact names. No app's folder.
                    assert!(listed.contains(&"LocalHost".to_owned()), "{listed:?}");
                    listed.retain(|name| name != "LocalHost");
                    let mut expected = renamed.clone();
                    expected.push(name.clone());
                    expected.sort_by_key(|name| name.to_lowercase());
                    assert_eq!(listed, expected);
                }
            }
            renamed.push(format!("{name}.old"));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"the note");
        let there = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(there, 1, "something was put beside the note");
    }

    /// The path resolver trims surrounding whitespace, so "Agents \t/" names
    /// the real Agents folder. Library checks the string it resolves.
    #[cfg(unix)]
    #[tokio::test]
    async fn whitespace_after_agents_does_not_reach_the_agents_folder() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkAgentsAreaWhitespace";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let root = crate::auth::principal_localhost_root(principal_id);
        let journal = rooted_localhost_fs_path(
            dir.path(),
            format!("{root}/.AppData/Agents/demo-agent/tasks/task-1/journal")
                .strip_prefix("localhost://")
                .unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        std::fs::write(&journal, b"planted").unwrap();
        for space in [" ", "\t", "\n", "\r\n"] {
            for (op, uri) in [
                ("list", format!("{root}/.AppData/Agents{space}/")),
                ("stat", format!("{root}/.AppData/Agents{space}/")),
                ("trash", format!("{root}/.AppData/Agents{space}/")),
                ("trash", format!("{root}/.appdata/agents{space}/")),
            ] {
                let response = handle_object_provider_runtime_request(
                    dir.path(),
                    Arc::clone(&registry),
                    &json!({ "op": op, "principal_id": principal_id, "uri": uri }),
                )
                .await;
                assert_eq!(response["status"], "error", "{op} {uri:?} -> {response}");
            }
        }
        assert_eq!(std::fs::read(&journal).unwrap(), b"planted");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn create_only_write_preserves_existing_file_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkCreateOnlyExisting";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let file_uri = format!(
            "{}/Documents/Notes.txt",
            crate::auth::principal_localhost_root(principal_id)
        );
        let original = b"original bytes";
        let replacement = b"replacement bytes";

        let write = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "data": base64::engine::general_purpose::STANDARD.encode(original),
            }),
        )
        .await;
        assert_eq!(write["status"], "ok", "{write}");

        let create_only = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "create_only": true,
                "data": base64::engine::general_purpose::STANDARD.encode(replacement),
            }),
        )
        .await;
        assert_eq!(create_only["status"], "error", "{create_only}");
        assert_eq!(
            create_only["message"], "library destination already exists",
            "{create_only}"
        );

        let read = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "read",
                "principal_id": principal_id,
                "uri": file_uri,
            }),
        )
        .await;
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(read["data"]["data"].as_str().unwrap())
                .unwrap(),
            original
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_only_write_is_atomic_for_concurrent_new_file_requests() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkCreateOnlyConcurrent";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let file_uri = format!(
            "{}/Documents/Concurrent.txt",
            crate::auth::principal_localhost_root(principal_id)
        );
        let first_payload = base64::engine::general_purpose::STANDARD.encode(b"first");
        let second_payload = base64::engine::general_purpose::STANDARD.encode(b"second");
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let first_request = json!({
            "op": "write",
            "principal_id": principal_id,
            "uri": file_uri,
            "mime": "text/plain",
            "create_only": true,
            "data": first_payload,
        });
        let second_request = json!({
            "op": "write",
            "principal_id": principal_id,
            "uri": file_uri,
            "mime": "text/plain",
            "create_only": true,
            "data": second_payload,
        });
        let first_task = tokio::spawn({
            let barrier = Arc::clone(&barrier);
            let registry = Arc::clone(&registry);
            let data_dir = dir.path().to_path_buf();
            async move {
                barrier.wait().await;
                handle_object_provider_runtime_request(&data_dir, registry, &first_request).await
            }
        });
        let second_task = tokio::spawn({
            let barrier = Arc::clone(&barrier);
            let registry = Arc::clone(&registry);
            let data_dir = dir.path().to_path_buf();
            async move {
                barrier.wait().await;
                handle_object_provider_runtime_request(&data_dir, registry, &second_request).await
            }
        });
        barrier.wait().await;

        let (first, second) = tokio::join!(async { first_task.await.unwrap() }, async {
            second_task.await.unwrap()
        },);
        let outcomes = [first, second];
        assert_eq!(
            outcomes
                .iter()
                .filter(|value| value["status"] == "ok")
                .count(),
            1,
            "{outcomes:?}"
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|value| value["message"] == "library destination already exists")
                .count(),
            1,
            "{outcomes:?}"
        );
        let winning_bytes = if outcomes[0]["status"] == "ok" {
            b"first".as_slice()
        } else if outcomes[1]["status"] == "ok" {
            b"second".as_slice()
        } else {
            panic!("missing successful create_only write: {outcomes:?}");
        };

        let read = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "read",
                "principal_id": principal_id,
                "uri": file_uri,
            }),
        )
        .await;
        assert_eq!(read["status"], "ok", "{read}");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(read["data"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, winning_bytes);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn create_only_write_rejects_if_revision() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkCreateOnlyIfRevision";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let file_uri = format!(
            "{}/Documents/Notes.txt",
            crate::auth::principal_localhost_root(principal_id)
        );

        let write = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "if_revision": "rev:existing",
                "create_only": true,
                "data": base64::engine::general_purpose::STANDARD.encode(b"blocked"),
            }),
        )
        .await;
        assert_eq!(write["status"], "error", "{write}");
        assert_eq!(
            write["message"], "library create-only write does not accept if_revision",
            "{write}"
        );
        assert!(!library_target(dir.path(), principal_id, &file_uri)
            .unwrap()
            .path
            .exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn revisioned_write_still_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir.path()).await;
        let principal_id = "did:key:z6MkRevisionedWrite";
        crate::auth::store_test_human_principal(dir.path(), principal_id);
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            principal_id,
            &crate::auth::principal_localhost_root(principal_id),
        );
        let file_uri = format!(
            "{}/Documents/Notes.txt",
            crate::auth::principal_localhost_root(principal_id)
        );

        let write = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "data": base64::engine::general_purpose::STANDARD.encode(b"original"),
            }),
        )
        .await;
        assert_eq!(write["status"], "ok", "{write}");
        let revision = write["data"]["object"]["revision"].as_str().unwrap();

        let replacement = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "write",
                "principal_id": principal_id,
                "uri": file_uri,
                "mime": "text/plain",
                "if_revision": revision,
                "data": base64::engine::general_purpose::STANDARD.encode(b"updated"),
            }),
        )
        .await;
        assert_eq!(replacement["status"], "ok", "{replacement}");

        let read = handle_object_provider_runtime_request(
            dir.path(),
            Arc::clone(&registry),
            &json!({
                "op": "read",
                "principal_id": principal_id,
                "uri": file_uri,
            }),
        )
        .await;
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(read["data"]["data"].as_str().unwrap())
                .unwrap(),
            b"updated"
        );
    }
}

#[cfg(test)]
pub(crate) mod publish_tests {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    #[cfg(unix)]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(unix)]
    use std::sync::Mutex;

    #[cfg(unix)]
    mod person_shares;

    #[cfg(unix)]
    pub(crate) async fn hold_writer() -> tokio::sync::MutexGuard<'static, ()> {
        PUBLICATIONS.lock().await
    }

    /// This Home's Content: records each request; a publish answers the same
    /// CID for the same bytes.
    #[cfg(unix)]
    #[derive(Default)]
    struct RecordingContent {
        requests: Mutex<Vec<Value>>,
        down: AtomicBool,
        remote_cover: Mutex<Option<String>>,
        copy_home: Mutex<Option<(PathBuf, &'static str, String)>>,
        /// Each copy says where it is stored, without a publication behind it.
        copies: AtomicBool,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for RecordingContent {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "recording-content"
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().unwrap().push(request.clone());
            if request["op"] == "fetch" {
                if let Some(cid) = self.remote_cover.lock().unwrap().clone() {
                    return Ok(if request["local_only"] == true {
                        json!({"status": "error", "code": "not_found"})
                    } else {
                        json!({"status": "ok", "data": {"data":
                        base64::engine::general_purpose::STANDARD.encode(
                            serde_json::to_vec(&json!({"image": format!("ipfs://{cid}")})).unwrap()
                        )}})
                    });
                }
            }
            // A real Content call takes time; another request can run meanwhile.
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if self.down.load(Ordering::SeqCst) {
                if request["op"] == "pin" {
                    return Ok(provider_error("pin_failed", "pin failed"));
                }
                return Err(ProviderError::Provider("content is down".into()));
            }
            if request["op"] == "runtime_remove_stored_copy" && self.copies.load(Ordering::SeqCst) {
                return Ok(json!({"status":"ok","data":request["shared"] == false}));
            }
            if request["op"] == "runtime_remove_stored_copy" {
                let (dir, owner, uri) = self.copy_home.lock().unwrap().clone().unwrap();
                let saved = read_publish_record(&dir, owner, &uri).unwrap();
                assert!(saved.unpublished_at.is_some());
                assert_eq!(request["shared"], cid_is_published_here(&dir, &saved.cid));
                assert_eq!(request["id"], saved.publication_id.unwrap());
                return Ok(json!({"status":"ok","data":request["shared"] == false}));
            }
            let cid = match request["op"].as_str() {
                Some("publish") => {
                    let digest = Sha256::digest(request["data"].as_str().unwrap_or_default());
                    format!("bafytest{}", &hex::encode(digest)[..16])
                }
                _ => request["cid"].as_str().unwrap_or_default().to_string(),
            };
            let status = if request["op"] == "unpublish" {
                "local_unpinned"
            } else {
                "local_pinned"
            };
            Ok(json!({ "status": "ok", "data": {
                "cid": cid,
                "stored_root": ((self.copy_home.lock().unwrap().is_some() || self.copies.load(Ordering::SeqCst))
                    && request["copy_id"].is_string()).then_some("fixture-root"),
                "availability": { "status": status },
                "receipt": { "status": status },
            }}))
        }
    }

    #[cfg(unix)]
    struct Home {
        dir: tempfile::TempDir,
        registry: Arc<ProviderRegistry>,
        content: Arc<RecordingContent>,
        principal: &'static str,
        root: String,
    }

    #[cfg(unix)]
    async fn home(principal: &'static str) -> Home {
        let registry = Arc::new(ProviderRegistry::new());
        let content = Arc::new(RecordingContent::default());
        registry
            .register_sub_provider("content", content.clone())
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        register_test_object(&registry, dir.path()).await;
        let root = crate::auth::principal_localhost_root(principal);
        crate::auth::store_test_human_principal(dir.path(), principal);
        crate::auth::store_test_principal_root_protection_for(dir.path(), principal, &root);
        Home {
            dir,
            registry,
            content,
            principal,
            root,
        }
    }

    #[cfg(unix)]
    impl Home {
        async fn call(&self, op: &str, mut body: Value) -> Value {
            body["op"] = json!(op);
            body["principal_id"] = json!(self.principal);
            // Boxed: the request future is large, and a test that awaits many
            // calls would otherwise hold one copy per await in its own frame.
            Box::pin(handle_object_provider_runtime_request(
                self.dir.path(),
                self.registry.clone(),
                &body,
            ))
            .await
        }

        fn uri(&self, path: &str) -> String {
            format!("{}/{path}", self.root)
        }

        fn path(&self, path: &str) -> PathBuf {
            library_target(self.dir.path(), self.principal, &self.uri(path))
                .unwrap()
                .path
        }

        async fn write(&self, path: &str, bytes: &[u8]) -> Value {
            let write = self
                .call(
                    "write",
                    json!({
                        "uri": self.uri(path),
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }),
                )
                .await;
            assert_eq!(write["status"], "ok", "{write}");
            write["data"]["object"].clone()
        }

        async fn publish(&self, path: &str) -> Value {
            self.call("publish", json!({ "uri": self.uri(path) })).await
        }

        async fn stat(&self, path: &str) -> Value {
            let stat = self.call("stat", json!({ "uri": self.uri(path) })).await;
            assert_eq!(stat["status"], "ok", "{stat}");
            stat["data"]["object"].clone()
        }

        fn requests(&self, op: &str) -> Vec<Value> {
            self.content
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request["op"] == op)
                .cloned()
                .collect()
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn method_examples_local_objects() {
        use crate::api::method_examples::check_output;
        let home = home("person:local:publisher").await;
        let uri = home.uri("Documents/task.txt");
        for (op, input) in [
            ("roots", json!({})),
            ("write", json!({"uri":uri,"data":"QQ=="})),
            ("list", json!({"uri":home.uri("Documents")})),
            ("stat", json!({"uri":uri})),
            ("read", json!({"uri":uri})),
            ("download", json!({"uri":uri})),
            ("status", json!({"uri":uri})),
            ("events", json!({})),
            ("publish", json!({"uri":uri})),
            ("unpublish", json!({"uri":uri})),
            ("repair", json!({"uri":uri})),
        ] {
            let answer = home.call(op, input).await;
            assert_eq!(answer["status"], "ok", "{op}: {answer}");
            let data = std::slice::from_ref(&answer["data"]);
            check_output(&format!("object-provider/{op}"), data);
            if matches!(op, "roots" | "stat") {
                check_output(&format!("creator/library.{op}"), data);
            }
            if matches!(op, "unpublish" | "repair") {
                assert!(answer["data"]["object"].is_object(), "{op}: {answer}");
            }
        }
        std::fs::remove_file(home.path("Documents/task.txt")).unwrap();
        for op in ["repair", "unpublish"] {
            let answer = home.call(op, json!({"uri":uri})).await;
            assert_eq!(answer["status"], "ok", "{op}: {answer}");
            let data = &answer["data"];
            assert_eq!(data.get("object"), Some(&Value::Null), "{op}: {answer}");
            check_output(&format!("object-provider/{op}"), std::slice::from_ref(data));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn method_examples_file_moves() {
        use crate::api::method_examples::check_output;
        let home = home("person:local:publisher").await;
        let docs = home.uri("Documents");
        let file = home.write("Documents/original.txt", b"A").await;
        let mut uri = file["uri"].clone();
        for op in [
            "mkdir",
            "rename",
            "move",
            "copy",
            "trash",
            "restore",
            "trash",
            "delete_permanently",
            "empty_trash",
        ] {
            let input = match op {
                "mkdir" => json!({"parent_uri":docs, "name":"Copies"}),
                "rename" => json!({"uri":uri,"name":"changed.txt"}),
                "move" => json!({"uri":uri,"target_parent_uri":home.uri("Documents/Copies")}),
                "copy" => json!({"uri":uri,"target_parent_uri":docs}),
                "empty_trash" => json!({}),
                _ => json!({"uri":uri}),
            };
            let answer = home.call(op, input).await;
            assert_eq!(answer["status"], "ok", "{op}: {answer}");
            let data = &answer["data"];
            check_output(&format!("object-provider/{op}"), std::slice::from_ref(data));
            if matches!(op, "rename" | "move" | "copy" | "trash" | "restore") {
                uri = data["object"]["uri"].clone();
                assert!(uri.is_string(), "{op}: {answer}");
            }
        }
        assert!(home.path("Documents/Copies/changed.txt").exists());
        assert!(!home.path("Documents/changed.txt").exists());
    }

    #[cfg(unix)]
    fn assert_refused(response: &Value, code: &str) {
        assert_eq!(response["status"], "error", "{response}");
        assert_eq!(response["code"], code, "{response}");
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    pub(crate) async fn publish_for_gateway(dir: &Path, principal: &str) -> (PathBuf, String) {
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, dir).await;
        registry
            .register_sub_provider("content", Arc::new(RecordingContent::default()))
            .await
            .unwrap();
        let uri = format!(
            "{}/Documents/notes.txt",
            crate::auth::principal_localhost_root(principal)
        );
        let request = json!({"op": "write", "principal_id": principal, "uri": uri,
            "data": base64::engine::general_purpose::STANDARD.encode(b"published")});
        let write = handle_object_provider_runtime_request(dir, registry.clone(), &request).await;
        assert_eq!(write["status"], "ok", "{write}");
        let request = json!({"op": "publish", "principal_id": principal, "uri": uri});
        let published = handle_object_provider_runtime_request(dir, registry, &request).await;
        assert_eq!(published["status"], "ok", "{published}");
        (
            published_index_path(dir),
            published["data"]["cid"].as_str().unwrap().to_owned(),
        )
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn locked_home_refuses_deleting_published_file() -> anyhow::Result<()> {
        let home = home("person:local:publisher").await;
        let dir = home.dir.path();
        let path = "Documents/notes.txt";
        home.write(path, b"published").await;
        assert_eq!(home.publish(path).await["status"], "ok");
        crate::HomeKeyVault::unlock_for_test(dir)?;
        crate::HomeKeyVault::lock(dir);
        let context = LibraryContext::existing(dir, home.principal)?;
        let uri = home.uri(path);
        let error = refuse_deleting_published_in_context(dir, &context, &uri).unwrap_err();
        assert!(
            error.is::<crate::home_key_custody::HomeLockedError>(),
            "{error:#}"
        );
        let trash = home.call("trash", json!({"uri": uri})).await;
        assert_eq!(trash["status"], "error", "{trash}");
        assert_eq!(trash["message"], "home_locked", "{trash}");
        assert!(home.path(path).exists());
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn locked_startup_preserves_published_cids_until_unlock() -> anyhow::Result<()> {
        let home = home("person:local:publisher").await;
        let dir = home.dir.path();
        crate::collaboration_discovery_runtime::tests::fixture_passkey_proof_binding(
            dir,
            home.principal,
            "publisher",
        );
        home.write("Documents/notes.txt", b"published").await;
        let published = home.publish("Documents/notes.txt").await;
        let cid = published["data"]["cid"].as_str().unwrap();
        crate::HomeKeyVault::unlock_for_test(dir)?;
        assert!(cid_is_published_here(dir, cid));
        publish_cid_for_test(dir, "stale");
        let path = published_index_path(dir);
        let before = fs::read(&path)?;
        crate::HomeKeyVault::lock(dir);
        crate::gateway_cmd::verify_ready_after_prepare(dir)?;
        reconcile_published_cids(dir);
        assert!(
            fs::read(&path)? == before,
            "locked startup changed published-cids.json"
        );
        assert!(
            read_publish_record(dir, home.principal, &home.uri("Documents/notes.txt"))
                .is_err_and(|error| error.is::<crate::home_key_custody::HomeLockedError>())
        );
        assert!(try_publish_records(dir, home.principal)
            .is_err_and(|error| error.is::<crate::home_key_custody::HomeLockedError>()));
        crate::HomeKeyVault::unlock_for_test(dir)?;
        crate::HomeKeyVault::lock(dir);
        assert!(cid_is_published_here(dir, cid));
        assert!(!cid_is_published_here(dir, "stale"));
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_and_repair_pin_on_this_home_only() {
        let home = home("did:key:z6MkPublishLocalPin").await;
        let object = home.write("Documents/notes.txt", b"hello").await;
        let revision = object["revision"].as_str().unwrap().to_string();

        let publish = home
            .call(
                "publish",
                json!({ "uri": home.uri("Documents/notes.txt"), "if_revision": revision }),
            )
            .await;
        assert_eq!(publish["status"], "ok", "{publish}");
        let cid = publish["data"]["cid"].as_str().unwrap().to_string();
        assert_eq!(publish["data"]["uri"], format!("elastos://{cid}"));
        let requests = home.requests("publish");
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["availability_policy"],
            crate::content::LOCAL_PIN_AVAILABILITY_POLICY
        );
        let publication = &publish["data"]["object"]["publication"];
        assert_eq!(publication["cid"], cid);
        assert_eq!(publication["uri"], format!("elastos://{cid}"));
        assert_eq!(publication["revision"], revision);
        assert_eq!(publication["published_at"], publish["data"]["published_at"]);

        // Publishing the same bytes again reuses the publication.
        let again = home.publish("Documents/notes.txt").await;
        assert_eq!(again["status"], "ok", "{again}");
        assert_eq!(again["data"]["cid"], cid);
        assert_eq!(
            again["data"]["published_at"],
            publish["data"]["published_at"]
        );
        assert_eq!(home.requests("publish").len(), 1);

        let unpublish = home
            .call(
                "unpublish",
                json!({ "uri": home.uri("Documents/notes.txt") }),
            )
            .await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        assert!(
            home.requests("unpublish").is_empty(),
            "a legacy publication keeps its original pin"
        );
        assert_eq!(
            unpublish["data"]["availability"]["note"],
            "Home kept the stored copy because it could not verify who needs it."
        );
        assert!(home.stat("Documents/notes.txt").await["publication"].is_null());

        let repair = home
            .call("repair", json!({ "uri": home.uri("Documents/notes.txt") }))
            .await;
        assert_eq!(repair["status"], "ok", "{repair}");
        let repairs = home.requests("repair");
        assert_eq!(
            repairs[0]["availability_policy"],
            crate::content::LOCAL_PIN_AVAILABILITY_POLICY
        );
        assert_eq!(
            home.stat("Documents/notes.txt").await["publication"]["cid"],
            cid
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protected_publications_keep_their_repair_and_unpublish_requests() {
        let home = home("did:key:z6MkPublishProtectedKept").await;
        home.write("Documents/film.mp4", b"sealed source").await;
        let uri = home.uri("Documents/film.mp4");
        let mut content_security = default_publish_content_security();
        content_security["published_payload"] = json!(RUNTIME_CUSTODY_PUBLISHED_PAYLOAD);
        write_publish_record(
            home.dir.path(),
            home.principal,
            &LibraryPublishRecord {
                schema: "elastos.library.publish-record/v1".to_string(),
                object_uri: uri.clone(),
                cid: "bafyprotected".to_string(),
                published_at: 1,
                unpublished_at: None,
                shared_at: None,
                share_policy: None,
                share_grants: Vec::new(),
                content_security,
                receipt: json!({}),
                availability: json!({ "status": "local_pinned" }),
                listing_uri: Some("elastos://bafylisting".to_string()),
                quorum_listing_confirmation: None,
                revision: None,
                publication_id: None,
                stored_root: None,
                size_bytes: None,
            },
        )
        .unwrap();

        let repair = home.call("repair", json!({ "uri": uri })).await;
        assert_eq!(repair["status"], "ok", "{repair}");
        let unpublish = home.call("unpublish", json!({ "uri": uri })).await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        for request in home
            .requests("repair")
            .iter()
            .chain(&home.requests("unpublish"))
        {
            assert!(request.get("availability_policy").is_none(), "{request}");
        }
        // A plain publish never replaces a protected publication.
        home.call("repair", json!({ "uri": uri })).await;
        let protected = home.publish("Documents/film.mp4").await;
        assert_refused(&protected, "unsupported");
        assert_eq!(protected["reason"], "protected");
        assert!(home.requests("publish").is_empty());
        // Buyers fetch the sealed payload and listing from any Home: an
        // active protected publication is served to any peer.
        for cid in ["bafyprotected", "bafylisting"] {
            let audience = published_cid_audience(home.dir.path(), cid).unwrap();
            assert!(audience.any_peer, "{cid}");
        }
    }

    #[cfg(unix)]
    const SEALED_CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    #[cfg(unix)]
    const FOLDER_CID: &str = "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG";
    #[cfg(unix)]
    const LISTING_CID: &str = "bafybeiczsscdsbs7ffqz55asqdf3smv6klcw3gofszvwlyarci47bgf354";

    /// A minted film: its creator's listing names the three artifacts, and
    /// the Library publication record names the payload and the listing.
    #[cfg(unix)]
    async fn minted_film(home: &Home) -> String {
        home.write("Documents/film.mp4", b"sealed source").await;
        let uri = home.uri("Documents/film.mp4");
        let mint_id = elastos_protected_content_contracts::Digest32::new([0x4d; 32]);
        crate::protected_content_runtime::tests::persist_creator_listing_for_test(
            home.dir.path(),
            home.principal,
            mint_id,
            SEALED_CID,
            FOLDER_CID,
            LISTING_CID,
        );
        let mut content_security = default_publish_content_security();
        content_security["published_payload"] = json!(RUNTIME_CUSTODY_PUBLISHED_PAYLOAD);
        content_security["mint_id"] = json!(hex::encode(mint_id.as_bytes()));
        write_publish_record(
            home.dir.path(),
            home.principal,
            &LibraryPublishRecord {
                schema: "elastos.library.publish-record/v1".to_string(),
                object_uri: uri.clone(),
                cid: SEALED_CID.to_string(),
                published_at: 1,
                unpublished_at: None,
                shared_at: None,
                share_policy: None,
                share_grants: Vec::new(),
                content_security,
                receipt: json!({}),
                availability: json!({ "status": "local_pinned" }),
                listing_uri: Some(format!("elastos://{LISTING_CID}")),
                quorum_listing_confirmation: None,
                revision: None,
                publication_id: None,
                stored_root: None,
                size_bytes: None,
            },
        )
        .unwrap();
        uri
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quorum_listing_confirmation_reopens_and_binds_exact_mint_listing_and_operation() {
        use elastos_protected_content_contracts::Digest32;
        let home = home("did:key:z6MkQuorumListingConfirmed").await;
        let uri = minted_film(&home).await;
        let mint = Digest32::new([0x4d; 32]);
        let operation = Digest32::new([0x81; 32]);
        let listing = format!("elastos://{LISTING_CID}");
        assert!(listing_publication_recorded(
            home.dir.path(),
            home.principal,
            &listing
        ));
        assert!(!quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            mint,
            &listing,
            operation
        ));
        let mut record = read_publish_record(home.dir.path(), home.principal, &uri).unwrap();
        record.quorum_listing_confirmation = Some(QuorumListingConfirmationV1 {
            mint_id: hex::encode(mint.as_bytes()),
            listing_uri: listing.clone(),
            provisioning_id: hex::encode(operation.as_bytes()),
        });
        write_publish_record(home.dir.path(), home.principal, &record).unwrap();
        // Each query reopens the saved Library record, rather than a live cache.
        assert!(quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            mint,
            &listing,
            operation
        ));
        assert!(!quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            Digest32::new([0x4e; 32]),
            &listing,
            operation
        ));
        assert!(!quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            mint,
            "elastos://another-listing",
            operation
        ));
        assert!(!quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            mint,
            &listing,
            Digest32::new([0x82; 32])
        ));
        record.content_security["mint_id"] = json!(hex::encode([0x4e; 32]));
        write_publish_record(home.dir.path(), home.principal, &record).unwrap();
        assert!(!quorum_listing_publication_recorded(
            home.dir.path(),
            home.principal,
            mint,
            &listing,
            operation
        ));
    }

    /// Whether a peer that is no contact of anyone here may read `cid`.
    #[cfg(unix)]
    async fn any_peer_reads(home: &Home, cid: &str) -> bool {
        let stranger = iroh::PublicKey::from_bytes(
            &ed25519_dalek::SigningKey::from_bytes(&[0x51; 32])
                .verifying_key()
                .to_bytes(),
        )
        .unwrap();
        let transport = crate::carrier::iroh_transport_observation(&stranger).unwrap();
        crate::carrier::admit_carrier_peer_content_fetch(crate::carrier::CarrierPeerContentFetch {
            registry: &ProviderRegistry::new(),
            data_dir: home.dir.path(),
            network: None,
            transport: &transport,
            request: &json!({ "cid": cid }),
            count_read: true,
        })
        .await
        .is_ok()
    }

    /// A protected publication shares its whole artifact set with any peer:
    /// the sealed payload, the listing package, and the tokenURI metadata
    /// folder a buyer's listing read starts from. Unpublish stops all three.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_protected_publication_serves_its_metadata_folder_to_any_peer() {
        let home = home("did:key:z6MkPublishProtectedFolder").await;
        let uri = minted_film(&home).await;
        for cid in [SEALED_CID, LISTING_CID, FOLDER_CID] {
            assert!(any_peer_reads(&home, cid).await, "{cid}");
        }

        let unpublish = home.call("unpublish", json!({ "uri": uri })).await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        for cid in [SEALED_CID, LISTING_CID, FOLDER_CID] {
            assert!(!any_peer_reads(&home, cid).await, "{cid}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stab_r1_f1_a_remote_metadata_answer_cannot_make_a_private_cid_public() {
        let home = home("did:key:z6MkUntrustedCover").await;
        minted_film(&home).await;
        let private_cid = "QmQRymQvJvzZQmsWurAjabCFENe44BsRneqtrUnxd9hUhM";
        *home.content.remote_cover.lock().unwrap() = Some(private_cid.to_string());
        assert!(published_cid_audience(home.dir.path(), private_cid).is_none());

        assert!(
            !published_cover_is_shared(&home.registry, home.dir.path(), private_cid).await,
            "unverified holder bytes cannot grant public authority to a private CID"
        );
        assert!(!published_cid_audience(home.dir.path(), private_cid)
            .is_some_and(|audience| audience.any_peer));
    }

    /// A Library publication shares only its file, and only with the
    /// publisher's contacts, as before.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_library_publication_shares_only_its_file_with_contacts() {
        let home = home("did:key:z6MkPublishLibraryUnchanged").await;
        home.write("Documents/notes.txt", b"hello").await;
        let publish = home.publish("Documents/notes.txt").await;
        assert_eq!(publish["status"], "ok", "{publish}");
        let cid = publish["data"]["cid"].as_str().unwrap();

        let audience = published_cid_audience(home.dir.path(), cid).unwrap();
        assert!(!audience.any_peer);
        assert_eq!(
            audience.principals,
            BTreeSet::from([home.principal.to_string()])
        );
        let index = load_published_index(home.dir.path()).unwrap();
        let shared: Vec<_> = index
            .publications
            .values()
            .map(|entry| entry.cids.clone())
            .collect();
        assert_eq!(shared, vec![BTreeSet::from([cid.to_string()])]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_refuses_empty_oversized_stale_folder_and_missing_in_plain_words() {
        let home = home("did:key:z6MkPublishRefusals").await;

        home.write("Documents/empty.txt", b"").await;
        let empty = home.publish("Documents/empty.txt").await;
        assert_refused(&empty, "empty_file");
        assert_eq!(empty["message"], "Empty files can't be published.");

        let cap = LIBRARY_PUBLISH_MAX_BYTES as usize;
        home.write("Documents/at-cap.bin", &vec![7; cap]).await;
        home.write("Documents/over-cap.bin", &vec![7; cap + 1])
            .await;
        let over = home.publish("Documents/over-cap.bin").await;
        assert_refused(&over, "too_large");
        assert_eq!(over["message"], "This file is too large to publish.");
        // Far over the cap is refused from its size on disk, before reading.
        std::fs::write(
            home.path("Documents/huge.bin"),
            vec![0; LIBRARY_PUBLISH_MAX_STORED_BYTES as usize + 1],
        )
        .unwrap();
        assert_refused(&home.publish("Documents/huge.bin").await, "too_large");
        assert!(home.requests("publish").is_empty());
        let at_cap = home.publish("Documents/at-cap.bin").await;
        assert_eq!(at_cap["status"], "ok", "{at_cap}");
        assert_eq!(home.requests("publish").len(), 1);

        home.write("Documents/stale.txt", b"one").await;
        let stale = home
            .call(
                "publish",
                json!({ "uri": home.uri("Documents/stale.txt"), "if_revision": "rev:old" }),
            )
            .await;
        assert_refused(&stale, "stale_revision");

        let mkdir = home
            .call(
                "mkdir",
                json!({ "parent_uri": home.uri("Documents"), "name": "Folder" }),
            )
            .await;
        assert_eq!(mkdir["status"], "ok", "{mkdir}");
        let folder = home.publish("Documents/Folder").await;
        assert_refused(&folder, "unsupported");
        assert_eq!(folder["message"], "Folders can't be published.");
        assert_eq!(folder["reason"], "folder");
        assert_refused(&home.publish("Documents/gone.txt").await, "not_found");

        home.content.down.store(true, Ordering::SeqCst);
        let down = home.publish("Documents/stale.txt").await;
        assert_refused(&down, "unavailable");
        assert_eq!(
            down["message"],
            "Publishing isn't available right now. Try again."
        );
        assert!(home.stat("Documents/stale.txt").await["publication"].is_null());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_refuses_traversal_other_roots_and_links() {
        let home = home("did:key:z6MkPublishPaths").await;
        home.write("Documents/mine.txt", b"mine").await;
        let other_root = crate::auth::principal_localhost_root("did:key:z6MkSomeoneElse");
        for uri in [
            format!("{}/Documents/../Documents/mine.txt", home.root),
            format!("{other_root}/Documents/mine.txt"),
            "file:///etc/passwd".to_string(),
        ] {
            let refused = home.call("publish", json!({ "uri": uri })).await;
            assert_eq!(refused["status"], "error", "{uri}: {refused}");
        }
        let refused = publish_library_uri_locked(
            home.dir.path(),
            &home.registry,
            &LibraryContext::existing(home.dir.path(), home.principal).unwrap(),
            "file:///etc/passwd",
            None,
            None,
        )
        .await
        .err()
        .unwrap();
        let refused = find_library_refusal(&refused).unwrap();
        assert_eq!(refused.code, "unsupported");
        assert_eq!(refused.reason, Some("not_allowed_here"));

        #[cfg(unix)]
        {
            let outside = home.dir.path().join("outside.txt");
            std::fs::write(&outside, b"outside").unwrap();
            std::os::unix::fs::symlink(&outside, home.path("Documents/link.txt")).unwrap();
            assert_refused(&home.publish("Documents/link.txt").await, "unsupported");
            std::fs::create_dir_all(home.dir.path().join("elsewhere")).unwrap();
            std::fs::write(home.dir.path().join("elsewhere/inner.txt"), b"inner").unwrap();
            std::os::unix::fs::symlink(
                home.dir.path().join("elsewhere"),
                home.path("Documents/linked"),
            )
            .unwrap();
            assert_refused(
                &home.publish("Documents/linked/inner.txt").await,
                "unsupported",
            );
        }
        assert!(home.requests("publish").is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_allows_only_the_visible_library_places() {
        let home = home("did:key:z6MkPublishPlaces").await;
        // Runtime-held files, such as the Profile authority bundle, and any
        // hidden folder are never published, whatever their bytes.
        for hidden in [
            ".AppData/ElastOS/Profile/profile-authority.json",
            ".AppData/LocalHost/.Runtime/Library/Published/x.json",
            ".Trash/old.txt",
            "Documents/.secret/notes.txt",
            ".hidden.txt",
            "BrowserProfiles/default/choice.json",
        ] {
            // Library itself names no place for a file that Browser keeps.
            let path = rooted_localhost_fs_path(home.dir.path(), &home.uri(hidden)).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"{\"profile_signing_seed_hex\":\"00\"}").unwrap();
            let refused = home.publish(hidden).await;
            assert_refused(&refused, "unsupported");
            assert_eq!(refused["reason"], "not_allowed_here", "{hidden}");
            let refused = publish_library_uri_locked(
                home.dir.path(),
                &home.registry,
                &LibraryContext::existing(home.dir.path(), home.principal).unwrap(),
                &home.uri(hidden),
                None,
                None,
            )
            .await
            .err()
            .unwrap();
            assert_eq!(find_library_refusal(&refused).unwrap().code, "unsupported");
        }
        assert!(home.requests("publish").is_empty());

        home.write("notes.txt", b"in Home").await;
        home.write("Projects/plan.txt", b"in a folder of Home")
            .await;
        home.write("BrowserProfiles/plan.txt", b"the person's own")
            .await;
        for visible in ["notes.txt", "Projects/plan.txt", "BrowserProfiles/plan.txt"] {
            let published = home.publish(visible).await;
            assert_eq!(published["status"], "ok", "{visible}: {published}");
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_publishes_of_one_file_make_one_publication() {
        let home = home("did:key:z6MkPublishConcurrent").await;
        home.write("Documents/race.txt", b"race").await;
        let (first, second) = tokio::join!(
            home.publish("Documents/race.txt"),
            home.publish("Documents/race.txt")
        );
        assert_eq!(first["status"], "ok", "{first}");
        assert_eq!(second["status"], "ok", "{second}");
        assert_eq!(
            first["data"]["published_at"],
            second["data"]["published_at"]
        );
        assert_eq!(home.requests("publish").len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unpublish_releases_only_the_recorded_copy_after_withdrawal() {
        let home = home("did:key:z6MkStoredCopy").await;
        let path = "Documents/a.txt";
        let uri = home.uri(path);
        let fixture = (home.dir.path().to_owned(), home.principal, uri.clone());
        *home.content.copy_home.lock().unwrap() = Some(fixture);
        home.registry
            .register_sub_provider("ipfs", home.content.clone())
            .await
            .unwrap();
        home.write(path, b"stored bytes").await;
        let published = home.publish(path).await;
        let cid = published["data"]["cid"].as_str().unwrap();
        let record = read_publish_record(home.dir.path(), home.principal, &uri).unwrap();
        let forged = home
            .call("unpublish", json!({"uri":uri, "root":"another"}))
            .await;
        assert_refused(&forged, "invalid_request");
        assert!(home.requests("runtime_remove_stored_copy").is_empty());
        arm_move_gap(4);
        let result = home.call("unpublish", json!({"uri":uri})).await;
        assert!(!take_move_gap(4), "the ended publication was never written");
        assert_eq!(result["data"]["availability"]["copy_released"], true);
        let calls = home.requests("runtime_remove_stored_copy");
        assert_eq!(calls.len(), 1, "{result}");
        assert_eq!(calls[0]["cid"], cid);
        assert_eq!(calls[0]["id"], record.publication_id.unwrap());
        assert_eq!(calls[0]["root"], "fixture-root");
        assert_eq!(calls[0]["shared"], false);
        assert_eq!(
            result["data"]["availability"]["note"],
            "Home deleted the stored copy."
        );
        assert!(home.path(path).is_file());
        let repair = home.call("repair", json!({"uri":uri})).await;
        assert_eq!(repair["data"]["cid"], cid);
        let dir = home.dir.path();
        let retained = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/Retained"));
        assert!(!rooted_localhost_fs_path(dir, &retained).unwrap().exists());
        let saved = publish_record_uri(&home.root, &uri);
        fs::write(rooted_localhost_fs_path(dir, &saved).unwrap(), b"bad").unwrap();
        assert_refused(&home.publish(path).await, "copy_record_unreadable");
        assert_eq!(home.requests("publish").len(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_shared_release_and_interrupted_withdrawal_survive_replacement() {
        for op in ["publish", "repair"] {
            let home = home("did:key:z6MkPendingCopy").await;
            let path = "Documents/a.txt";
            let uri = home.uri(path);
            let dir = home.dir.path();
            *home.content.copy_home.lock().unwrap() =
                Some((dir.to_owned(), home.principal, uri.clone()));
            for name in [path, "Documents/b.txt"] {
                home.write(name, b"same").await;
                assert_eq!(home.publish(name).await["status"], "ok");
            }
            let mut old = read_publish_record(dir, home.principal, &uri).unwrap();
            if op == "publish" {
                let result = home.call("unpublish", json!({"uri":uri})).await;
                assert_eq!(
                    result["data"]["availability"]["note"],
                    "Home could not confirm deletion of the stored copy."
                );
                home.write(path, b"new bytes").await;
            } else {
                // Crash just after the withdrawal, before the provider call.
                old.unpublished_at = Some(now_ts());
                old.availability = json!({"status":"withdrawn"});
                write_publish_record(dir, home.principal, &old).unwrap();
            }
            let folder = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/Retained"));
            let blocked = rooted_localhost_fs_path(dir, &folder).unwrap();
            fs::write(&blocked, b"occupied").unwrap();
            let refused = home.call(op, json!({"uri":uri})).await;
            assert_refused(&refused, "copy_record_failed");
            assert_eq!(home.requests("publish").len(), 2);
            fs::remove_file(blocked).unwrap();
            let result = home.call(op, json!({"uri":uri})).await;
            assert_eq!(result["status"], "ok", "{result}");
            let current = read_publish_record(dir, home.principal, &uri).unwrap();
            assert_ne!(current.publication_id, old.publication_id);
            let key = hex::encode(Sha256::digest(old.stored_root.as_ref().unwrap().as_bytes()));
            let retained = format!("{folder}/{key}.json");
            let saved: LibraryPublishRecord =
                read_runtime_json(dir, home.principal, &retained).unwrap();
            assert_eq!(saved.stored_root, old.stored_root);
            assert_eq!(saved.publication_id, old.publication_id);
            assert_eq!(saved.cid, old.cid);
            assert!(!record_is_published(&saved));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn share_waits_for_the_publication_record_writer() {
        let home = home("did:key:z6MkShareWait").await;
        home.write("Documents/a.txt", b"file").await;
        home.publish("Documents/a.txt").await;
        let share = home.call("share", json!({"uri":home.uri("Documents/a.txt")}));
        tokio::pin!(share);
        let writer = hold_writer().await;
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut share)
                .await
                .is_err()
        );
        drop(writer);
        assert_eq!(share.await["status"], "ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protected_publish_and_reused_trash_preserve_pending_copies_before_replacement() {
        for trash in [false, true] {
            let home = home("did:key:z6MkReuseCopy").await;
            let dir = home.dir.path();
            let path = "Documents/clip.mp4";
            let uri = home.uri(path);
            let target = home.uri(if trash { ".Trash/clip.mp4" } else { path });
            let read = |uri: &str| read_publish_record(dir, home.principal, uri).unwrap();
            home.write(path, b"old").await;
            home.publish(path).await;
            let mut old = read(&uri);
            old.stored_root = Some("old-root".into());
            old.unpublished_at = Some(now_ts());
            old.availability = json!({"status":"withdrawn"});
            write_publish_record(dir, home.principal, &old).unwrap();
            let mut next = old.clone();
            next.stored_root = None;
            next.cid = "sealed".to_string();
            next.unpublished_at = None;
            next.availability = json!({"status":"local_pinned"});
            next.content_security["published_payload"] = json!(RUNTIME_CUSTODY_PUBLISHED_PAYLOAD);
            if trash {
                arm_move_gap(1);
                let stopped = move_publish_record(dir, home.principal, &uri, &target);
                assert_eq!(
                    stopped.unwrap_err().to_string(),
                    "move publish stopped before the new record"
                );
                assert_eq!(read(&uri).stored_root, old.stored_root);
                assert_eq!(home.call("trash", json!({"uri":uri})).await["status"], "ok");
                let empty = home.call("empty_trash", json!({})).await;
                assert_eq!(empty["data"]["deleted_count"], 1, "{empty}");
                home.write(path, b"new").await;
                home.publish(path).await;
                let result = home.call("unpublish", json!({"uri":uri})).await;
                assert_eq!(result["status"], "ok", "{result}");
            }
            let folder = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/Retained"));
            let blocked = rooted_localhost_fs_path(dir, &folder).unwrap();
            fs::write(&blocked, b"occupied").unwrap();
            for refuse in [true, false] {
                if !refuse {
                    fs::remove_file(&blocked).unwrap();
                }
                let result = if trash {
                    home.call("trash", json!({"uri":uri})).await
                } else {
                    match write_publish_record(dir, home.principal, &next) {
                        Ok(()) => json!({"status":"ok"}),
                        Err(e) => provider_error_from("library_error", &e),
                    }
                };
                if refuse {
                    assert_refused(&result, "copy_record_failed");
                    assert!(home.path(path).is_file());
                    assert_eq!(read(&target).stored_root, old.stored_root);
                } else {
                    assert_eq!(result["status"], "ok", "{result}");
                }
            }
            let key = hex::encode(Sha256::digest(b"old-root"));
            let saved: LibraryPublishRecord =
                read_runtime_json(dir, home.principal, &format!("{folder}/{key}.json")).unwrap();
            assert_eq!(saved.object_uri, target);
            assert_eq!(saved.publication_id, old.publication_id);
            assert_eq!(saved.stored_root, old.stored_root);
            assert_ne!(read(&target).stored_root, old.stored_root);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn active_repair_pins_the_directory_and_records_the_file() {
        let mut home = home("did:key:z6MkRepairCopy").await;
        let path = "Documents/a.txt";
        let uri = home.uri(path);
        home.write(path, b"file").await;
        home.publish(path).await;
        let dir = home.dir.path();
        let mut record = read_publish_record(dir, home.principal, &uri).unwrap();
        record.cid = "QmWeKLs9kQ2rJo6a7EHebGskcFtNtqqpfQ8c6xBFeykx1X".into();
        let root = "QmQo6rBN4zQxF6CyqhwRWkqsDeQMtmoGxT8muF2Uh1XYGK";
        record.stored_root = Some(root.into());
        write_publish_record(dir, home.principal, &record).unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let content =
            crate::content::ContentProvider::new(dir.to_owned(), Arc::downgrade(&registry));
        registry
            .register_sub_provider("ipfs", home.content.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("content", Arc::new(content))
            .await
            .unwrap();
        home.registry = registry;
        home.content.down.store(true, Ordering::SeqCst);
        let failed = home.call("repair", json!({"uri":uri})).await;
        assert_refused(&failed, "copy_repair_failed");
        home.content.down.store(false, Ordering::SeqCst);
        let result = home.call("repair", json!({"uri":uri})).await;
        assert_eq!(
            result["data"]["receipt"]["payload"]["cid"], record.cid,
            "{result}"
        );
        record.stored_root = Some("broken?root#".into());
        write_publish_record(home.dir.path(), home.principal, &record).unwrap();
        let invalid = home.call("repair", json!({"uri":uri})).await;
        assert_refused(&invalid, "copy_repair_failed");
        let pins = home.requests("pin");
        assert_eq!(pins.len(), 2);
        assert!(pins.iter().all(|pin| pin["cid"] == root));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn withdrawing_one_of_two_publications_of_the_same_bytes_keeps_the_other_served() {
        let home = home("did:key:z6MkPublishSameBytes").await;
        let uri = home.uri("Documents/a.txt");
        *home.content.copy_home.lock().unwrap() =
            Some((home.dir.path().to_owned(), home.principal, uri));
        home.registry
            .register_sub_provider("ipfs", home.content.clone())
            .await
            .unwrap();
        home.write("Documents/a.txt", b"same bytes").await;
        home.write("Pictures/b.txt", b"same bytes").await;
        let a = home.publish("Documents/a.txt").await;
        let b = home.publish("Pictures/b.txt").await;
        assert_eq!(a["data"]["cid"], b["data"]["cid"]);
        let cid = a["data"]["cid"].as_str().unwrap().to_string();
        assert!(cid_is_published_here(home.dir.path(), &cid));

        let first = home
            .call("unpublish", json!({ "uri": home.uri("Documents/a.txt") }))
            .await;
        assert_eq!(first["status"], "ok", "{first}");
        assert_eq!(first["data"]["availability"]["status"], "withdrawn");
        assert_eq!(
            first["data"]["availability"]["note"],
            "Home kept the stored copy because another item uses it."
        );
        assert!(home.stat("Documents/a.txt").await["publication"].is_null());
        assert!(
            cid_is_published_here(home.dir.path(), &cid),
            "b still served"
        );

        let releases = home.requests("runtime_remove_stored_copy");
        assert_eq!(releases[0]["shared"], true);
        home.registry.unregister_sub_provider("ipfs").await.unwrap();
        assert_eq!(first["data"]["availability"]["copy_released"], true);
        let last = home
            .call("unpublish", json!({ "uri": home.uri("Pictures/b.txt") }))
            .await;
        assert_eq!(last["status"], "ok", "{last}");
        assert!(!cid_is_published_here(home.dir.path(), &cid));
        assert_eq!(
            last["data"]["availability"]["note"],
            "Home could not confirm deletion of the stored copy."
        );
        // A plain withdrawal never asks Content to unpin a shared file directly.
        assert!(home.requests("unpublish").is_empty());
    }

    /// Home 2.0.2 pinned the shared file itself, and its record names no
    /// directory. That pin stays, and the answer names it for what it is.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_share_names_the_older_copy_and_no_other_item() {
        const OLDER: &str = "An older copy of this file stays on this computer.";
        let mut home = home("did:key:z6MkOlderCopy").await;
        let dir = home.dir.path().to_owned();
        let registry = Arc::new(ProviderRegistry::new());
        register_test_object(&registry, &dir).await;
        let ipfs = crate::carrier::tests::register_shared_content_receiver(&registry, &dir).await;
        home.registry = registry;
        let content = |request: Value| {
            let registry = home.registry.clone();
            async move {
                let reply = registry.send_raw("content", &request).await.unwrap();
                assert_eq!(reply["status"], "ok", "{reply}");
                reply["data"]["cid"].as_str().unwrap().to_string()
            }
        };
        // The publish of 2.0.2 had no `copy_id`.
        let stored = |bytes: &[u8], publisher: Option<&str>| {
            json!({
                "op": "publish", "kind": "file", "filename": "photo.jpg", "pin": true,
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "availability_policy": crate::content::LOCAL_PIN_AVAILABILITY_POLICY,
                "publisher_did": publisher,
            })
        };
        let stopped = |path: &'static str| {
            let request = json!({ "uri": home.uri(path) });
            let home = &home;
            async move {
                let result = home.call("unpublish", request).await;
                assert_eq!(result["status"], "ok", "{result}");
                result["data"]["availability"]["note"].clone()
            }
        };

        for (path, bytes, app) in [
            ("Documents/one.jpg", b"first photo", true),
            ("Documents/two.jpg", b"other photo", false),
        ] {
            home.write(path, bytes).await;
            let cid = content(stored(bytes, Some(home.principal))).await;
            let record = json!({
                "schema": "elastos.library.publish-record/v1",
                "object_uri": home.uri(path), "cid": cid, "published_at": 1,
                "receipt": {}, "availability": { "status": "local_pinned" },
                "publication_id": "a".repeat(32),
            });
            let record: LibraryPublishRecord = serde_json::from_value(record).unwrap();
            write_publish_record(&dir, home.principal, &record).unwrap();
            // Shared in 2.0.2 and stopped now; then shared and stopped now.
            assert_eq!(stopped(path).await, OLDER);
            assert_eq!(home.publish(path).await["data"]["cid"], cid);
            let shared = read_publish_record(&dir, home.principal, &home.uri(path)).unwrap();
            assert_eq!(shared.stored_root.as_deref(), Some("fixture-root"));
            assert_eq!(stopped(path).await, OLDER);
            assert_eq!(ipfs.added.lock().unwrap()[&cid], bytes);

            // A real other item keeps its own answer: the cover of an app's
            // listing, or a copy that this Home holds for somebody else.
            let other = if app {
                stored(bytes, None)
            } else {
                json!({ "op": "ensure", "cid": cid })
            };
            assert_eq!(content(other).await, cid);
            home.publish(path).await;
            assert_eq!(
                stopped(path).await,
                "Home kept the stored copy because another item uses it."
            );
        }

        // Receipts that Home cannot read name nobody.
        home.publish("Documents/one.jpg").await;
        let receipts = dir.join("ElastOS/SystemServices/Content/availability-receipts.jsonl");
        let mut damaged = fs::read(&receipts).unwrap();
        damaged.extend_from_slice(b"cut line\n");
        fs::write(&receipts, damaged).unwrap();
        assert_eq!(
            stopped("Documents/one.jpg").await,
            "Home kept the stored copy because it could not verify who needs it."
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn another_persons_unpublish_never_affects_a_publication_it_cannot_see_or_read() {
        // Neither person is in the passkey list, and Alma's record is
        // unreadable by the time Bruno withdraws.
        let alma = home("did:key:z6MkAlmaUnlisted").await;
        let bruno_id = "did:key:z6MkBrunoUnlisted";
        alma.write("Documents/same.txt", b"shared bytes").await;
        let published = alma.publish("Documents/same.txt").await;
        let cid = published["data"]["cid"].as_str().unwrap().to_string();
        let bruno_uri = format!(
            "{}/Documents/same.txt",
            crate::auth::principal_localhost_root(bruno_id)
        );
        crate::auth::store_test_human_principal(alma.dir.path(), bruno_id);
        crate::auth::store_test_principal_root_protection_for(
            alma.dir.path(),
            bruno_id,
            &crate::auth::principal_localhost_root(bruno_id),
        );
        let as_bruno = |op: &str, mut body: Value| {
            body["op"] = json!(op);
            body["principal_id"] = json!(bruno_id);
            let (dir, registry) = (alma.dir.path().to_path_buf(), alma.registry.clone());
            async move { handle_object_provider_runtime_request(&dir, registry, &body).await }
        };
        let write = as_bruno(
            "write",
            json!({
                "uri": bruno_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"shared bytes"),
            }),
        )
        .await;
        assert_eq!(write["status"], "ok", "{write}");
        let bruno = as_bruno("publish", json!({ "uri": bruno_uri })).await;
        assert_eq!(bruno["data"]["cid"], cid.as_str());

        let other = alma.uri("Documents/same.txt");
        let refused = as_bruno("unpublish", json!({ "uri": other })).await;
        assert_eq!(refused["status"], "error");
        let record_path = rooted_localhost_fs_path(
            alma.dir.path(),
            &publish_record_uri(&alma.root, &alma.uri("Documents/same.txt")),
        )
        .unwrap();
        std::fs::write(&record_path, b"unreadable").unwrap();

        let unpublish = as_bruno("unpublish", json!({ "uri": bruno_uri })).await;
        assert_eq!(
            unpublish["data"]["availability"]["note"],
            "Home kept the stored copy because another item uses it."
        );
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        assert!(
            cid_is_published_here(alma.dir.path(), &cid),
            "Alma's stays served"
        );
        // A restart serves only what a readable active record backs.
        reconcile_published_cids(alma.dir.path());
        assert!(
            !cid_is_published_here(alma.dir.path(), &cid),
            "an unreadable record is not served after a restart"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_interrupted_publish_serves_nothing_even_for_bytes_shared_before() {
        let home = home("did:key:z6MkPublishCrashes").await;
        home.write("Documents/c.txt", b"crash").await;
        let first = home.publish("Documents/c.txt").await;
        let cid = first["data"]["cid"].as_str().unwrap().to_string();
        let unpublish = home
            .call("unpublish", json!({ "uri": home.uri("Documents/c.txt") }))
            .await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        assert!(!cid_is_published_here(home.dir.path(), &cid));

        // Publishing the same bytes again stops after the pin, before the
        // record: the old link stays unserved and Library shows no publication.
        home.registry
            .send_raw(
                "content",
                &json!({
                    "op": "publish",
                    "kind": "file",
                    "data": base64::engine::general_purpose::STANDARD.encode(b"crash"),
                    "pin": true,
                }),
            )
            .await
            .unwrap();
        assert!(!cid_is_published_here(home.dir.path(), &cid));
        assert!(home.stat("Documents/c.txt").await["publication"].is_null());

        let again = home.publish("Documents/c.txt").await;
        assert_eq!(again["status"], "ok", "{again}");
        assert!(cid_is_published_here(home.dir.path(), &cid));
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rename_racing_a_publish_keeps_the_record_with_the_file() {
        let home = home("did:key:z6MkPublishRenameRace").await;
        home.write("Documents/a.txt", b"race").await;
        let (publish, rename) = tokio::join!(
            home.publish("Documents/a.txt"),
            home.call(
                "rename",
                json!({ "uri": home.uri("Documents/a.txt"), "name": "b.txt" })
            )
        );
        assert_eq!(rename["status"], "ok", "{rename}");
        // Whichever ran first, no publication is left at a missing path.
        for record in plain_publish_records(home.dir.path(), home.principal) {
            assert_eq!(record.object_uri, home.uri("Documents/b.txt"), "{publish}");
        }
        if publish["status"] == "ok" {
            assert_eq!(
                home.stat("Documents/b.txt").await["publication"]["cid"],
                publish["data"]["cid"]
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_chat_attach_interrupted_after_its_record_posts_it_or_answers_withdrawn() {
        let home = home("did:key:z6MkAttachInterrupted").await;
        home.write("Documents/post.txt", b"post me").await;
        let uri = home.uri("Documents/post.txt");
        let library = LibraryContext::existing(home.dir.path(), home.principal).unwrap();
        let bind = |request_id: &str, publication_id: &str| {
            write_runtime_json(
                home.dir.path(),
                home.principal,
                &chat_attach_binding_uri(&library, request_id),
                &ChatAttachBinding {
                    schema: "elastos.library.chat-attach/v1".to_string(),
                    request_id: request_id.to_string(),
                    uri: uri.clone(),
                    if_revision: None,
                    publication_id: publication_id.to_string(),
                    bound_at: now_ts(),
                    name: None,
                    size_bytes: None,
                },
            )
            .unwrap();
        };
        let attach = |request_id: &'static str| {
            chat_attach_publication(
                home.dir.path(),
                &home.registry,
                &library,
                request_id,
                &uri,
                None,
                || Ok(()),
            )
        };
        // Bound and recorded under its own id; the binding was not updated.
        bind("chat-attach:cut", "intended-id");
        let recorded = {
            let _serialized = PUBLICATIONS.lock().await;
            publish_library_uri_locked(
                home.dir.path(),
                &home.registry,
                &library,
                &uri,
                None,
                Some("intended-id".to_string()),
            )
            .await
            .unwrap()
        };
        let resumed = attach("chat-attach:cut").await.unwrap();
        assert_eq!(resumed.cid, recorded.cid);
        assert_eq!(resumed.name, "post.txt");
        assert_eq!(resumed.size_bytes, 7);
        // A second request bound before it reused that publication.
        bind("chat-attach:reuse", "never-recorded");
        let reused = attach("chat-attach:reuse").await.unwrap();
        assert_eq!(reused.cid, recorded.cid);
        assert_eq!(home.requests("publish").len(), 1);

        let unpublish = home.call("unpublish", json!({ "uri": uri })).await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        for request_id in ["chat-attach:cut", "chat-attach:reuse"] {
            let replay = attach(request_id).await.err().unwrap();
            assert_eq!(find_library_refusal(&replay).unwrap().code, "withdrawn");
        }
        assert_eq!(home.requests("publish").len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn changed_bytes_need_unpublish_before_a_new_publication() {
        let home = home("did:key:z6MkPublishChanged").await;
        home.write("Documents/draft.txt", b"first").await;
        let first = home.publish("Documents/draft.txt").await;
        let first_cid = first["data"]["cid"].as_str().unwrap().to_string();

        home.write("Documents/draft.txt", b"second").await;
        // The listing still names the published CID, not the new bytes.
        assert_eq!(
            home.stat("Documents/draft.txt").await["publication"]["cid"],
            first_cid
        );
        let changed = home.publish("Documents/draft.txt").await;
        assert_refused(&changed, "changed_since_publish");
        assert_eq!(home.requests("publish").len(), 1);

        let unpublish = home
            .call(
                "unpublish",
                json!({ "uri": home.uri("Documents/draft.txt") }),
            )
            .await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        let second = home.publish("Documents/draft.txt").await;
        assert_eq!(second["status"], "ok", "{second}");
        assert_ne!(second["data"]["cid"], first_cid);
        assert_eq!(home.requests("publish").len(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rename_and_move_carry_the_publication_and_trash_waits_for_unpublish() {
        let home = home("did:key:z6MkPublishMoves").await;
        home.write("Documents/Shared/a.txt", b"carried").await;
        let publish = home.publish("Documents/Shared/a.txt").await;
        let cid = publish["data"]["cid"].as_str().unwrap().to_string();

        let rename = home
            .call(
                "rename",
                json!({ "uri": home.uri("Documents/Shared/a.txt"), "name": "b.txt" }),
            )
            .await;
        assert_eq!(rename["status"], "ok", "{rename}");
        assert_eq!(rename["data"]["object"]["publication"]["cid"], cid);

        home.write("Documents/Other/keep.txt", b"keep").await;
        let moved = home
            .call(
                "move",
                json!({
                    "uri": home.uri("Documents/Shared/b.txt"),
                    "target_parent_uri": home.uri("Documents/Other"),
                }),
            )
            .await;
        assert_eq!(moved["status"], "ok", "{moved}");
        assert_eq!(moved["data"]["object"]["publication"]["cid"], cid);

        // A folder rename carries the publications inside it.
        let folder = home
            .call(
                "rename",
                json!({ "uri": home.uri("Documents/Other"), "name": "Moved" }),
            )
            .await;
        assert_eq!(folder["status"], "ok", "{folder}");
        assert_eq!(
            home.stat("Documents/Moved/b.txt").await["publication"]["cid"],
            cid
        );
        // Nothing published is left behind at the old places.
        home.write("Documents/Shared/a.txt", b"new file").await;
        assert!(home.stat("Documents/Shared/a.txt").await["publication"].is_null());

        for uri in ["Documents/Moved/b.txt", "Documents/Moved"] {
            let trash = home.call("trash", json!({ "uri": home.uri(uri) })).await;
            assert_refused(&trash, "published_withdraw_first");
        }
        assert!(home.path("Documents/Moved/b.txt").is_file());

        let unpublish = home
            .call(
                "unpublish",
                json!({ "uri": home.uri("Documents/Moved/b.txt") }),
            )
            .await;
        assert_eq!(unpublish["status"], "ok", "{unpublish}");
        assert!(!cid_is_published_here(home.dir.path(), &cid));
        let trash = home
            .call("trash", json!({ "uri": home.uri("Documents/Moved") }))
            .await;
        assert_eq!(trash["status"], "ok", "{trash}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_move_drops_the_old_record_before_the_index_names_the_new_one() {
        let home = home("did:key:z6MkMoveRecordOrder").await;
        let from = home.uri("Documents/a.txt");
        let to = home.uri("Documents/b.txt");
        let later = home.uri("Documents/c.txt");
        let record = serde_json::from_value(json!({
            "schema": "elastos.library.publish-record/v1",
            "object_uri": from,
            "cid": "cid-move-order",
            "published_at": 1,
            "receipt": {},
            "availability": {"status": "local_pinned"},
            "publication_id": "pub-move-order",
            "content_security": {
                "schema": "elastos.library.published-content-security/v1",
                "object_uri": from,
                "published_payload": "plain_content"
            }
        }))
        .unwrap();
        for file in ["Documents/a.txt", "Documents/b.txt", "Documents/c.txt"] {
            home.write(file, b"moved").await;
        }
        write_publish_record(home.dir.path(), home.principal, &record).unwrap();

        arm_move_gap(1);
        let stopped = move_publish_record(home.dir.path(), home.principal, &from, &to);
        assert!(stopped.is_err(), "{stopped:?}");
        assert!(read_publish_record(home.dir.path(), home.principal, &from).is_err());
        assert!(read_publish_record(home.dir.path(), home.principal, &to).is_err());
        assert!(!cid_is_published_here(home.dir.path(), "cid-move-order"));

        write_publish_record(home.dir.path(), home.principal, &record).unwrap();
        arm_move_gap(2);
        let index_stopped = move_publish_record(home.dir.path(), home.principal, &from, &to);
        assert!(index_stopped.is_err(), "{index_stopped:?}");
        assert!(read_publish_record(home.dir.path(), home.principal, &from).is_err());
        let kept = read_publish_record(home.dir.path(), home.principal, &to).unwrap();
        assert_eq!(kept.object_uri, to);
        assert!(record_is_published(&kept));
        assert!(!cid_is_published_here(home.dir.path(), "cid-move-order"));

        move_publish_record(home.dir.path(), home.principal, &to, &later).unwrap();
        assert!(read_publish_record(home.dir.path(), home.principal, &to).is_err());
        assert!(read_publish_record(home.dir.path(), home.principal, &later).is_ok());
        assert!(cid_is_published_here(home.dir.path(), "cid-move-order"));
    }

    /// This Home's file store at the next start: it answers each release.
    #[cfg(unix)]
    #[derive(Default)]
    struct CopyStore {
        released: Mutex<Vec<Value>>,
        down: AtomicBool,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for CopyStore {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".into()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }
        fn name(&self) -> &'static str {
            "copy-store"
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            if self.down.load(Ordering::SeqCst) {
                return Err(ProviderError::Provider("the store is down".into()));
            }
            // Whoever stops an older share asks if the store still holds the file.
            if request["op"] == "pin_status" {
                return Ok(json!({"status": "ok", "data": {"pinned": true}}));
            }
            assert_eq!(request["op"], "runtime_remove_stored_copy", "{request}");
            self.released.lock().unwrap().push(request.clone());
            Ok(json!({"status": "ok", "data": true}))
        }
    }

    #[cfg(unix)]
    async fn home_that_starts_again(principal: &'static str) -> (Home, Arc<CopyStore>) {
        let home = home(principal).await;
        crate::collaboration_discovery_runtime::tests::fixture_passkey_proof_binding(
            home.dir.path(),
            principal,
            "copies",
        );
        *home.content.copy_home.lock().unwrap() =
            Some((home.dir.path().to_owned(), principal, String::new()));
        let store = Arc::new(CopyStore::default());
        home.registry
            .register_sub_provider("ipfs", store.clone())
            .await
            .unwrap();
        (home, store)
    }

    #[cfg(unix)]
    fn copy_notes(home: &Home) -> Vec<String> {
        COPY_NOTE_FOLDERS
            .iter()
            .flat_map(|folder| {
                let folder = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/{folder}"));
                runtime_json_names(home.dir.path(), &folder).unwrap()
            })
            .collect()
    }

    /// Home stops while it renames a shared file. The next start releases the
    /// stored copy that no share names any more, and leaves every other.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_releases_the_copy_that_a_stopped_rename_left() {
        for stop in [
            "",
            "before the file",
            "after the file",
            "between the records",
        ] {
            let (home, store) = home_that_starts_again("did:key:z6MkStoppedRename").await;
            let dir = home.dir.path();
            let (from, to) = ("Documents/a.txt", "Documents/b.txt");
            home.write(from, b"shared").await;
            home.publish(from).await;
            let record = read_publish_record(dir, home.principal, &home.uri(from)).unwrap();
            assert!(copy_notes(&home).is_empty());

            if stop == "between the records" {
                arm_move_gap(1);
            }
            let context = LibraryContext::existing(dir, home.principal).unwrap();
            let place = |path| library_target(dir, home.principal, &home.uri(path)).unwrap();
            let moved = move_publish_record_in_context(
                dir,
                &context,
                &home.uri(from),
                &home.uri(to),
                |_| {
                    if stop != "before the file" {
                        let rule = StartWalkRule::new(dir, &home.root);
                        let (from, to) = (place(from), place(to));
                        copy_library_file_in_context(dir, &context, &rule, &from, &to)?;
                        std::fs::remove_file(&from.path)?;
                    }
                    // Wherever Home stops, a contact is served nothing.
                    assert!(!cid_is_published_here(dir, &record.cid), "{stop}");
                    anyhow::ensure!(!stop.ends_with("the file"), "Home stopped here");
                    Ok(())
                },
            );
            assert_eq!(moved.is_ok(), stop.is_empty(), "{stop}: {moved:?}");
            assert_eq!(copy_notes(&home).is_empty(), stop.is_empty(), "{stop}");
            // A move that failed left the file and its share where they were.
            let released = ["after the file", "between the records"].contains(&stop);
            assert_eq!(cid_is_published_here(dir, &record.cid), !released, "{stop}");

            reconcile_published_cids(dir);
            assert_eq!(cid_is_published_here(dir, &record.cid), !released, "{stop}");
            if stop == "after the file" {
                // The old record is still there, so its note stays.
                let note = retained_note_uri(&context, "fixture-root");
                let settled = copy_note_is_settled(dir, &home.registry, &context, &note).await;
                assert!(!settled.unwrap());
            }
            // A store that does not answer leaves the note for a later start.
            store.down.store(true, Ordering::SeqCst);
            settle_copy_notes(dir, &home.registry).await;
            assert_eq!(copy_notes(&home).len(), usize::from(released), "{stop}");
            store.down.store(false, Ordering::SeqCst);
            settle_copy_notes(dir, &home.registry).await;

            assert!(copy_notes(&home).is_empty(), "{stop}");
            assert_eq!(cid_is_published_here(dir, &record.cid), !released, "{stop}");
            let asked = std::mem::take(&mut *store.released.lock().unwrap());
            if released {
                assert_eq!(asked.len(), 1, "{stop}: {asked:?}");
                assert_eq!(asked[0]["root"], "fixture-root", "{stop}");
                assert_eq!(asked[0]["cid"], record.cid, "{stop}");
                assert_eq!(asked[0]["id"], record.publication_id.unwrap(), "{stop}");
                // The file is there, and the person can share it again.
                assert_eq!(home.publish(to).await["status"], "ok", "{stop}");
            } else {
                assert!(asked.is_empty(), "{stop}: {asked:?}");
                let shared = if stop.is_empty() { to } else { from };
                assert!(record_is_published(
                    &read_publish_record(dir, home.principal, &home.uri(shared)).unwrap()
                ));
            }
        }
    }

    /// Starts Home's services, and answers whether contacts were served `cid`
    /// at the moment Carrier starts.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn served_when_home_starts(home: &Home, cid: &str) -> anyhow::Result<bool> {
        let dir = home.dir.path();
        let served = std::cell::Cell::new(None);
        let started = crate::server_infra::setup_home_services::<elastos_identity::DidSigner>(
            dir,
            crate::collaboration_startup::load_and_accept_collaboration_startup_configuration(dir)?,
            async {
                served.set(Some(cid_is_published_here(dir, cid)));
                bail!("Carrier starts here")
            },
            home.registry.clone(),
            None,
        );
        assert!(Box::pin(started).await.is_err());
        served.get().context("Carrier did not start")
    }

    /// Home stops after a rename took a shared file away and before the new
    /// record. No contact is served from the moment Carrier starts, and the
    /// person can share the file at once. A Home that starts locked reads no
    /// note and starts no store; it does so once it is open. A share that an
    /// earlier version made ends in the same way, and its copy stays.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_start_ends_the_share_of_a_stopped_rename_before_a_contact_asks() -> anyhow::Result<()>
    {
        for (locked, earlier) in [(false, false), (true, false), (false, true)] {
            let (home, store) = home_that_starts_again("person:local:publisher").await;
            let dir = home.dir.path();
            let (from, to) = ("Documents/a.txt", "Documents/b.txt");
            home.write(from, b"shared").await;
            assert_eq!(home.publish(from).await["status"], "ok");
            if locked {
                crate::HomeKeyVault::unlock_for_test(dir)?;
            }
            let (from, to_uri) = (home.uri(from), home.uri(to));
            let mut old = read_publish_record(dir, home.principal, &from)?;
            if earlier {
                old.stored_root = None;
                write_publish_record(dir, home.principal, &old)?;
            }
            let context = LibraryContext::existing(dir, home.principal)?;
            let stopped = move_publish_record_in_context(dir, &context, &from, &to_uri, |_| {
                let rule = StartWalkRule::new(dir, &home.root);
                let from = library_target(dir, home.principal, &from)?;
                let to = library_target(dir, home.principal, &to_uri)?;
                copy_library_file_in_context(dir, &context, &rule, &from, &to)?;
                std::fs::remove_file(&from.path)?;
                bail!("Home stopped here")
            });
            assert_eq!(stopped.unwrap_err().to_string(), "Home stopped here");
            if locked {
                crate::HomeKeyVault::lock(dir);
            }

            assert!(
                !served_when_home_starts(&home, &old.cid).await?,
                "locked: {locked}, earlier: {earlier}"
            );
            if locked {
                tokio::task::yield_now().await;
                assert!(store.released.lock().unwrap().is_empty());
                assert_eq!(copy_notes(&home).len(), 1);
                crate::HomeKeyVault::unlock_for_test(dir)?;
            }
            assert!(!cid_is_published_here(dir, &old.cid), "locked: {locked}");

            assert_eq!(home.stat(to).await["published_cid"], Value::Null);
            assert_eq!(home.publish(to).await["status"], "ok");
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !copy_notes(&home).is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            let released = store.released.lock().unwrap().clone();
            let asked: Vec<_> = released.iter().map(|copy| copy["id"].clone()).collect();
            let expected = (!earlier).then(|| json!(old.publication_id));
            assert_eq!(asked, Vec::from_iter(expected), "locked: {locked}");
            assert!(cid_is_published_here(dir, &old.cid), "locked: {locked}");
            crate::HomeKeyVault::lock(dir);
        }
        Ok(())
    }

    /// An earlier version moved the file of a share first and its record later,
    /// left no note, and kept the share in the served list. It stopped before
    /// the new record, or before the old one was gone. The start serves a share
    /// only with its file, and the old folder is free again.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_start_ends_a_share_that_an_earlier_version_left_without_its_file(
    ) -> anyhow::Result<()> {
        for new_record in [false, true] {
            let (home, store) = home_that_starts_again("person:local:publisher").await;
            let dir = home.dir.path();
            let (from, to) = ("Documents/Old/a.txt", "Documents/b.txt");
            let folder = home.call(
                "mkdir",
                json!({"parent_uri": home.uri("Documents"), "name": "Old"}),
            );
            assert_eq!(folder.await["status"], "ok");
            home.write(from, b"shared").await;
            assert_eq!(home.publish(from).await["status"], "ok");
            let mut record = read_publish_record(dir, home.principal, &home.uri(from))?;
            record.stored_root = None;
            write_publish_record(dir, home.principal, &record)?;
            let context = LibraryContext::existing(dir, home.principal)?;
            let place = |path| library_target(dir, home.principal, &home.uri(path));
            let rule = StartWalkRule::new(dir, &home.root);
            copy_library_file_in_context(dir, &context, &rule, &place(from)?, &place(to)?)?;
            std::fs::remove_file(home.path(from))?;
            if new_record {
                record.object_uri = home.uri(to);
                write_publish_record(dir, home.principal, &record)?;
            }
            assert!(copy_notes(&home).is_empty());
            assert!(published_cids(dir)?.contains(&record.cid));

            let served = served_when_home_starts(&home, &record.cid).await?;
            assert_eq!(served, new_record);
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while read_publish_record(dir, home.principal, &home.uri(from)).is_ok() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .context("the old record is still there")?;
            // The place is free: a new file there is not shared.
            assert_eq!(cid_is_published_here(dir, &record.cid), new_record);
            home.write(from, b"new file").await;
            assert_eq!(home.stat(from).await["published_cid"], Value::Null);
            assert_eq!(cid_is_published_here(dir, &record.cid), new_record);
            let trash = home.call("trash", json!({"uri": home.uri("Documents/Old")}));
            assert_eq!(trash.await["status"], "ok");
            assert!(store.released.lock().unwrap().is_empty());

            // Library offers what fits the file, and the start does not undo it.
            let cid = json!(record.cid);
            let shown = home.stat(to).await["published_cid"].clone();
            assert_eq!(shown, if new_record { cid } else { Value::Null });
            if !new_record {
                assert_eq!(home.publish(to).await["status"], "ok");
                assert!(served_when_home_starts(&home, &record.cid).await?);
            }
            let stopped = home.call("unpublish", json!({"uri": home.uri(to)}));
            assert_eq!(stopped.await["status"], "ok");
            assert!(!served_when_home_starts(&home, &record.cid).await?);
        }
        Ok(())
    }

    /// Only a file that is certainly gone ends its share. While Home cannot
    /// look into the folder, no contact is served. Once Home can, or a move
    /// brings the file back at that moment, the share is served again at once,
    /// as Library shows it, and no new start is needed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_keeps_a_share_whose_file_can_still_be_there() {
        use std::os::unix::fs::PermissionsExt;
        let (home, _store) = home_that_starts_again("did:key:z6MkFileStillThere").await;
        let dir = home.dir.path();
        home.write("Documents/a.txt", b"shared").await;
        let published = home.publish("Documents/a.txt").await;
        let cid = published["data"]["cid"].as_str().unwrap();
        let (file, folder) = (home.path("Documents/a.txt"), home.path("Documents"));
        let allow = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let served = || cid_is_published_here(dir, cid);

        allow(0o000);
        reconcile_published_cids(dir);
        let while_starting = served();
        settle_copy_notes(dir, &home.registry).await;
        let after_the_start = served();
        allow(0o700);
        assert!(!while_starting && !after_the_start);
        assert_eq!(home.stat("Documents/a.txt").await["published_cid"], cid);
        assert!(served(), "Library shows it as shared");
        reconcile_published_cids(dir);
        assert!(served());

        let aside = folder.join("aside");
        std::fs::rename(&file, &aside).unwrap();
        reconcile_published_cids(dir);
        assert!(!served());
        {
            let moving = PUBLICATIONS.lock().await;
            let mut settling = std::pin::pin!(settle_copy_notes(dir, &home.registry));
            assert!(futures_util::poll!(settling.as_mut()).is_pending());
            std::fs::rename(&aside, &file).unwrap();
            drop(moving);
            settling.await;
        }
        assert_eq!(home.stat("Documents/a.txt").await["published_cid"], cid);
        assert!(served(), "Library shows it as shared");
        reconcile_published_cids(dir);
        assert!(served());

        // A move that fails while Home cannot look leaves the share as it was.
        let context = LibraryContext::existing(dir, home.principal).unwrap();
        let (from, to) = (home.uri("Documents/a.txt"), home.uri("Documents/b.txt"));
        let failed = move_publish_record_in_context(dir, &context, &from, &to, |_| {
            allow(0o000);
            bail!("the folder cannot be opened")
        });
        let while_failed = served();
        allow(0o700);
        assert!(failed.is_err() && !while_failed);
        assert_eq!(home.stat("Documents/a.txt").await["published_cid"], cid);
        assert!(served(), "Library shows it as shared");
    }

    /// A move of an earlier version stopped between its two records, and this
    /// start cannot look into either folder. The share is served once Home can
    /// look into the folder that has the file, whichever of the two it is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_serves_a_share_with_two_records_from_the_place_that_has_its_file() {
        use std::os::unix::fs::PermissionsExt;
        for has_file in ["Documents/a.txt", "Pictures/a.txt"] {
            let (home, _store) = home_that_starts_again("did:key:z6MkTwoRecords").await;
            let dir = home.dir.path();
            for file in ["Documents/a.txt", "Pictures/a.txt"] {
                home.write(file, b"shared").await;
            }
            let published = home.publish("Documents/a.txt").await;
            assert_eq!(published["status"], "ok", "{published}");
            let mut record =
                read_publish_record(dir, home.principal, &home.uri("Documents/a.txt")).unwrap();
            record.object_uri = home.uri("Pictures/a.txt");
            write_publish_record(dir, home.principal, &record).unwrap();
            for file in ["Documents/a.txt", "Pictures/a.txt"] {
                if file != has_file {
                    std::fs::remove_file(home.path(file)).unwrap();
                }
            }
            let allow = |mode| {
                for folder in ["Documents", "Pictures"] {
                    let mode = std::fs::Permissions::from_mode(mode);
                    std::fs::set_permissions(home.path(folder), mode).unwrap();
                }
            };

            allow(0o000);
            reconcile_published_cids(dir);
            settle_copy_notes(dir, &home.registry).await;
            let without_a_look = cid_is_published_here(dir, &record.cid);
            allow(0o700);
            assert!(!without_a_look, "{has_file}");
            assert_eq!(home.stat(has_file).await["published_cid"], record.cid);
            assert!(cid_is_published_here(dir, &record.cid), "{has_file}");

            // The next start removes the other record, and the share stays.
            settle_copy_notes(dir, &home.registry).await;
            assert_eq!(publish_records(dir, home.principal).len(), 1, "{has_file}");
            assert!(cid_is_published_here(dir, &record.cid), "{has_file}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_index_rebuild_waits_for_a_withdrawal() {
        for other_process in [false, true] {
            let (home, _store) = home_that_starts_again("did:key:z6MkRebuildWithdrawal").await;
            let dir = home.dir.path();
            let file = "Documents/a.txt";
            home.write(file, b"shared").await;
            let published = home.publish(file).await;
            let cid = published["data"]["cid"].as_str().unwrap();
            let uri = home.uri(file);
            let record = read_publish_record(dir, home.principal, &uri).unwrap();
            assert!(cid_is_published_here(dir, cid));
            let writer = match other_process {
                false => Some(PUBLICATIONS.lock().await),
                true => None,
            };
            let withdrawal =
                set_published_index_entry(dir, home.principal, &record, false).unwrap();
            let other = other_process.then_some(withdrawal);
            // Withdrawal takes the entry out before it removes the record.
            std::thread::scope(|scope| {
                let (send, done) = std::sync::mpsc::channel();
                scope.spawn(move || send.send(rebuild_published_cids(dir)).unwrap());
                let early = done.recv_timeout(std::time::Duration::from_millis(300));
                remove_publish_record(dir, home.principal, &uri).unwrap();
                drop(other);
                drop(writer);
                assert!(early.is_err(), "the rebuild passed the writer");
                done.recv().unwrap().unwrap();
            });
            assert!(
                !cid_is_published_here(dir, cid),
                "other process: {other_process}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_index_stays_locked_until_the_old_record_goes() {
        for rename in [false, true] {
            let (home, _store) = home_that_starts_again("did:key:z6MkWithdrawalLock").await;
            let dir = home.dir.path();
            let file = "Documents/report.pdf";
            home.write(file, b"shared").await;
            let published = home.publish(file).await;
            let cid = published["data"]["cid"].as_str().unwrap();
            arm_move_gap(3);
            if rename {
                let to = "Documents/moved.pdf";
                let context = LibraryContext::existing(dir, home.principal).unwrap();
                move_publish_record_in_context(
                    dir,
                    &context,
                    &home.uri(file),
                    &home.uri(to),
                    |_| Ok(std::fs::rename(home.path(file), home.path(to))?),
                )
                .unwrap();
            } else {
                fs::remove_file(home.path(file)).unwrap();
                chat_file_keep(dir, home.principal, "report.pdf", "application/pdf", b"new")
                    .unwrap();
            }
            assert!(!take_move_gap(3), "the old record was never removed");
            assert!(read_publish_record(dir, home.principal, &home.uri(file)).is_err());
            rebuild_published_cids(dir).unwrap();
            assert_eq!(cid_is_published_here(dir, cid), rename);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_index_requires_the_original_spelling_on_disk() {
        for (file, replacement) in [
            ("Documents/a.txt", "Documents/A.txt"),
            ("Documents/Sub/a.txt", "Documents/sub/a.txt"),
        ] {
            let (home, _store) = home_that_starts_again("did:key:z6MkExactName").await;
            let dir = home.dir.path();
            home.write(file, b"shared").await;
            let published = home.publish(file).await;
            let cid = published["data"]["cid"].as_str().unwrap();
            assert!(cid_is_published_here(dir, cid));
            fs::remove_file(home.path(file)).unwrap();
            if Path::new(file).parent() != Path::new(replacement).parent() {
                std::fs::remove_dir(home.path(file).parent().unwrap()).unwrap();
            }
            home.write(replacement, b"new").await;
            assert!(!cid_is_published_here(dir, cid));
            rebuild_published_cids(dir).unwrap();
            assert!(!cid_is_published_here(dir, cid));
            settle_copy_notes(dir, &home.registry).await;
            assert!(publish_records(dir, home.principal).is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_index_drops_the_old_share_before_a_new_write() {
        for create_only in [false, true] {
            let home = home("did:key:z6MkNewAtOldPlace").await;
            let file = "Documents/a.txt";
            home.write(file, b"shared").await;
            let first = home.publish(file).await;
            let cid = first["data"]["cid"].as_str().unwrap();
            std::fs::remove_file(home.path(file)).unwrap();
            let write = home
                .call(
                    "write",
                    json!({
                        "uri": home.uri(file),
                        "create_only": create_only,
                        "data": base64::engine::general_purpose::STANDARD.encode(b"new"),
                    }),
                )
                .await;
            assert_eq!(write["status"], "ok", "{write}");
            assert!(write["data"]["object"]["published_cid"].is_null());
            assert!(!cid_is_published_here(home.dir.path(), cid));
            assert_eq!(home.publish(file).await["status"], "ok");
            assert!(!cid_is_published_here(home.dir.path(), cid));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publication_index_drops_the_old_share_before_a_rename() {
        let home = home("did:key:z6MkMovedToOldPlace").await;
        let (to, from) = ("Documents/a.txt", "Documents/b.txt");
        home.write(to, b"first").await;
        home.write(from, b"second").await;
        let first = home.publish(to).await;
        let second = home.publish(from).await;
        let old = first["data"]["cid"].as_str().unwrap();
        let new = second["data"]["cid"].as_str().unwrap();
        assert_ne!(old, new);
        std::fs::remove_file(home.path(to)).unwrap();
        let moved = home
            .call("rename", json!({"uri": home.uri(from), "name": "a.txt"}))
            .await;
        assert_eq!(moved["status"], "ok", "{moved}");
        assert_eq!(home.stat(to).await["published_cid"], new);
        let dir = home.dir.path();
        assert!(cid_is_published_here(dir, new));
        assert!(!cid_is_published_here(dir, old));
        let stopped = home.call("unpublish", json!({"uri": home.uri(to)})).await;
        assert_eq!(stopped["status"], "ok", "{stopped}");
        assert!(!cid_is_published_here(dir, old));
        assert!(!cid_is_published_here(dir, new));
    }

    /// Library's helper moves a file while the Runtime ends another share. The
    /// helper reads the list only after that, so the ended share stays ended.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_move_waits_for_the_list_and_brings_no_ended_share_back() {
        let (home, _store) = home_that_starts_again("did:key:z6MkTwoWriters").await;
        let dir = home.dir.path();
        home.write("Documents/a.txt", b"shared").await;
        let published = home.publish("Documents/a.txt").await;
        assert_eq!(published["status"], "ok", "{published}");
        let from = home.uri("Documents/a.txt");
        let cid = read_publish_record(dir, home.principal, &from).unwrap().cid;
        publish_cid_for_test(dir, "ended");

        // The other process has read the list and not written it yet.
        let other = hold_published_index(dir).unwrap();
        let mut list = load_published_index(dir).unwrap();
        std::thread::scope(|scope| {
            let (done, moved) = std::sync::mpsc::channel();
            let to = home.uri("Documents/b.txt");
            let (from, principal) = (&from, home.principal);
            scope.spawn(move || {
                let context = LibraryContext::existing(dir, principal).unwrap();
                let place = |uri: &str| rooted_localhost_fs_path(dir, uri).unwrap();
                let result = move_publish_record_in_context(dir, &context, from, &to, |_| {
                    Ok(std::fs::rename(place(from), place(&to))?)
                });
                done.send(result).unwrap();
            });
            let early = moved.recv_timeout(std::time::Duration::from_millis(300));
            list.publications.remove("test:ended");
            let list = serde_json::to_vec_pretty(&list).unwrap();
            crate::auth::atomic_write(&published_index_path(dir), &list).unwrap();
            drop(other);
            assert!(early.is_err(), "the move did not wait");
            moved.recv().unwrap().unwrap();
        });
        assert!(!cid_is_published_here(dir, "ended"));
        assert!(cid_is_published_here(dir, &cid));
    }

    /// Home stops after the store has the copy and before the share has its
    /// record. The next start asks the store for it by the share's own id.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_releases_the_copy_that_a_stopped_share_left() {
        let (home, store) = home_that_starts_again("did:key:z6MkStoppedShare").await;
        let dir = home.dir.path();
        home.write("Documents/a.txt", b"shared").await;
        let records = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/Published"));
        let records = rooted_localhost_fs_path(dir, &records).unwrap();
        let allow = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&records, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        fs::create_dir_all(&records).unwrap();
        allow(0o500);
        let stopped = home.publish("Documents/a.txt").await;
        allow(0o700);
        assert_eq!(stopped["status"], "error", "{stopped}");
        assert_eq!(home.requests("publish").len(), 1);
        assert_eq!(copy_notes(&home).len(), 1);

        // A share record that Home cannot read could be the one of this copy.
        fs::write(records.join("other.json"), b"not a record").unwrap();
        settle_copy_notes(dir, &home.registry).await;
        assert!(store.released.lock().unwrap().is_empty());
        assert_eq!(copy_notes(&home).len(), 1);
        fs::remove_file(records.join("other.json")).unwrap();

        release_leftover_copies(dir, &home.registry);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !copy_notes(&home).is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let asked = store.released.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0]["id"], home.requests("publish")[0]["copy_id"]);
        assert_eq!(
            (&asked[0]["root"], &asked[0]["cid"]),
            (&json!(""), &json!(""))
        );
    }

    #[cfg(unix)]
    #[test]
    fn wallet_signin_library_recipient_proof_preserves_runtime_source_and_recipient() {
        let mut proof = serde_json::json!({"schema":"elastos.library.recipient-proof/v1","source":"runtime-launch-grant","proof_binding_id":"proof:signin-wallet:fixture","recipient":"person:local:alice","session_id":"auth:wallet:fixture"});
        assert!(validate_shared_access_recipient_proof("person:local:alice", Some(&proof)).is_ok());
        assert!(validate_shared_access_recipient_proof("person:local:bob", Some(&proof)).is_err());
        proof["source"] = serde_json::json!("wallet-input");
        assert!(
            validate_shared_access_recipient_proof("person:local:alice", Some(&proof)).is_err()
        );
    }

    /// A stored ZIP whose entries carry these exact name bytes. The writer takes
    /// text only, so each name goes in as letters of its length first.
    #[cfg(unix)]
    fn zip_with_raw_names(names: &[&[u8]]) -> Vec<u8> {
        use std::io::Write as _;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (at, name) in names.iter().enumerate() {
            let place = (b'A' + at as u8) as char;
            let holder = place.to_string().repeat(name.len());
            writer.start_file(holder, options).unwrap();
            writer.write_all(b"inside").unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        for (at, name) in names.iter().enumerate() {
            let holder = vec![b'A' + at as u8; name.len()];
            while let Some(found) = memchr::memmem::find(&bytes, &holder) {
                bytes[found..found + name.len()].copy_from_slice(name);
            }
        }
        bytes
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_zip_with_names_of_an_older_way_says_so() {
        // 予定表.xlsx on Japanese, 成功.txt on Taiwanese and Отчёт.docx on Russian Windows.
        let japanese: &[u8] = b"\x97\x5c\x92\xe8\x95\x5c.xlsx";
        let taiwanese: &[u8] = b"\xa6\xa8\xa5\x5c.txt";
        let russian: &[u8] = b"\x8e\xe2\xe7\xf1\xe2.docx";
        let home = home("person:local:older-zip").await;
        for (archive, name, readable) in [
            ("Japan.zip", japanese, false),
            ("Taiwan.zip", taiwanese, false),
            ("Russia.zip", russian, true),
        ] {
            let archive = format!("Documents/{archive}");
            home.write(&archive, &zip_with_raw_names(&[name, b"plain.txt"]))
                .await;
            let ask = json!({ "uri": home.uri(&archive) });
            let listed = home.call("archive_entries", ask.clone()).await;
            let entry = &listed["data"]["entries"][0];
            assert_eq!(listed["data"]["note"], OLDER_ZIP_NAMES_NOTE, "{archive}");
            let extracted = home.call("extract_archive", ask).await;
            if readable {
                assert_eq!(entry["kind"], "file", "{entry}");
                assert_eq!(extracted["status"], "ok", "{extracted}");
                assert_eq!(extracted["data"]["note"], OLDER_ZIP_NAMES_NOTE);
            } else {
                assert_eq!(entry["safety"]["reason"], OLDER_ZIP_NAMES, "{entry}");
                assert_eq!(extracted["status"], "error", "{extracted}");
                assert_eq!(extracted["message"], OLDER_ZIP_NAMES, "{extracted}");
                let some = home
                    .call(
                        "archive_extract_entries",
                        json!({ "uri": home.uri(&archive), "destination_uri": home.uri("Documents/Some"),
                            "entries": ["/"] }),
                    )
                    .await;
                let some = &some["data"];
                assert_eq!(some["blocked"][0]["reason"], OLDER_ZIP_NAMES, "{some}");
                assert_eq!(some["written"][0]["path"], "plain.txt", "{some}");
            }
        }
        // A `\` in a plain name stays what it was: unsafe.
        home.write("Documents/Bad.zip", &zip_with_raw_names(&[b"a\\b.txt"]))
            .await;
        let ask = json!({ "uri": home.uri("Documents/Bad.zip") });
        let listed = home.call("archive_entries", ask.clone()).await["data"].clone();
        assert_eq!(listed["note"], Value::Null);
        assert_eq!(
            listed["entries"][0]["safety"]["reason"],
            UNSAFE_ARCHIVE_ENTRY_PATH
        );
        let extracted = home.call("extract_archive", ask).await;
        assert_eq!(extracted["message"], UNSAFE_ARCHIVE_ENTRY_PATH);
    }

    /// A ZIP made on a Mac holds "ä" as an "a" and a mark. What comes out of it
    /// has the name a person types, and meets a file of that name.
    #[cfg(unix)]
    #[tokio::test]
    async fn files_from_a_mac_archive_get_whole_letters() {
        let home = home("person:local:mac-zip").await;
        let apart = "Bu\u{308}ro/Ma\u{308}rz.pdf";
        home.write(
            "Documents/Mac.zip",
            &zip_with_raw_names(&[apart.as_bytes()]),
        )
        .await;
        let ask = json!({ "uri": home.uri("Documents/Mac.zip") });
        let extracted = home.call("extract_archive", ask).await;
        assert_eq!(extracted["status"], "ok", "{extracted}");
        assert_eq!(extracted["data"]["note"], Value::Null);
        let names = |folder: &str| -> Vec<String> {
            fs::read_dir(home.path(folder))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        assert_eq!(names("Documents/Mac"), ["Büro"]);
        assert_eq!(names("Documents/Mac/Büro"), ["März.pdf"]);

        // The file is there already, so a selected extraction keeps both.
        let again = home
            .call(
                "archive_extract_entries",
                json!({ "uri": home.uri("Documents/Mac.zip"), "destination_uri": home.uri("Documents/Mac"),
                    "entries": [apart] }),
            )
            .await;
        assert_eq!(again["status"], "ok", "{again}");
        let mut both = names("Documents/Mac/Büro");
        both.sort();
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(both.iter().all(|name| name.starts_with("März")), "{both:?}");
    }
}

#[cfg(test)]
mod r5a_tests {
    use super::*;
    #[cfg(unix)]
    use crate::auth::{principal_object_io, r4_fixture, PrincipalKind};
    use std::collections::HashMap;
    use std::sync::LazyLock;
    use std::sync::Mutex;

    static RUNTIME_JSON_DIR_READS: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    pub(super) fn record_runtime_json_dir_read(data_dir: &Path, uri: &str) {
        RUNTIME_JSON_DIR_READS
            .lock()
            .unwrap()
            .entry(data_dir.to_path_buf())
            .or_default()
            .push(uri.to_string());
    }

    #[cfg(unix)]
    fn runtime_json_dir_reads(data_dir: &Path) -> Vec<String> {
        RUNTIME_JSON_DIR_READS
            .lock()
            .unwrap()
            .get(data_dir)
            .cloned()
            .unwrap_or_default()
    }

    #[cfg(unix)]
    fn home(kind: PrincipalKind) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        r4_fixture::store(dir.path(), kind);
        let root = match kind {
            PrincipalKind::Agent => r4_fixture::AGENT_ROOT,
            PrincipalKind::Human => r4_fixture::HUMAN_ROOT,
        };
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            r4_fixture::principal_id(kind),
            root,
        );
        dir
    }

    #[cfg(unix)]
    /// Writes real data where the id rule for `r4_fixture::ID` points, so an
    /// unresolved-principal fallback would have something to read or overwrite.
    fn seed_id_rule_file(data_dir: &Path, uri: &str, bytes: &[u8]) -> PathBuf {
        let path = rooted_localhost_fs_path(data_dir, uri).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    #[cfg(unix)]
    pub(super) struct IdRuleDecoy<'a> {
        dir: &'a Path,
        path: PathBuf,
        bytes: &'a [u8],
    }

    #[cfg(unix)]
    impl IdRuleDecoy<'_> {
        pub(super) fn untouched(&self) {
            assert_eq!(
                std::fs::read(&self.path).unwrap_or_default(),
                self.bytes,
                "decoy bytes"
            );
            assert!(
                !principal_object_io::reads(self.dir).contains(&self.path),
                "decoy read"
            );
            assert!(
                !principal_object_io::writes(self.dir).contains(&self.path),
                "decoy write"
            );
        }
    }

    #[cfg(unix)]
    pub(super) fn id_rule_decoy<'a>(dir: &'a Path, uri: &str, bytes: &'a [u8]) -> IdRuleDecoy<'a> {
        IdRuleDecoy {
            dir,
            path: seed_id_rule_file(dir, uri, bytes),
            bytes,
        }
    }

    #[cfg(unix)]
    #[test]
    fn list_uses_the_stored_agent_root_end_to_end() {
        let agent = home(PrincipalKind::Agent);
        let result = handle_library_request(
            agent.path(),
            ObjectProviderRequest::List {
                principal_id: r4_fixture::AGENT_ID.into(),
                uri: None,
                from: 0,
                max: None,
                ahead: false,
                rows: false,
            },
        );
        assert!(
            result.as_ref().is_ok_and(
                |value| value["uri"] == r4_fixture::AGENT_ROOT && value["objects"] == json!([])
            ),
            "{result:?}"
        );
        let human = home(PrincipalKind::Human);
        let listed = handle_library_request(
            human.path(),
            ObjectProviderRequest::List {
                principal_id: r4_fixture::ID.into(),
                uri: None,
                from: 0,
                max: None,
                ahead: false,
                rows: false,
            },
        )
        .unwrap();
        assert_eq!(listed["uri"], r4_fixture::HUMAN_ROOT);
        let absent = tempfile::tempdir().unwrap();
        let decoy = id_rule_decoy(
            absent.path(),
            "localhost://Users/b2caa01d2e3d5fb2ec0d1478/Documents/id-rule.txt",
            b"id-rule list",
        );
        let result = handle_library_request(
            absent.path(),
            ObjectProviderRequest::List {
                principal_id: r4_fixture::ID.into(),
                uri: None,
                from: 0,
                max: None,
                ahead: false,
                rows: false,
            },
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[test]
    fn empty_trash_uses_the_stored_agent_root_end_to_end() {
        let agent = home(PrincipalKind::Agent);
        let agent_uri = format!("{}/.Trash/agent.txt", r4_fixture::AGENT_ROOT);
        let agent_path = rooted_localhost_fs_path(agent.path(), &agent_uri).unwrap();
        fs::create_dir_all(agent_path.parent().unwrap()).unwrap();
        fs::write(&agent_path, b"agent trash").unwrap();
        let id_uri = format!("{}/.Trash/id-rule.txt", r4_fixture::USERS_ROOT);
        let id_path = rooted_localhost_fs_path(agent.path(), &id_uri).unwrap();
        fs::create_dir_all(id_path.parent().unwrap()).unwrap();
        fs::write(&id_path, b"id-rule trash").unwrap();
        // The stored Agent root empties its own Trash; the id-rule decoy stays.
        let result = handle_library_request(
            agent.path(),
            ObjectProviderRequest::EmptyTrash {
                principal_id: r4_fixture::AGENT_ID.into(),
                if_revision: None,
                stays: Vec::new(),
            },
        );
        assert!(!agent_path.exists(), "agent Trash was not emptied");
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule trash"
        );
        assert!(
            result
                .as_ref()
                .is_ok_and(|value| value["deleted_count"] == 1),
            "{result:?}"
        );
        let events = read_library_events_with_root(
            agent.path(),
            r4_fixture::AGENT_ID,
            r4_fixture::AGENT_ROOT,
        )
        .unwrap();
        assert_eq!(
            events.last().unwrap().uri,
            format!("{}/.Trash", r4_fixture::AGENT_ROOT)
        );
        let human = home(PrincipalKind::Human);
        let emptied = handle_library_request(
            human.path(),
            ObjectProviderRequest::EmptyTrash {
                principal_id: r4_fixture::ID.into(),
                if_revision: None,
                stays: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(emptied["deleted_count"], 0);
        let absent = tempfile::tempdir().unwrap();
        let decoy = id_rule_decoy(
            absent.path(),
            "localhost://Users/b2caa01d2e3d5fb2ec0d1478/.Trash/id-rule.txt",
            b"id-rule trash",
        );
        let result = handle_library_request(
            absent.path(),
            ObjectProviderRequest::EmptyTrash {
                principal_id: r4_fixture::ID.into(),
                if_revision: None,
                stays: Vec::new(),
            },
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[test]
    fn empty_trash_refuses_a_published_item_and_removes_the_stored_trash_record() {
        let kept_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.Trash/kept.txt";
        let kept_record_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.AppData/LocalHost/.Runtime/Library/Trash/67c813840358c4bc6efeda65bfea75253e63368879b3379ebdcc9d58e619dd5a.json";
        let kept_publish_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.AppData/LocalHost/.Runtime/Library/Published/67c813840358c4bc6efeda65bfea75253e63368879b3379ebdcc9d58e619dd5a.json";
        let agent = home(PrincipalKind::Agent);
        let kept_path = rooted_localhost_fs_path(agent.path(), kept_uri).unwrap();
        fs::create_dir_all(kept_path.parent().unwrap()).unwrap();
        fs::write(&kept_path, b"kept-published").unwrap();
        write_trash_record(
            agent.path(),
            r4_fixture::AGENT_ID,
            &LibraryTrashRecord {
                schema: LIBRARY_TRASH_RECORD_SCHEMA.into(),
                trash_uri: kept_uri.into(),
                original_uri: "localhost://UsersAI/ba287e12925d9408db0f24e3/Documents/kept.txt"
                    .into(),
                original_name: "kept.txt".into(),
                trashed_at: 1,
                left_links: Vec::new(),
                restored_to: None,
                put_there: None,
                stopped_in: BTreeSet::new(),
                folder: None,
            },
        )
        .unwrap();
        let kept_record_path = rooted_localhost_fs_path(agent.path(), kept_record_uri).unwrap();
        assert!(
            kept_record_path.is_file(),
            "trash record was not seeded at the literal path"
        );
        write_runtime_json(
            agent.path(),
            r4_fixture::AGENT_ID,
            kept_publish_uri,
            &json!({
                "schema": "elastos.library.publish/v1",
                "object_uri": kept_uri,
                "cid": "cid-r5b-kept",
                "published_at": 1,
                "receipt": {},
                "availability": {},
            }),
        )
        .unwrap();
        let refused = handle_library_request(
            agent.path(),
            ObjectProviderRequest::EmptyTrash {
                principal_id: r4_fixture::AGENT_ID.into(),
                if_revision: None,
                stays: Vec::new(),
            },
        );
        assert!(
            refused.as_ref().is_err_and(|error| {
                find_library_refusal(error)
                    .is_some_and(|refusal| refusal.code == "published_withdraw_first")
                    && error.to_string()
                        == "This folder has published files. Unpublish them before deleting it."
            }),
            "EmptyTrash must refuse the published Trash item through published_withdraw_first: {refused:?}"
        );
        assert_eq!(
            std::fs::read(&kept_path).unwrap_or_default(),
            b"kept-published"
        );
        assert!(
            kept_record_path.is_file(),
            "refused EmptyTrash removed the trash record"
        );

        let gone_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.Trash/gone.txt";
        let gone_record_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.AppData/LocalHost/.Runtime/Library/Trash/42219106f7950cf45eb9ef46f0c5877ada10af75dafa1aab66abc21bd5ec9456.json";
        let clear = home(PrincipalKind::Agent);
        let gone_path = rooted_localhost_fs_path(clear.path(), gone_uri).unwrap();
        fs::create_dir_all(gone_path.parent().unwrap()).unwrap();
        fs::write(&gone_path, b"gone-trash").unwrap();
        write_trash_record(
            clear.path(),
            r4_fixture::AGENT_ID,
            &LibraryTrashRecord {
                schema: LIBRARY_TRASH_RECORD_SCHEMA.into(),
                trash_uri: gone_uri.into(),
                original_uri: "localhost://UsersAI/ba287e12925d9408db0f24e3/Documents/gone.txt"
                    .into(),
                original_name: "gone.txt".into(),
                trashed_at: 1,
                left_links: Vec::new(),
                restored_to: None,
                put_there: None,
                stopped_in: BTreeSet::new(),
                folder: None,
            },
        )
        .unwrap();
        let gone_record_path = rooted_localhost_fs_path(clear.path(), gone_record_uri).unwrap();
        assert!(
            gone_record_path.is_file(),
            "clear trash record was not seeded at the literal path"
        );
        let emptied = handle_library_request(
            clear.path(),
            ObjectProviderRequest::EmptyTrash {
                principal_id: r4_fixture::AGENT_ID.into(),
                if_revision: None,
                stays: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(emptied["deleted_count"], 1);
        assert!(!gone_path.exists(), "unpublished Trash file stayed");
        assert!(
            !gone_record_path.exists(),
            "stored trash record stayed under the Agent root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn runtime_json_write_uses_the_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let uri = format!("{root}/.AppData/LocalHost/.Runtime/Library/R5a/write.json");
            let result = write_runtime_json(
                dir.path(),
                r4_fixture::principal_id(kind),
                &uri,
                &json!({"site": 3}),
            );
            assert!(result.is_ok(), "{root}: {result:?}");
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            assert!(path.is_file(), "{uri}");
        }
        let absent = tempfile::tempdir().unwrap();
        let uri = format!("{}/R5a/write.json", r4_fixture::HUMAN_ROOT);
        let decoy = id_rule_decoy(absent.path(), &uri, b"id-rule json");
        let result = write_runtime_json(absent.path(), r4_fixture::ID, &uri, &json!({}));
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[test]
    fn runtime_json_read_uses_the_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let uri = format!("{root}/.AppData/LocalHost/.Runtime/Library/R5a/read.json");
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object(
                dir.path(),
                r4_fixture::principal_id(kind),
                root,
                &uri,
                &path,
                br#"{"site":4}"#,
            )
            .unwrap();
            let result: anyhow::Result<Value> =
                read_runtime_json(dir.path(), r4_fixture::principal_id(kind), &uri);
            assert!(
                result.as_ref().is_ok_and(|value| value["site"] == 4),
                "{uri}: {result:?}"
            );
        }
        let absent = tempfile::tempdir().unwrap();
        let uri = format!("{}/R5a/read.json", r4_fixture::HUMAN_ROOT);
        let decoy = id_rule_decoy(absent.path(), &uri, br#"{"site":4}"#);
        let result = read_runtime_json::<Value>(absent.path(), r4_fixture::ID, &uri);
        assert!(
            result.is_err(),
            "read an unstored principal's JSON: {result:?}"
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[derive(Clone)]
    struct WarningWriter(Arc<Mutex<Vec<u8>>>);

    #[cfg(unix)]
    impl std::io::Write for WarningWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    #[test]
    fn publish_records_uses_stored_root_and_skips_unresolved_principals() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let uri = format!("{root}/{LIBRARY_RUNTIME_DIR}/Published/r5a.json");
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let object_uri = format!("{root}/Documents/r5a.txt");
            let record = json!({
                "schema": "elastos.library.publish/v1", "object_uri": object_uri,
                "cid": "cid-r5a", "published_at": 1, "receipt": {},
                "availability": {},
            });
            crate::auth::write_principal_root_object(
                dir.path(),
                r4_fixture::principal_id(kind),
                root,
                &uri,
                &path,
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let records = publish_records(dir.path(), r4_fixture::principal_id(kind));
            assert_eq!(records.len(), 1, "{root}");
            assert_eq!(records[0].object_uri, format!("{root}/Documents/r5a.txt"));
        }
        let absent = tempfile::tempdir().unwrap();
        let dir_uri = format!("{}/{LIBRARY_RUNTIME_DIR}/Published", r4_fixture::HUMAN_ROOT);
        let uri = format!("{dir_uri}/r5a.json");
        let bytes = serde_json::to_vec(&json!({
            "schema": "elastos.library.publish/v1",
            "object_uri": format!("{}/Documents/r5a.txt", r4_fixture::HUMAN_ROOT),
            "cid": "cid-r5a", "published_at": 1,
            "receipt": {}, "availability": {},
        }))
        .unwrap();
        let decoy = id_rule_decoy(absent.path(), &uri, &bytes);
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let writer = WarningWriter(warnings.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber =
            crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        assert!(publish_records(absent.path(), r4_fixture::ID).is_empty());
        // An unresolved principal returns before this directory is read.
        assert!(!runtime_json_dir_reads(absent.path()).contains(&dir_uri));
        let warning = String::from_utf8(warnings.lock().unwrap().clone()).unwrap();
        assert!(
            warning.contains("skipping unresolved publish-record principal")
                && warning.contains("has no stored record"),
            "{warning}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    fn trash(root: &str) -> LibraryTrashRecord {
        LibraryTrashRecord {
            schema: LIBRARY_TRASH_RECORD_SCHEMA.into(),
            trash_uri: format!("{root}/.Trash/t.txt"),
            original_uri: format!("{root}/Documents/t.txt"),
            original_name: "t.txt".into(),
            trashed_at: 1,
            left_links: Vec::new(),
            restored_to: None,
            put_there: None,
            stopped_in: BTreeSet::new(),
            folder: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn trash_record_write_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = trash(root);
            let result = write_trash_record(dir.path(), r4_fixture::principal_id(kind), &record);
            let uri = trash_record_uri(root, &record.trash_uri);
            assert!(
                result.is_ok()
                    && rooted_localhost_fs_path(dir.path(), &uri)
                        .unwrap()
                        .is_file(),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let record = trash(r4_fixture::HUMAN_ROOT);
        let id_uri = trash_record_uri(r4_fixture::HUMAN_ROOT, &record.trash_uri);
        let id_path = seed_id_rule_file(dir.path(), &id_uri, b"id-rule trash record");
        let result = write_trash_record(dir.path(), r4_fixture::ID, &record);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        // The id-rule bytes stay put. The recorder sees an exact-path
        // `fs::read`, `fs::read_to_string`, `fs::read_dir`, `fs::metadata`
        // or `fs::symlink_metadata`, and a principal-object read or write.
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule trash record"
        );
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn trash_record_read_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = trash(root);
            write_trash_record(dir.path(), r4_fixture::principal_id(kind), &record).unwrap();
            let result = read_trash_record(
                dir.path(),
                r4_fixture::principal_id(kind),
                &record.trash_uri,
            );
            assert!(
                result
                    .as_ref()
                    .is_ok_and(|value| value.original_uri == format!("{root}/Documents/t.txt")),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let record = trash(r4_fixture::HUMAN_ROOT);
        let id_uri = trash_record_uri(r4_fixture::HUMAN_ROOT, &record.trash_uri);
        let bytes = serde_json::to_vec(&record).unwrap();
        let id_path = seed_id_rule_file(dir.path(), &id_uri, &bytes);
        let result = read_trash_record(dir.path(), r4_fixture::ID, &record.trash_uri);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&id_path).unwrap_or_default(), bytes);
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn trash_record_remove_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = trash(root);
            write_trash_record(dir.path(), r4_fixture::principal_id(kind), &record).unwrap();
            let uri = trash_record_uri(root, &record.trash_uri);
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            assert!(path.is_file(), "{uri}");
            let result = remove_trash_record(
                dir.path(),
                r4_fixture::principal_id(kind),
                &record.trash_uri,
            );
            assert!(result.is_ok() && !path.exists(), "{uri}: {result:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let record = trash(r4_fixture::HUMAN_ROOT);
        let id_uri = trash_record_uri(r4_fixture::HUMAN_ROOT, &record.trash_uri);
        let id_path = seed_id_rule_file(dir.path(), &id_uri, b"id-rule trash record");
        let result = remove_trash_record(dir.path(), r4_fixture::ID, &record.trash_uri);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule trash record"
        );
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    fn published(root: &str) -> LibraryPublishRecord {
        serde_json::from_value(json!({
            "schema": "elastos.library.publish/v1", "object_uri": format!("{root}/Documents/p.txt"),
            "cid": "cid-r5b", "published_at": 1, "unpublished_at": 2,
            "receipt": {}, "availability": {},
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn publish_record_read_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = published(root);
            let uri = publish_record_uri(root, &record.object_uri);
            write_runtime_json(dir.path(), r4_fixture::principal_id(kind), &uri, &record).unwrap();
            let result = read_publish_record(
                dir.path(),
                r4_fixture::principal_id(kind),
                &record.object_uri,
            );
            assert!(
                result
                    .as_ref()
                    .is_ok_and(|value| value.object_uri == format!("{root}/Documents/p.txt")),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let record = published(r4_fixture::HUMAN_ROOT);
        let id_uri = publish_record_uri(r4_fixture::HUMAN_ROOT, &record.object_uri);
        let bytes = serde_json::to_vec(&record).unwrap();
        let id_path = seed_id_rule_file(dir.path(), &id_uri, &bytes);
        let result = read_publish_record(dir.path(), r4_fixture::ID, &record.object_uri);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&id_path).unwrap_or_default(), bytes);
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn publish_record_write_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = published(root);
            let uri = publish_record_uri(root, &record.object_uri);
            let result = write_publish_record(dir.path(), r4_fixture::principal_id(kind), &record);
            assert!(
                result.is_ok()
                    && rooted_localhost_fs_path(dir.path(), &uri)
                        .unwrap()
                        .is_file(),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let record = published(r4_fixture::HUMAN_ROOT);
        let id_uri = publish_record_uri(r4_fixture::HUMAN_ROOT, &record.object_uri);
        let id_path = seed_id_rule_file(dir.path(), &id_uri, b"id-rule publish record");
        let result = write_publish_record(dir.path(), r4_fixture::ID, &record);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule publish record"
        );
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }
    #[cfg(unix)]
    #[test]
    fn publish_record_write_leaves_an_unstored_principals_index_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let index_path = published_index_path(dir.path());
        fs::create_dir_all(index_path.parent().unwrap()).unwrap();
        // Compact on purpose: a rewrite through to_vec_pretty is not these bytes.
        let before = br#"{"schema":"elastos.library.published-cids/v1","publications":{}}"#;
        fs::write(&index_path, before).unwrap();
        let record = published(r4_fixture::HUMAN_ROOT);
        let result = write_publish_record(dir.path(), r4_fixture::ID, &record);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(
            fs::read(&index_path).unwrap_or_default(),
            before,
            "unstored publish withdrawal changed the shared index"
        );
    }

    #[cfg(unix)]
    #[test]
    fn publish_record_remove_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let record = published(root);
            let uri = publish_record_uri(root, &record.object_uri);
            write_runtime_json(dir.path(), r4_fixture::principal_id(kind), &uri, &record).unwrap();
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            assert!(path.is_file(), "{uri}");
            let result = remove_publish_record(
                dir.path(),
                r4_fixture::principal_id(kind),
                &record.object_uri,
            );
            assert!(result.is_ok() && !path.exists(), "{uri}: {result:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let record = published(r4_fixture::HUMAN_ROOT);
        let id_uri = publish_record_uri(r4_fixture::HUMAN_ROOT, &record.object_uri);
        let id_path = seed_id_rule_file(dir.path(), &id_uri, b"id-rule publish record");
        let result = remove_publish_record(dir.path(), r4_fixture::ID, &record.object_uri);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule publish record"
        );
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    fn event(root: &str) -> LibraryEvent {
        LibraryEvent {
            schema: LIBRARY_EVENT_SCHEMA.into(),
            event_id: "r5b-event".into(),
            op: "write".into(),
            uri: format!("{root}/Documents/e.txt"),
            at: 1,
            details: json!({}),
        }
    }

    #[cfg(unix)]
    #[test]
    fn library_event_filter_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            write_library_events_with_root(
                dir.path(),
                r4_fixture::principal_id(kind),
                root,
                &[event(root)],
            )
            .unwrap();
            let filter = format!("{root}/Documents/e.txt");
            let result = library_events(
                dir.path(),
                r4_fixture::principal_id(kind),
                Some(&filter),
                None,
                None,
            );
            assert!(
                result
                    .as_ref()
                    .is_ok_and(|values| values.len() == 1 && values[0].uri == filter),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let id_uri = library_event_log_uri(r4_fixture::HUMAN_ROOT);
        let bytes = format!(
            "{}\n",
            serde_json::to_string(&event(r4_fixture::HUMAN_ROOT)).unwrap()
        );
        let id_path = seed_id_rule_file(dir.path(), &id_uri, bytes.as_bytes());
        let result = library_events(dir.path(), r4_fixture::ID, None, None, None);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            bytes.as_bytes()
        );
        assert!(!principal_object_io::reads(dir.path()).contains(&id_path));
        assert!(!principal_object_io::writes(dir.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn append_library_event_uses_the_stored_agent_root() {
        let agent = home(PrincipalKind::Agent);
        let doc_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/Documents/e.txt";
        let log_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/.AppData/LocalHost/.Runtime/Library/events.jsonl";
        let result = append_library_event(
            agent.path(),
            r4_fixture::AGENT_ID,
            "note",
            doc_uri,
            json!({ "marker": "r5b-append" }),
        );
        let log_path = rooted_localhost_fs_path(agent.path(), log_uri).unwrap();
        let logged = crate::auth::read_principal_root_object(
            agent.path(),
            r4_fixture::AGENT_ID,
            "localhost://UsersAI/ba287e12925d9408db0f24e3",
            log_uri,
            &log_path,
        );
        let text = logged
            .as_ref()
            .ok()
            .and_then(|bytes| String::from_utf8(bytes.clone()).ok())
            .unwrap_or_default();
        let id_root = rooted_localhost_fs_path(agent.path(), r4_fixture::USERS_ROOT).unwrap();
        assert!(
            result.is_ok() && text.contains(doc_uri) && text.contains("\"op\":\"note\"") && !id_root.exists(),
            "stored Agent append must land in the UsersAI event log and leave the id-rule path absent: result={result:?} id_rule_exists={} log={text}",
            id_root.exists()
        );

        let absent = tempfile::tempdir().unwrap();
        let id_log_uri = "localhost://Users/b2caa01d2e3d5fb2ec0d1478/.AppData/LocalHost/.Runtime/Library/events.jsonl";
        let id_path = seed_id_rule_file(absent.path(), id_log_uri, b"id-rule event log");
        let refused = append_library_event(
            absent.path(),
            r4_fixture::ID,
            "note",
            doc_uri,
            json!({ "marker": "r5b-append" }),
        );
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{refused:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule event log"
        );
        assert!(!principal_object_io::reads(absent.path()).contains(&id_path));
        assert!(!principal_object_io::writes(absent.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn library_object_uses_the_stored_agent_root() {
        let agent = home(PrincipalKind::Agent);
        let dir_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/Documents";
        let child_uri = "localhost://UsersAI/ba287e12925d9408db0f24e3/Documents/child.txt";
        let child_path = rooted_localhost_fs_path(agent.path(), child_uri).unwrap();
        fs::create_dir_all(child_path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            agent.path(),
            r4_fixture::AGENT_ID,
            "localhost://UsersAI/ba287e12925d9408db0f24e3",
            child_uri,
            &child_path,
            b"stored child",
        )
        .unwrap();
        let listed = handle_library_request(
            agent.path(),
            ObjectProviderRequest::List {
                principal_id: r4_fixture::AGENT_ID.into(),
                uri: Some(dir_uri.into()),
                from: 0,
                max: None,
                ahead: false,
                rows: false,
            },
        )
        .unwrap();
        let objects = listed["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 1, "{listed}");
        assert_eq!(objects[0]["uri"], child_uri);
        let stated = handle_library_request(
            agent.path(),
            ObjectProviderRequest::Stat {
                principal_id: r4_fixture::AGENT_ID.into(),
                uri: child_uri.into(),
            },
        );
        assert!(
            stated
                .as_ref()
                .is_ok_and(|value| value["object"]["uri"] == child_uri),
            "library_object must name the stored Agent root: {stated:?}"
        );

        let absent = tempfile::tempdir().unwrap();
        let id_uri = "localhost://Users/b2caa01d2e3d5fb2ec0d1478/Documents/child.txt";
        let id_path = seed_id_rule_file(absent.path(), id_uri, b"id-rule child");
        let refused = handle_library_request(
            absent.path(),
            ObjectProviderRequest::Stat {
                principal_id: r4_fixture::ID.into(),
                uri: id_uri.into(),
            },
        );
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("has no stored record")),
            "{refused:?}"
        );
        assert_eq!(
            std::fs::read(&id_path).unwrap_or_default(),
            b"id-rule child"
        );
        assert!(!principal_object_io::reads(absent.path()).contains(&id_path));
        assert!(!principal_object_io::writes(absent.path()).contains(&id_path));
    }

    #[cfg(unix)]
    #[test]
    fn chat_attach_binding_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let result = LibraryContext::existing(dir.path(), r4_fixture::principal_id(kind))
                .map(|context| chat_attach_binding_uri(&context, "r5b-attach"));
            assert!(
                result.as_ref().is_ok_and(|uri| uri.starts_with(&format!(
                    "{root}/.AppData/LocalHost/.Runtime/Library/ChatAttach/"
                )) && uri.ends_with(".json")),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let decoy = id_rule_decoy(
            dir.path(),
            "localhost://Users/b2caa01d2e3d5fb2ec0d1478/.AppData/LocalHost/.Runtime/Library/ChatAttach/8fef004934571f09cf782aad202bffc7b697cb5556927323270becfd7073c080.json",
            b"id-rule attach",
        );
        let result = LibraryContext::existing(dir.path(), r4_fixture::ID)
            .map(|context| chat_attach_binding_uri(&context, "r5b-attach"));
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[test]
    fn localhost_spaces_pointer_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let result = localhost_space_pointer_object(dir.path(), r4_fixture::principal_id(kind));
            assert!(
                result.as_ref().is_ok_and(|object| object.uri == root),
                "{root}: {result:?}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let decoy = id_rule_decoy(dir.path(), r4_fixture::HUMAN_ROOT, b"id-rule space");
        let result = localhost_space_pointer_object(dir.path(), r4_fixture::ID);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "{result:?}"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    #[test]
    fn library_target_uses_stored_root() {
        for (kind, root) in [
            (PrincipalKind::Agent, r4_fixture::AGENT_ROOT),
            (PrincipalKind::Human, r4_fixture::HUMAN_ROOT),
        ] {
            let dir = home(kind);
            let uri = format!("{root}/Documents/a.txt");
            let result = library_target(dir.path(), r4_fixture::principal_id(kind), &uri);
            assert!(
                result.as_ref().is_ok_and(|target| target.uri == uri),
                "{root}: {}",
                result
                    .as_ref()
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_default()
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let uri = format!("{}/Documents/a.txt", r4_fixture::HUMAN_ROOT);
        let decoy = id_rule_decoy(dir.path(), &uri, b"id-rule target");
        let result = library_target(dir.path(), r4_fixture::ID, &uri);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no stored record")),
            "unstored Library target must refuse"
        );
        decoy.untouched();
    }

    #[cfg(unix)]
    const UNSTORED_INDEX: &[u8] = br#"{"schema":"elastos.library.published-cids/v1","publications":{"k":{"any_peer":true,"cids":["bafy-r5b-unstored"],"principal_id":"person:local:r4"}}}"#;
    #[cfg(unix)]
    const UNSTORED_REFUSAL: &str =
        "principal 'person:local:r4' has no stored record; its root cannot be chosen";

    #[cfg(unix)]
    fn block<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[cfg(unix)]
    /// An unstored principal, with a publish-index entry seeded as literal
    /// bytes. The call must refuse by the resolve's own sentence, those
    /// bytes must stay, and `published_cid_audience` must still report the
    /// seeded audience.
    fn unstored_index_stays(op: &str, run: impl FnOnce(&Path) -> anyhow::Result<()>) {
        let dir = tempfile::tempdir().unwrap();
        let index = published_index_path(dir.path());
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        fs::write(&index, UNSTORED_INDEX).unwrap();
        assert_unstored_audience(dir.path(), op);
        let result = run(dir.path());
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string() == UNSTORED_REFUSAL),
            "{op} must refuse an unstored principal by name: {result:?}"
        );
        assert_eq!(
            fs::read(&index).unwrap_or_default(),
            UNSTORED_INDEX,
            "{op} changed the shared index"
        );
        assert_unstored_audience(dir.path(), op);
    }

    #[cfg(unix)]
    fn assert_unstored_audience(dir: &Path, op: &str) {
        let audience = published_cid_audience(dir, "bafy-r5b-unstored").unwrap();
        assert!(audience.any_peer, "{op}");
        assert_eq!(
            audience.principals,
            BTreeSet::from(["person:local:r4".to_string()]),
            "{op}"
        );
    }

    #[cfg(unix)]
    fn principal() -> String {
        r4_fixture::ID.to_string()
    }

    #[cfg(unix)]
    fn provider_reply(reply: Value) -> anyhow::Result<()> {
        match reply["status"].as_str() {
            Some("ok") => Ok(()),
            _ => Err(anyhow!("{}", reply["message"].as_str().unwrap_or_default())),
        }
    }

    #[cfg(unix)]
    /// The router the gateway calls for Publish, Unpublish and Repair.
    fn unstored_runtime_op(op: &str, dir: &Path, uri: &str) -> anyhow::Result<()> {
        let request = json!({ "op": op, "principal_id": principal(), "uri": uri });
        provider_reply(block(handle_object_provider_runtime_request(
            dir,
            Arc::new(ProviderRegistry::new()),
            &request,
        )))
    }

    #[cfg(unix)]
    /// The in-process object provider with its registry already dropped. It
    /// admits the principal before it needs the registry, so the refusal
    /// names the principal, not "object provider registry unavailable".
    fn unstored_send_raw_op(op: &str, dir: &Path, uri: &str) -> anyhow::Result<()> {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = ObjectProvider::new(dir.to_path_buf(), Arc::downgrade(&registry));
        drop(registry);
        let request = json!({ "op": op, "principal_id": principal(), "uri": uri });
        provider_reply(block(provider.send_raw(&request)).unwrap())
    }

    #[cfg(unix)]
    fn unstored_publish_op(op: &str, dir: &Path) -> anyhow::Result<()> {
        let file = "localhost://Users/b2caa01d2e3d5fb2ec0d1478/Documents/p.txt";
        let trash = "localhost://Users/b2caa01d2e3d5fb2ec0d1478/.Trash/p.txt";
        let parent = "localhost://Users/b2caa01d2e3d5fb2ec0d1478/Pictures";
        match op {
            // Publish, Unpublish and Repair through the runtime router the
            // gateway calls, and through the in-process object provider.
            "publish" | "unpublish" | "repair" => unstored_runtime_op(op, dir, file),
            "send_raw_publish" | "send_raw_unpublish" | "send_raw_repair" => {
                unstored_send_raw_op(op.trim_start_matches("send_raw_"), dir, file)
            }
            "share" => handle_library_request(
                dir,
                ObjectProviderRequest::Share {
                    principal_id: principal(),
                    uri: file.into(),
                    recipients: Vec::new(),
                    policy: None,
                    key_release_policy: None,
                },
            )
            .map(|_| ()),
            "rename" => handle_library_request(
                dir,
                ObjectProviderRequest::Rename {
                    principal_id: principal(),
                    uri: file.into(),
                    name: "q.txt".into(),
                    if_revision: None,
                },
            )
            .map(|_| ()),
            "move" => handle_library_request(
                dir,
                ObjectProviderRequest::Move {
                    principal_id: principal(),
                    uri: file.into(),
                    target_parent_uri: parent.into(),
                    if_revision: None,
                },
            )
            .map(|_| ()),
            "trash" => handle_library_request(
                dir,
                ObjectProviderRequest::Trash {
                    principal_id: principal(),
                    uri: file.into(),
                    if_revision: None,
                },
            )
            .map(|_| ()),
            "restore" => handle_library_request(
                dir,
                ObjectProviderRequest::Restore {
                    principal_id: principal(),
                    uri: trash.into(),
                    target_uri: None,
                    if_revision: None,
                },
            )
            .map(|_| ()),
            "delete_permanently" => handle_library_request(
                dir,
                ObjectProviderRequest::DeletePermanently {
                    principal_id: principal(),
                    uri: trash.into(),
                    if_revision: None,
                },
            )
            .map(|_| ()),
            "empty_trash" => handle_library_request(
                dir,
                ObjectProviderRequest::EmptyTrash {
                    principal_id: principal(),
                    if_revision: None,
                    stays: Vec::new(),
                },
            )
            .map(|_| ()),
            _ => unreachable!("{op}"),
        }
    }

    #[cfg(unix)]
    fn unstored_publish_row(op: &'static str) {
        unstored_index_stays(op, |dir| unstored_publish_op(op, dir));
    }
    #[cfg(unix)]
    #[test]
    fn publish_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("publish");
    }
    #[cfg(unix)]
    #[test]
    fn unpublish_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("unpublish");
    }
    #[cfg(unix)]
    #[test]
    fn repair_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("repair");
    }
    #[cfg(unix)]
    #[test]
    fn share_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("share");
    }
    #[cfg(unix)]
    #[test]
    fn send_raw_publish_of_an_unstored_principal_refuses_before_the_registry() {
        unstored_publish_row("send_raw_publish");
    }
    #[cfg(unix)]
    #[test]
    fn send_raw_unpublish_of_an_unstored_principal_refuses_before_the_registry() {
        unstored_publish_row("send_raw_unpublish");
    }
    #[cfg(unix)]
    #[test]
    fn send_raw_repair_of_an_unstored_principal_refuses_before_the_registry() {
        unstored_publish_row("send_raw_repair");
    }
    #[cfg(unix)]
    #[test]
    fn rename_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("rename");
    }
    #[cfg(unix)]
    #[test]
    fn move_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("move");
    }
    #[cfg(unix)]
    #[test]
    fn trash_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("trash");
    }
    #[cfg(unix)]
    #[test]
    fn restore_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("restore");
    }
    #[cfg(unix)]
    #[test]
    fn delete_permanently_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("delete_permanently");
    }
    #[cfg(unix)]
    #[test]
    fn empty_trash_of_an_unstored_principal_keeps_the_shared_index() {
        unstored_publish_row("empty_trash");
    }

    /// A WebSpace object already named its viewers. Fill must not replace
    /// them, including a folder whose name looks like a text file.
    #[test]
    fn a_webspace_object_keeps_its_own_viewer_fields() {
        let held = tempfile::tempdir().unwrap();
        let mut folder = serde_json::json!({
            "schema": super::LIBRARY_OBJECT_SCHEMA,
            "uri": "localhost://WebSpaces/demo/notes.txt/",
            "kind": "directory",
            "viewers": []
        });
        super::fill_fenced_library_fields(held.path(), &mut folder);
        assert!(folder.get("viewer").is_none(), "{folder}");
        assert_eq!(folder["viewers"], serde_json::json!([]));
        let mut file = serde_json::json!({
            "schema": super::LIBRARY_OBJECT_SCHEMA,
            "uri": "localhost://WebSpaces/demo/notes.txt",
            "kind": "file",
            "viewer": "documents",
            "viewers": [{ "id": "documents", "name": "Documents" }]
        });
        super::fill_fenced_library_fields(held.path(), &mut file);
        assert_eq!(file["viewer"], "documents");
        assert_eq!(file["viewers"][0]["id"], "documents");
    }

    /// The depth rule reads `components.json` before a write. A read that
    /// does not finish refuses the write and names that file.
    #[cfg(unix)]
    #[test]
    fn a_library_write_names_components_json_when_it_cannot_be_read() {
        let held = tempfile::tempdir().unwrap();
        let principal = "person:local:ada";
        let protection = crate::auth::store_test_principal_root_protection(held.path(), principal);
        std::fs::create_dir(held.path().join("components.json")).unwrap();
        let reply = super::test_object_request(
            held.path(),
            &serde_json::json!({
                "op": "mkdir",
                "principal_id": principal,
                "parent_uri": format!("{}/Notes", protection.localhost_root),
                "name": "kept"
            }),
        );
        assert_eq!(reply["status"], "error", "{reply}");
        let message = reply["message"].as_str().unwrap_or("");
        assert!(
            message.contains("components.json"),
            "the unread file was not named: {reply}"
        );
        assert!(!held
            .path()
            .join(protection.localhost_root.trim_start_matches("localhost://"))
            .join("Notes/kept")
            .exists());
    }

    #[cfg(unix)]
    #[test]
    fn library_refuses_agent_signing_custody_paths_including_case_folded() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Agent);
        let principal = crate::auth::r4_fixture::AGENT_ID;
        let root = crate::auth::r4_fixture::AGENT_ROOT;
        let key_uri = format!("{root}/.AppData/ElastOS/Agent/signing-key.json");
        let key_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &key_uri).unwrap();
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, b"sealed-key-sentinel").unwrap();

        for uri in [
            format!("{root}/.AppData/ElastOS/Agent"),
            key_uri.clone(),
            format!("{root}/.appdata/ELASTOS/agent/signing-key.json"),
            format!("{root}/.AppData//ElastOS/Agent/signing-key.json"),
        ] {
            for op in ["stat", "read", "list"] {
                let reply = super::test_object_request(
                    dir.path(),
                    &serde_json::json!({
                        "op": op,
                        "principal_id": principal,
                        "uri": uri,
                    }),
                );
                assert_eq!(reply["status"], "error", "{op} {uri}: {reply}");
                let message = reply["message"].as_str().unwrap_or("");
                if op == "list" {
                    // List keeps the custody reason after its wrapper. On
                    // the parent the message stops at the wrapper and fails.
                    assert_eq!(
                        message,
                        format!("Library list at {uri}: Library cannot use an agent's signing key"),
                        "{op} {uri}: {reply}"
                    );
                } else {
                    assert!(
                        message.contains("Library cannot use an agent's signing key"),
                        "{op} {uri}: {reply}"
                    );
                }
                assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
            }
            let write_reply = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "write",
                    "principal_id": principal,
                    "uri": uri,
                    "data": base64::engine::general_purpose::STANDARD.encode(b"overwrite"),
                }),
            );
            assert_eq!(write_reply["status"], "error", "write {uri}: {write_reply}");
            assert!(
                write_reply["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Library cannot use an agent's signing key"),
                "write {uri}: {write_reply}"
            );
            assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
        }

        // Ordinary valid Library writes and reads under the same agent root still pass.
        let note_uri = format!("{root}/Documents/ordinary note:1.txt");
        let wrote = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": note_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"ordinary note"),
            }),
        );
        assert_eq!(wrote["status"], "ok", "{wrote}");
        let read = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "read",
                "principal_id": principal,
                "uri": note_uri,
            }),
        );
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(read["data"]["data"].as_str().unwrap())
                .unwrap(),
            b"ordinary note"
        );
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
    }

    /// Only signing-key custody refusals append their reason to the Library
    /// list message. Other list refusals keep the existing wrapper and leave
    /// their cause chain in the Runtime log.
    #[cfg(unix)]
    #[test]
    fn library_list_keeps_existing_wrapper_for_non_custody_refusals() {
        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Human);
        let principal = crate::auth::r4_fixture::ID;
        let root = crate::auth::r4_fixture::HUMAN_ROOT;

        for uri in [
            "localhost://Users/other/Documents".to_string(),
            format!("{root}/../escape"),
            format!("{root}/.AppData/Agents/journal"),
            "https://example.com/file".to_string(),
        ] {
            let reply = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "list",
                    "principal_id": principal,
                    "uri": uri,
                }),
            );
            assert_eq!(reply["status"], "error", "{uri}: {reply}");
            let message = reply["message"].as_str().unwrap_or("");
            let expected = format!("Library list at {uri}");
            assert_eq!(message, expected.as_str(), "{uri}: {reply}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn library_refuses_archive_replace_and_mutations_on_agent_signing_custody_ancestors() {
        use base64::Engine as _;
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Agent);
        let principal = crate::auth::r4_fixture::AGENT_ID;
        let root = crate::auth::r4_fixture::AGENT_ROOT;
        let key_uri = format!("{root}/.AppData/ElastOS/Agent/signing-key.json");
        let key_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &key_uri).unwrap();
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, b"sealed-key-sentinel").unwrap();

        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for entry in [
            ".AppData",
            ".appdata",
            ".AppData/ElastOS",
            ".appdata/elastos",
        ] {
            writer.start_file(entry, options).unwrap();
            writer.write_all(b"overwrite").unwrap();
        }
        let zip_bytes = writer.finish().unwrap().into_inner();
        let archive_uri = format!("{root}/Documents/hostile.zip");
        let planted = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": archive_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(&zip_bytes),
            }),
        );
        assert_eq!(planted["status"], "ok", "{planted}");

        for entry in [
            ".AppData",
            ".appdata",
            ".AppData/ElastOS",
            ".appdata/elastos",
        ] {
            let reply = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "archive_extract_entries",
                    "principal_id": principal,
                    "uri": archive_uri,
                    "destination_uri": root,
                    "entries": [entry],
                    "conflict_policy": "replace",
                }),
            );
            assert_eq!(reply["status"], "error", "replace {entry}: {reply}");
            let message = reply["message"].as_str().unwrap_or("");
            assert!(
                message.contains("This folder holds an agent's signing key and cannot be replaced"),
                "replace {entry}: {reply}"
            );
            assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
        }

        let ancestors = [
            format!("{root}/.AppData"),
            format!("{root}/.appdata"),
            format!("{root}/.AppData/ElastOS"),
            format!("{root}/.appdata/elastos"),
        ];
        for uri in &ancestors {
            let wrote = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "write",
                    "principal_id": principal,
                    "uri": uri,
                    "data": base64::engine::general_purpose::STANDARD.encode(b"overwrite"),
                }),
            );
            assert_eq!(wrote["status"], "error", "write {uri}: {wrote}");
            assert!(
                wrote["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("This folder holds an agent's signing key and cannot be overwritten"),
                "write {uri}: {wrote}"
            );

            let renamed = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "rename",
                    "principal_id": principal,
                    "uri": uri,
                    "name": "relocated",
                }),
            );
            assert_eq!(renamed["status"], "error", "rename {uri}: {renamed}");
            assert!(
                renamed["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("This folder holds an agent's signing key and cannot be renamed"),
                "rename {uri}: {renamed}"
            );

            let moved = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "move",
                    "principal_id": principal,
                    "uri": uri,
                    "target_parent_uri": format!("{root}/Documents"),
                }),
            );
            assert_eq!(moved["status"], "error", "move {uri}: {moved}");
            assert!(
                moved["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("This folder holds an agent's signing key and cannot be moved"),
                "move {uri}: {moved}"
            );

            let trashed = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "trash",
                    "principal_id": principal,
                    "uri": uri,
                }),
            );
            assert_eq!(trashed["status"], "error", "trash {uri}: {trashed}");
            assert!(
                trashed["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("cannot be moved to Trash"),
                "trash {uri}: {trashed}"
            );
        }

        // Renaming a sibling onto .AppData/.appdata and restoring from Trash
        // onto an ancestor must also refuse.
        let sibling_uri = format!("{root}/sibling.txt");
        let sibling = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": sibling_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"sibling"),
            }),
        );
        assert_eq!(sibling["status"], "ok", "{sibling}");
        for bad_name in [".AppData", ".appdata"] {
            let renamed = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "rename",
                    "principal_id": principal,
                    "uri": sibling_uri,
                    "name": bad_name,
                }),
            );
            assert_eq!(
                renamed["status"], "error",
                "rename onto {bad_name}: {renamed}"
            );
            assert!(
                renamed["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("This folder holds an agent's signing key and cannot be renamed"),
                "rename onto {bad_name}: {renamed}"
            );
        }

        let trashed_sibling = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "trash",
                "principal_id": principal,
                "uri": sibling_uri,
            }),
        );
        assert_eq!(trashed_sibling["status"], "ok", "{trashed_sibling}");
        let trash_uri = trashed_sibling["data"]["object"]["uri"]
            .as_str()
            .unwrap()
            .to_string();
        for target_uri in &ancestors {
            let restored = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "restore",
                    "principal_id": principal,
                    "uri": trash_uri,
                    "target_uri": target_uri,
                }),
            );
            assert_eq!(
                restored["status"], "error",
                "restore {target_uri}: {restored}"
            );
            assert!(
                restored["message"].as_str().unwrap_or("").contains(
                    "This folder holds an agent's signing key and cannot be a restore target"
                ),
                "restore {target_uri}: {restored}"
            );
        }
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");

        // Ancestors stay listable; listing them must not hide or move the key.
        for uri in [
            root.to_string(),
            format!("{root}/.AppData"),
            format!("{root}/.AppData/ElastOS"),
        ] {
            let listed = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "list",
                    "principal_id": principal,
                    "uri": uri,
                }),
            );
            assert_eq!(listed["status"], "ok", "list {uri}: {listed}");
            let names: Vec<&str> = listed["data"]["objects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|object| object["name"].as_str())
                .collect();
            assert!(
                !names.iter().any(|name| name.eq_ignore_ascii_case("Agent")
                    || name.eq_ignore_ascii_case("signing-key.json")),
                "list {uri} leaked custody names: {listed}"
            );
        }
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");

        // Copy of an ancestor would duplicate the signing key outside custody.
        for uri in [
            format!("{root}/.AppData"),
            format!("{root}/.AppData/ElastOS"),
        ] {
            let copied = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "copy",
                    "principal_id": principal,
                    "uri": uri,
                    "target_parent_uri": format!("{root}/Documents"),
                }),
            );
            assert_eq!(copied["status"], "error", "copy {uri}: {copied}");
            assert!(
                copied["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("This folder holds an agent's signing key and cannot be copied"),
                "copy {uri}: {copied}"
            );
        }
        let copy_into = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": format!("{root}/Documents/hostile.zip"),
                "target_parent_uri": format!("{root}/.AppData"),
            }),
        );
        assert_eq!(copy_into["status"], "ok", "{copy_into}");
        assert!(
            !crate::provider_resource::in_agent_signing_custody(
                copy_into["data"]["object"]["uri"].as_str().unwrap()
            ),
            "{copy_into}"
        );
        let copy_into_custody = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": format!("{root}/Documents/hostile.zip"),
                "target_parent_uri": format!("{root}/.AppData/ElastOS/Agent"),
            }),
        );
        assert_eq!(copy_into_custody["status"], "error", "{copy_into_custody}");
        assert!(
            copy_into_custody["message"]
                .as_str()
                .unwrap_or("")
                .contains("signing key"),
            "{copy_into_custody}"
        );
        let downloaded = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "download",
                "principal_id": principal,
                "uri": format!("{root}/.AppData"),
            }),
        );
        assert_eq!(downloaded["status"], "error", "{downloaded}");
        assert!(
            downloaded["message"]
                .as_str()
                .unwrap_or("")
                .contains("runtime-private Library folders cannot be downloaded"),
            "{downloaded}"
        );
        let trashed_root = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "trash",
                "principal_id": principal,
                "uri": root,
            }),
        );
        assert_eq!(trashed_root["status"], "error", "{trashed_root}");
        assert!(
            trashed_root["message"]
                .as_str()
                .unwrap_or("")
                .contains("This folder holds an agent's signing key and cannot be moved to Trash"),
            "{trashed_root}"
        );
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");

        // A sibling under .AppData/ElastOS that is not the signing-key folder
        // stays a normal Library object: rename and move still succeed.
        let notes_uri = format!("{root}/.AppData/ElastOS/notes/hello.txt");
        let notes = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": notes_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"hello notes"),
            }),
        );
        assert_eq!(notes["status"], "ok", "{notes}");
        let renamed_notes = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "rename",
                "principal_id": principal,
                "uri": notes_uri,
                "name": "hello-renamed.txt",
            }),
        );
        assert_eq!(renamed_notes["status"], "ok", "{renamed_notes}");
        let moved_notes = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": format!("{root}/.AppData/ElastOS/notes/hello-renamed.txt"),
                "target_parent_uri": format!("{root}/Documents"),
            }),
        );
        assert_eq!(moved_notes["status"], "ok", "{moved_notes}");
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
    }

    /// Copying an ordinary document into the agent root lands beside Documents,
    /// outside the signing-key folder. Copying that folder stays refused.
    /// Sibling files in `.AppData` are covered by
    /// `library_ordinary_files_can_land_beside_signing_key_ancestors`.
    /// On the parent, copy into the agent root fails.
    #[cfg(unix)]
    #[test]
    fn library_copy_still_allows_ordinary_files_into_the_agent_root() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Agent);
        let principal = crate::auth::r4_fixture::AGENT_ID;
        let root = crate::auth::r4_fixture::AGENT_ROOT;
        let key_uri = format!("{root}/.AppData/ElastOS/Agent/signing-key.json");
        let key_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &key_uri).unwrap();
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, b"sealed-key-sentinel").unwrap();

        let note_uri = format!("{root}/Documents/ordinary note:1.txt");
        let wrote = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": note_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"ordinary note"),
            }),
        );
        assert_eq!(wrote["status"], "ok", "{wrote}");

        let copied = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": note_uri,
                "target_parent_uri": root,
            }),
        );
        assert_eq!(copied["status"], "ok", "{copied}");
        let copied_uri = copied["data"]["object"]["uri"].as_str().unwrap();
        assert!(
            copied_uri.starts_with(&format!("{root}/")),
            "copy landed outside the agent root: {copied}"
        );
        assert!(
            !crate::provider_resource::in_agent_signing_custody(copied_uri)
                && !crate::provider_resource::is_agent_signing_custody_ancestor(copied_uri),
            "copy landed in signing-key custody: {copied}"
        );
        let read = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "read",
                "principal_id": principal,
                "uri": copied_uri,
            }),
        );
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(read["data"]["data"].as_str().unwrap())
                .unwrap(),
            b"ordinary note"
        );

        let copy_into_custody = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": note_uri,
                "target_parent_uri": format!("{root}/.AppData/ElastOS/Agent"),
            }),
        );
        assert_eq!(
            copy_into_custody["status"], "error",
            "copy into custody: {copy_into_custody}"
        );

        let moved = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": copied_uri,
                "target_parent_uri": format!("{root}/Documents"),
            }),
        );
        assert_eq!(moved["status"], "ok", "{moved}");
        let moved_back = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": moved["data"]["object"]["uri"],
                "target_parent_uri": root,
            }),
        );
        assert_eq!(moved_back["status"], "ok", "{moved_back}");
        let move_onto_appdata = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": format!("{root}/.AppData"),
                "target_parent_uri": format!("{root}/Documents"),
            }),
        );
        assert_eq!(move_onto_appdata["status"], "error", "{move_onto_appdata}");
        assert!(
            move_onto_appdata["message"]
                .as_str()
                .unwrap_or("")
                .contains("This folder holds an agent's signing key and cannot be moved"),
            "{move_onto_appdata}"
        );

        let trashed = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "trash",
                "principal_id": principal,
                "uri": moved_back["data"]["object"]["uri"],
            }),
        );
        assert_eq!(trashed["status"], "ok", "{trashed}");
        let restore_into_root = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "restore",
                "principal_id": principal,
                "uri": trashed["data"]["object"]["uri"],
                "target_uri": format!("{root}/ordinary note restored:1.txt"),
            }),
        );
        assert_eq!(restore_into_root["status"], "ok", "{restore_into_root}");
        let trashed_again = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "trash",
                "principal_id": principal,
                "uri": restore_into_root["data"]["object"]["uri"],
            }),
        );
        assert_eq!(trashed_again["status"], "ok", "{trashed_again}");
        let restore_onto_appdata = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "restore",
                "principal_id": principal,
                "uri": trashed_again["data"]["object"]["uri"],
                "target_uri": format!("{root}/.AppData"),
            }),
        );
        assert_eq!(
            restore_onto_appdata["status"], "error",
            "{restore_onto_appdata}"
        );
        assert!(
            restore_onto_appdata["message"]
                .as_str()
                .unwrap_or("")
                .contains(
                    "This folder holds an agent's signing key and cannot be a restore target"
                ),
            "{restore_onto_appdata}"
        );
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
    }

    #[cfg(unix)]
    #[test]
    fn library_rename_and_move_still_allow_human_appdata_files() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Human);
        let principal = crate::auth::r4_fixture::ID;
        let root = crate::auth::r4_fixture::HUMAN_ROOT;
        let note_uri = format!("{root}/.AppData/ElastOS/notes/human note:1.txt");
        let wrote = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": note_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"human note"),
            }),
        );
        assert_eq!(wrote["status"], "ok", "{wrote}");
        let renamed = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "rename",
                "principal_id": principal,
                "uri": note_uri,
                "name": "human-renamed.txt",
            }),
        );
        assert_eq!(renamed["status"], "ok", "{renamed}");
        let moved = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": format!("{root}/.AppData/ElastOS/notes/human-renamed.txt"),
                "target_parent_uri": format!("{root}/Documents"),
            }),
        );
        assert_eq!(moved["status"], "ok", "{moved}");
        let notes_again = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": format!("{root}/.AppData/ElastOS/notes/keep.txt"),
                "data": base64::engine::general_purpose::STANDARD.encode(b"keep"),
            }),
        );
        assert_eq!(notes_again["status"], "ok", "{notes_again}");
        let copied = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": format!("{root}/Documents/human-renamed.txt"),
                "target_parent_uri": format!("{root}/.AppData/ElastOS/notes"),
            }),
        );
        assert_eq!(copied["status"], "ok", "{copied}");
    }

    /// Ordinary files may land beside the signing-key folder, including in
    /// `.AppData` and `.AppData/ElastOS`. Landing on the custody directory
    /// itself stays refused. On the parent, copy into `.AppData` fails.
    #[cfg(unix)]
    #[test]
    fn library_ordinary_files_can_land_beside_signing_key_ancestors() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Agent);
        let principal = crate::auth::r4_fixture::AGENT_ID;
        let root = crate::auth::r4_fixture::AGENT_ROOT;
        let key_uri = format!("{root}/.AppData/ElastOS/Agent/signing-key.json");
        let key_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &key_uri).unwrap();
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, b"sealed-key-sentinel").unwrap();

        let note_uri = format!("{root}/Documents/ordinary sibling:1.txt");
        let wrote = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": note_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(b"ordinary sibling"),
            }),
        );
        assert_eq!(wrote["status"], "ok", "{wrote}");

        for parent in [
            format!("{root}/.AppData"),
            format!("{root}/.appdata"),
            format!("{root}/.AppData/ElastOS"),
            format!("{root}/.appdata/ELASTOS"),
        ] {
            let copied = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "copy",
                    "principal_id": principal,
                    "uri": note_uri,
                    "target_parent_uri": parent,
                }),
            );
            assert_eq!(copied["status"], "ok", "copy into {parent}: {copied}");
            let copied_uri = copied["data"]["object"]["uri"].as_str().unwrap();
            assert!(
                !crate::provider_resource::in_agent_signing_custody(copied_uri),
                "copy landed in signing-key custody: {copied}"
            );
            let read = super::test_object_request(
                dir.path(),
                &serde_json::json!({
                    "op": "read",
                    "principal_id": principal,
                    "uri": copied_uri,
                }),
            );
            assert_eq!(read["status"], "ok", "{read}");
            assert_eq!(
                base64::engine::general_purpose::STANDARD
                    .decode(read["data"]["data"].as_str().unwrap())
                    .unwrap(),
                b"ordinary sibling"
            );
        }

        let moved = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": note_uri,
                "target_parent_uri": format!("{root}/.AppData"),
            }),
        );
        assert_eq!(moved["status"], "ok", "{moved}");
        let moved_uri = moved["data"]["object"]["uri"].as_str().unwrap().to_string();

        let moved_elastos = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "move",
                "principal_id": principal,
                "uri": moved_uri,
                "target_parent_uri": format!("{root}/.AppData/ElastOS"),
            }),
        );
        assert_eq!(moved_elastos["status"], "ok", "{moved_elastos}");

        let restore_src = format!("{root}/Documents/ordinary restore:1.txt");
        let wrote_restore = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": restore_src,
                "data": base64::engine::general_purpose::STANDARD.encode(b"ordinary restore"),
            }),
        );
        assert_eq!(wrote_restore["status"], "ok", "{wrote_restore}");
        let trashed = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "trash",
                "principal_id": principal,
                "uri": restore_src,
            }),
        );
        assert_eq!(trashed["status"], "ok", "{trashed}");
        let restored = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "restore",
                "principal_id": principal,
                "uri": trashed["data"]["object"]["uri"],
                "target_uri": format!("{root}/.AppData/ordinary restore:1.txt"),
            }),
        );
        assert_eq!(restored["status"], "ok", "{restored}");

        let custody_src = format!("{root}/Documents/ordinary custody:1.txt");
        let wrote_custody = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": custody_src,
                "data": base64::engine::general_purpose::STANDARD.encode(b"ordinary custody"),
            }),
        );
        assert_eq!(wrote_custody["status"], "ok", "{wrote_custody}");
        let into_custody = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "copy",
                "principal_id": principal,
                "uri": custody_src,
                "target_parent_uri": format!("{root}/.AppData/ElastOS/Agent"),
            }),
        );
        assert_eq!(into_custody["status"], "error", "{into_custody}");
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
    }

    /// Skip and KeepBoth leave an existing ancestor folder in place. Replace
    /// of that folder stays refused. On the parent, Skip fails before the
    /// conflict policy runs.
    #[cfg(unix)]
    #[test]
    fn library_archive_skip_and_keep_both_preserve_signing_key_ancestors() {
        use base64::Engine as _;
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        crate::auth::r4_fixture::store(dir.path(), crate::auth::PrincipalKind::Agent);
        let principal = crate::auth::r4_fixture::AGENT_ID;
        let root = crate::auth::r4_fixture::AGENT_ROOT;
        let key_uri = format!("{root}/.AppData/ElastOS/Agent/signing-key.json");
        let key_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &key_uri).unwrap();
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, b"sealed-key-sentinel").unwrap();
        let appdata_path = elastos_common::localhost::rooted_localhost_fs_path(
            dir.path(),
            &format!("{root}/.AppData"),
        )
        .unwrap();
        assert!(appdata_path.is_dir(), "fixture .AppData must stay a folder");

        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file(".AppData", options).unwrap();
        writer.write_all(b"overwrite").unwrap();
        writer
            .start_file(".AppData/ordinary archive sibling:1.txt", options)
            .unwrap();
        writer.write_all(b"archive sibling").unwrap();
        let zip_bytes = writer.finish().unwrap().into_inner();
        let archive_uri = format!("{root}/Documents/ancestor-conflict.zip");
        let planted = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "write",
                "principal_id": principal,
                "uri": archive_uri,
                "data": base64::engine::general_purpose::STANDARD.encode(&zip_bytes),
            }),
        );
        assert_eq!(planted["status"], "ok", "{planted}");

        let skipped = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "archive_extract_entries",
                "principal_id": principal,
                "uri": archive_uri,
                "destination_uri": root,
                "entries": [".AppData"],
                "conflict_policy": "skip",
            }),
        );
        assert_eq!(skipped["status"], "ok", "{skipped}");
        assert!(
            skipped["data"]["skipped"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "skip must record the ancestor conflict: {skipped}"
        );
        assert!(appdata_path.is_dir(), "skip replaced .AppData: {skipped}");
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");

        let kept = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "archive_extract_entries",
                "principal_id": principal,
                "uri": archive_uri,
                "destination_uri": root,
                "entries": [".AppData"],
                "conflict_policy": "keep_both",
            }),
        );
        assert_eq!(kept["status"], "ok", "{kept}");
        assert!(
            kept["data"]["written"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "keep_both must write a sibling of the ancestor: {kept}"
        );
        assert!(appdata_path.is_dir(), "keep_both replaced .AppData: {kept}");
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");

        let replaced = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "archive_extract_entries",
                "principal_id": principal,
                "uri": archive_uri,
                "destination_uri": root,
                "entries": [".AppData"],
                "conflict_policy": "replace",
            }),
        );
        assert_eq!(replaced["status"], "error", "{replaced}");
        assert!(
            replaced["message"]
                .as_str()
                .unwrap_or("")
                .contains("This folder holds an agent's signing key and cannot be replaced"),
            "{replaced}"
        );

        let sibling = super::test_object_request(
            dir.path(),
            &serde_json::json!({
                "op": "archive_extract_entries",
                "principal_id": principal,
                "uri": archive_uri,
                "destination_uri": root,
                "entries": [".AppData/ordinary archive sibling:1.txt"],
                "conflict_policy": "skip",
            }),
        );
        assert_eq!(sibling["status"], "ok", "{sibling}");
        let sibling_path = elastos_common::localhost::rooted_localhost_fs_path(
            dir.path(),
            &format!("{root}/.AppData/ordinary archive sibling:1.txt"),
        )
        .unwrap();
        assert_eq!(std::fs::read(&sibling_path).unwrap(), b"archive sibling");
        assert_eq!(std::fs::read(&key_path).unwrap(), b"sealed-key-sentinel");
    }

    /// A ZIP of small stored files, one of them changed by `change`, in the
    /// person's Documents, and the answer to extracting all of it there.
    #[cfg(unix)]
    fn extract_changed_zip(
        names: &[&str],
        change: impl Fn(&mut Vec<u8>),
    ) -> (Value, Vec<String>, Vec<Value>) {
        use base64::Engine as _;
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let principal = "person:local:library-chosen-zip";
        crate::auth::store_test_human_principal(dir.path(), principal);
        let root =
            crate::auth::store_test_principal_root_protection(dir.path(), principal).localhost_root;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for name in names {
            writer.start_file(*name, options).unwrap();
            writer
                .write_all(format!("body of {name}").as_bytes())
                .unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        change(&mut bytes);
        let request = |mut body: Value| {
            body["principal_id"] = json!(principal);
            super::test_object_request(dir.path(), &body)
        };
        let uri = format!("{root}/Documents/Photos.zip");
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let planted = request(json!({ "op": "write", "uri": uri, "data": encoded }));
        assert_eq!(planted["status"], "ok", "{planted}");
        let place = format!("{root}/Documents");
        let reply = request(json!({ "op": "archive_extract_entries", "uri": uri,
            "destination_uri": place, "entries": ["/"] }));
        let listed = request(json!({ "op": "list", "uri": place }));
        let mut there: Vec<String> = listed["data"]["objects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|object| object["name"].as_str().unwrap().to_string())
            .filter(|name| name != "Photos.zip")
            .collect();
        there.sort();
        let events = request(json!({ "op": "events", "uri": place }));
        let events = events["data"]["events"].as_array().unwrap().clone();
        (reply, there, events)
    }

    /// The offset of the record of `name` that begins with `signature`; the
    /// name lies `name_at` bytes after it.
    #[cfg(unix)]
    fn zip_record(bytes: &[u8], signature: &[u8; 4], name_at: usize, name: &str) -> usize {
        (0..bytes.len() - name_at - name.len())
            .find(|&at| {
                bytes[at..].starts_with(signature)
                    && bytes[at + name_at..].starts_with(name.as_bytes())
            })
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_zip_with_a_file_that_is_too_large_is_refused_before_anything_is_written() {
        let (reply, there, _) = extract_changed_zip(&["one.jpg", "two.jpg", "film.mov"], |bytes| {
            // The directory at the end says how large the film would be.
            let at = zip_record(bytes, b"PK\x01\x02", 46, "film.mov");
            bytes[at + 24..at + 28].copy_from_slice(&(150 * 1024 * 1024u32).to_le_bytes());
        });
        assert_eq!(reply["status"], "error", "{reply}");
        assert_eq!(
            reply["message"],
            "film.mov in Photos.zip would be more than 100 MiB once extracted; Library extracts \
             files of up to 100 MiB from an archive.",
        );
        assert_eq!(there, Vec::<String>::new(), "{reply}");
    }

    #[cfg(unix)]
    #[test]
    fn a_zip_that_stops_on_the_way_says_how_many_files_are_where() {
        let (reply, there, events) =
            extract_changed_zip(&["one.jpg", "two.jpg", "three.jpg"], |bytes| {
                let at = zip_record(bytes, b"PK\x03\x04", 30, "three.jpg");
                bytes[at + 30 + "three.jpg".len()] ^= 1;
            });
        assert_eq!(reply["status"], "error", "{reply}");
        let message = reply["message"].as_str().unwrap();
        assert!(message.starts_with("Extraction stopped: "), "{message}");
        assert!(
            message.ends_with(". Files extracted before this: 2, in Documents."),
            "{message}"
        );
        assert_eq!(there, ["one.jpg", "two.jpg"], "{reply}");
        // An open Library window reads the folder again.
        let last = events.last().unwrap();
        assert_eq!(last["op"], "archive_extract_entries", "{last}");
        assert_eq!(last["details"]["receipt"]["status"], "stopped", "{last}");
    }

    #[test]
    fn unsupported_object_storage_preserves_runtime_and_spaces_refusals() {
        let home = tempfile::tempdir().unwrap();
        for (op, message) in [
            (
                "publish",
                "library content operation requires Runtime content coordinator",
            ),
            ("sync", "library sync is only supported for Spaces objects"),
            ("stat", "Object storage is unavailable on this platform"),
        ] {
            let request = json!({
                "op": op, "principal_id": "alice",
                "uri": "localhost://Users/alice/Documents/file.txt"
            });
            let expected = json!({"status":"error", "code":"library_error", "message":message});
            assert_eq!(unsupported_object_request(&request), expected, "{op}");
            if !cfg!(unix) || op != "stat" {
                assert_eq!(
                    handle_object_provider_raw_request(home.path(), &request),
                    expected
                );
                assert_eq!(
                    handle_owned_object_provider_request(home.path(), request),
                    expected
                );
            }
        }
        assert!(home.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn unsupported_object_storage_refuses_malformed_publish_before_routing() {
        let missing_uri = json!({"op":"publish", "principal_id":"alice"});
        assert_eq!(
            unsupported_object_request(&missing_uri),
            json!({"status":"error", "code":"invalid_request", "message":"Invalid object request"})
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn object_provider_routes_publish_progress_and_sync_the_same_on_every_entry() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let progress = json!({
            "op": "publish_progress",
            "principal_id": "person:local:route",
            "uri": "localhost://Users/route/Documents/a.txt"
        });
        let sync = json!({
            "op": "sync",
            "principal_id": "person:local:route",
            "uri": "localhost://Users/route/Documents/a.txt"
        });
        let progress_req = ObjectProviderRequest::deserialize(&progress).unwrap();
        let sync_req = ObjectProviderRequest::deserialize(&sync).unwrap();
        assert_eq!(progress_req.route(), ObjectOpRoute::Coordinator);
        assert_eq!(sync_req.route(), ObjectOpRoute::SpacesOnly);

        let line_progress = object_line(temp.path(), &progress.to_string())
            .err()
            .expect("object_line refuses PublishProgress");
        assert!(
            line_progress
                .to_string()
                .contains("Runtime content coordinator"),
            "{line_progress}"
        );
        let line_sync = object_line(temp.path(), &sync.to_string())
            .err()
            .expect("object_line refuses Sync");
        assert!(
            line_sync
                .to_string()
                .contains("library sync is only supported for Spaces objects"),
            "{line_sync}"
        );

        let raw_progress = handle_admitted_object_request(temp.path(), progress.clone());
        assert_eq!(raw_progress["status"], "error", "{raw_progress}");
        assert!(
            raw_progress["message"]
                .as_str()
                .unwrap_or("")
                .contains("Runtime content coordinator"),
            "{raw_progress}"
        );
        let raw_sync = handle_admitted_object_request(temp.path(), sync.clone());
        assert_eq!(raw_sync["status"], "error", "{raw_sync}");
        assert!(
            raw_sync["message"]
                .as_str()
                .unwrap_or("")
                .contains("library sync is only supported for Spaces objects"),
            "{raw_sync}"
        );

        let provider = ObjectProvider::new(temp.path().to_path_buf(), Arc::downgrade(&registry));
        let send_sync = provider.send_raw(&sync).await.unwrap();
        assert_eq!(send_sync["status"], "error", "{send_sync}");
        assert!(
            send_sync["message"]
                .as_str()
                .unwrap_or("")
                .contains("library sync is only supported for Spaces objects"),
            "{send_sync}"
        );
        let send_progress = provider.send_raw(&progress).await.unwrap();
        assert_ne!(
            send_progress["message"].as_str().unwrap_or(""),
            "library content operation requires Runtime content coordinator",
            "send_raw must not drop PublishProgress onto the helper path: {send_progress}"
        );

        let runtime_sync =
            handle_object_provider_runtime_request(temp.path(), registry.clone(), &sync).await;
        assert_eq!(runtime_sync["status"], "error", "{runtime_sync}");
        assert!(
            runtime_sync["message"]
                .as_str()
                .unwrap_or("")
                .contains("library sync is only supported for Spaces objects"),
            "{runtime_sync}"
        );
        let runtime_progress =
            handle_object_provider_runtime_request(temp.path(), registry, &progress).await;
        assert_ne!(
            runtime_progress["message"].as_str().unwrap_or(""),
            "library content operation requires Runtime content coordinator",
            "runtime request must keep PublishProgress on the coordinator: {runtime_progress}"
        );
    }

    /// A Mac writes "ä" as an "a" and a mark. Parent folders of a Space extract
    /// must use the composed spelling that the file write later looks for.
    #[test]
    fn webspace_archive_parents_use_composed_letter_forms() {
        let decomposed = "a\u{0308}";
        let parents = webspace_archive_parent_uris(
            "localhost://WebSpaces/Drive",
            &format!("{decomposed}/sea.jpg"),
        )
        .unwrap();
        assert_eq!(
            parents,
            ["localhost://WebSpaces/Drive/\u{00e4}"],
            "{parents:?}"
        );
    }
}

/// Windows refuses the published index (the published-index writer is
/// Unix-only in P2-11 step 6): the write fails and leaves the data folder empty.
#[cfg(all(test, not(unix)))]
mod windows_published_index_refusal {
    #[test]
    fn published_index_write_refuses_on_windows() {
        let temp = tempfile::tempdir().unwrap();
        let error = super::update_published_index(temp.path(), |_| {}).unwrap_err();
        assert!(
            format!("{error:#}").to_lowercase().contains("unsupported"),
            "{error:#}"
        );
        assert!(std::fs::read_dir(temp.path()).unwrap().next().is_none());
    }
}

#[cfg(all(test, unix))]
pub(crate) mod context_tests;

#[cfg(all(test, unix))]
mod file_rights_tests;
#[cfg(all(test, unix))]
mod two_windows_tests;

#[cfg(test)]
#[test]
fn method_examples_object_requests() {
    use crate::api::method_examples::check;
    let parse = |op: &str, mut body: Value| {
        body["op"] = json!(op);
        body["principal_id"] = json!("fixture");
        serde_json::from_value::<ObjectProviderRequest>(body).is_ok()
    };
    for op in [
        "roots",
        "list",
        "stat",
        "read",
        "download",
        "write",
        "mkdir",
        "rename",
        "move",
        "copy",
        "trash",
        "restore",
        "delete_permanently",
        "empty_trash",
        "status",
        "events",
        "publish",
        "unpublish",
        "repair",
        "list_runtime_custody",
        "buy",
        "open_viewer",
        "read_viewer",
        "close_viewer",
    ] {
        check("object-provider", op, |v| parse(op, v));
    }
    for (id, op) in [
        ("library.roots", "roots"),
        ("library.stat", "stat"),
        ("content.protect_and_list", "publish"),
    ] {
        check("creator", id, |v| parse(op, v));
    }
    for app in ["elacity-reader", "elacity-player"] {
        for op in ["open", "read", "close"] {
            check(app, &format!("viewer.{op}"), |v| {
                parse(&format!("{op}_viewer"), v)
            });
        }
    }
    for (id, op) in [
        ("content.list", "list_runtime_custody"),
        ("content.import", "import_runtime_custody"),
        ("content.buy", "buy"),
    ] {
        check("marketplace/sealed", id, |v| parse(op, v));
    }
}
