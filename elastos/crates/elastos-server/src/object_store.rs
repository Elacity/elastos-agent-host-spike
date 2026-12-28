//! Object bytes and the existing envelope codec. Callers own authority, key
//! acquisition, protection activation, parent policy and the mutation lock.
use crate::auth::{self, PrincipalRootObjectExpectation, PrincipalRootObjectFileClass};
use anyhow::{anyhow, Context};
use elastos_common::held_path::{FileMark, HeldName};
use elastos_common::localhost::rooted_localhost_fs_path;
use rand::RngCore;
use std::{fs::File, io::Read, path::Path};

/// Library receives an admitted identity and a byte adapter. The existing
/// adapter retains current protection, key selection and mutation locking.
pub(crate) struct LibraryContext<'a> {
    pub authority: crate::object_authority::ObjectAuthorityV1,
    pub store: &'a dyn LibraryObjectStore,
}

/// Runs when the bytes of a new file are saved and before the file has its name.
/// It gets the mark of that file. When it fails, there is no new file.
pub(crate) type BeforeItsName<'a> = &'a dyn Fn(FileMark) -> anyhow::Result<()>;

/// Saves one more object, as part of the same step of the store.
pub(crate) type SaveNote<'a> = &'a dyn Fn(&str, &Path, &[u8]) -> anyhow::Result<()>;

/// The same with a way to save a note about the new file.
pub(crate) type NoteOfNew<'a> = &'a dyn Fn(FileMark, SaveNote<'_>) -> anyhow::Result<()>;

/// `Send + Sync` so an admitted context can be held across a coordinator's
/// awaits (publish, unpublish, repair, Chat attach).
pub(crate) trait LibraryObjectStore: Send + Sync {
    fn metadata_only(&self, _: &crate::object_authority::ObjectAuthorityV1) -> bool {
        false
    }
    fn guard_target(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()>;
    /// Runs before a Library operation changes any file, folder or record.
    fn guard_mutation(
        &self,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()>;
    fn read_file(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>>;
    fn read(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>>;
    /// Replaces what is there, or saves only a `new` file.
    fn write(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        new: Option<NoteOfNew<'_>>,
    ) -> anyhow::Result<()>;
    /// The root's protection key id, or none when the root is unprotected.
    fn protection_key_id(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<Option<String>>;
    /// The most a read of this object can return, from its head and tail,
    /// never its body. `data_key_id` is the root's protection key, if any.
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        data_key_id: Option<&str>,
    ) -> anyhow::Result<u64>;
}

impl LibraryContext<'_> {
    // The legacy adapter reauthorizes each content operation under its existing
    // lock. This metadata assertion carries identity only; it grants no plaintext
    // or protected content capability. Supplied stores use explicit content access.
    pub(crate) fn existing(data_dir: &Path, principal_id: &str) -> anyhow::Result<Self> {
        let root = auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?;
        let authority =
            crate::object_authority::ObjectAuthorityV1::from_request(&serde_json::json!({
                "principal_id": principal_id,
                "_runtime_object_authority": {
                    "schema": "elastos.object-authority/v1", "version": 1,
                    "principal_id": principal_id, "root": root.localhost_root(),
                    "access": { "mode": "metadata" }
                }
            }))?;
        Ok(Self {
            authority,
            store: &ExistingLibraryStore,
        })
    }

    pub(crate) fn root(&self) -> &str {
        self.authority.root()
    }
    pub(crate) fn principal_id(&self) -> &str {
        self.authority.principal_id()
    }
    pub(crate) fn guard_mutation(&self) -> anyhow::Result<()> {
        self.store.guard_mutation(&self.authority)
    }
    pub(crate) fn read(&self, data_dir: &Path, uri: &str, path: &Path) -> anyhow::Result<Vec<u8>> {
        self.store.read(data_dir, &self.authority, uri, path)
    }
    pub(crate) fn write(
        &self,
        data_dir: &Path,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        create_only: bool,
    ) -> anyhow::Result<()> {
        let new: Option<NoteOfNew<'_>> = match create_only {
            true => Some(&|_, _| Ok(())),
            false => None,
        };
        self.store
            .write(data_dir, &self.authority, uri, path, bytes, new)
    }
    /// A new file, with a `note` that is saved before the file has its name.
    pub(crate) fn create_noted(
        &self,
        data_dir: &Path,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        note: NoteOfNew<'_>,
    ) -> anyhow::Result<()> {
        self.store
            .write(data_dir, &self.authority, uri, path, bytes, Some(note))
    }
    pub(crate) fn protection_key_id(&self, data_dir: &Path) -> anyhow::Result<Option<String>> {
        self.store.protection_key_id(data_dir, &self.authority)
    }
    pub(crate) fn content_bound(
        &self,
        data_dir: &Path,
        uri: &str,
        path: &Path,
        data_key_id: Option<&str>,
    ) -> anyhow::Result<u64> {
        self.store
            .content_bound(data_dir, &self.authority, uri, path, data_key_id)
    }
}

struct ExistingLibraryStore;

impl LibraryObjectStore for ExistingLibraryStore {
    fn guard_target(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()> {
        crate::auth_state_files::refuse_object_helper_recovery_key_create(
            data_dir,
            authority.principal_id(),
            authority.root(),
        )
    }
    // Each content write reauthorizes under the existing lock; nothing extra
    // is checked before a mutation, so behaviour is unchanged.
    fn guard_mutation(
        &self,
        _authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    fn read_file(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        match self.read(data_dir, authority, uri, path) {
            Err(err)
                if err.chain().any(|cause| {
                    cause
                        .to_string()
                        .contains(auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED)
                }) =>
            {
                auth::protect_legacy_plaintext_principal_root_object(
                    data_dir,
                    authority.principal_id(),
                    authority.root(),
                    uri,
                    path,
                )
            }
            result => result,
        }
    }
    fn read(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        auth::read_principal_root_object(
            data_dir,
            authority.principal_id(),
            authority.root(),
            uri,
            path,
        )
    }
    fn write(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        new: Option<NoteOfNew<'_>>,
    ) -> anyhow::Result<()> {
        let (person, root) = (authority.principal_id(), authority.root());
        match new {
            Some(note) => {
                auth::create_principal_root_object(data_dir, person, root, uri, path, bytes, note)
            }
            None => auth::write_principal_root_object(data_dir, person, root, uri, path, bytes),
        }
    }
    fn protection_key_id(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<Option<String>> {
        Ok(auth::load_principal_root_protection(
            data_dir,
            authority.principal_id(),
            authority.root(),
        )?
        .map(|protection| protection.data_key_id))
    }
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        data_key_id: Option<&str>,
    ) -> anyhow::Result<u64> {
        auth::principal_root_object_content_bound(
            data_dir,
            authority.principal_id(),
            authority.root(),
            uri,
            path,
            data_key_id,
        )
    }
}

/// Runtime binds a per-request key. This store only reads object files.
pub(crate) struct EnvelopeLibraryStore;

const ENVELOPE_STORE: EnvelopeLibraryStore = EnvelopeLibraryStore;

pub(crate) const PROTECTED_STORE_UNAVAILABLE: &str = crate::object_authority::KEY_REQUIRED;

const STORED_UNPROTECTED_FOUND_PROTECTED: &str =
    "stored-unprotected authority found protected object content";

impl EnvelopeLibraryStore {
    fn admit_content<'a>(
        &self,
        authority: &'a crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<Option<&'a [u8; 32]>> {
        use crate::object_authority::ContentProtection;
        Ok(match authority.bound_content()? {
            ContentProtection::Protected { data_key } => Some(data_key),
            ContentProtection::StoredUnprotected => None,
        })
    }

    fn expected<'a>(
        authority: &'a crate::object_authority::ObjectAuthorityV1,
        uri: &'a str,
    ) -> PrincipalRootObjectExpectation<'a> {
        PrincipalRootObjectExpectation {
            principal_id: authority.principal_id(),
            localhost_root: authority.root(),
            object_uri: uri,
            data_key_id: authority.data_key_id(),
        }
    }
}

impl LibraryObjectStore for EnvelopeLibraryStore {
    fn metadata_only(&self, authority: &crate::object_authority::ObjectAuthorityV1) -> bool {
        authority.access_kind() == crate::object_authority::AuthorityAccess::Metadata
    }
    fn guard_target(
        &self,
        _data_dir: &Path,
        _authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    /// Refuse before any file changes, including folder moves.
    fn guard_mutation(
        &self,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<()> {
        self.admit_content(authority).map(|_| ())
    }

    fn read_file(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        let Some(key) = self.admit_content(authority)? else {
            return self.read(data_dir, authority, uri, path);
        };
        let store = ObjectStore {
            data_dir,
            path,
            expected: Self::expected(authority, uri),
        };
        if let Some(opened) = store.probe_protected(u64::MAX)? {
            return opened.read(key).map(|plain| plain.to_vec());
        }
        // Recheck the complete bounded file before replacing it. A changed
        // or damaged envelope must never become the body of a new envelope.
        let bytes = store.legacy_plaintext()?;
        store.check_legacy_plaintext(&bytes)?;
        store.prepare_write(Some(key), &bytes)?.replace()?;
        Ok(bytes)
    }

    fn read(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        let key = self.admit_content(authority)?;
        let store = ObjectStore {
            data_dir,
            path,
            expected: Self::expected(authority, uri),
        };
        if let Some(key) = key {
            return store
                .open_protected()?
                .read(key)
                .map(|plain| plain.to_vec());
        }
        let bytes = store.read_plaintext()?;
        match auth::classify_principal_root_object_bytes(&bytes, &store.expected) {
            auth::PrincipalRootObjectClass::Plaintext => Ok(bytes),
            auth::PrincipalRootObjectClass::Envelope => {
                Err(anyhow!(STORED_UNPROTECTED_FOUND_PROTECTED))
            }
            auth::PrincipalRootObjectClass::Damaged(damage) => Err(store.damaged(damage)),
        }
    }

    fn write(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        new: Option<NoteOfNew<'_>>,
    ) -> anyhow::Result<()> {
        let key = self.admit_content(authority)?;
        let store = ObjectStore {
            data_dir,
            path,
            expected: Self::expected(authority, uri),
        };
        let write = store.prepare_write(key, bytes)?;
        match new {
            Some(note) => write.create(&|mark| {
                note(mark, &|uri, path, bytes| {
                    self.write(data_dir, authority, uri, path, bytes, None)
                })
            }),
            None => write.replace(),
        }
    }

    fn protection_key_id(
        &self,
        _data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<Option<String>> {
        Ok(authority.data_key_id().map(str::to_owned))
    }

    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        data_key_id: Option<&str>,
    ) -> anyhow::Result<u64> {
        self.admit_content(authority)?;
        if data_key_id != authority.data_key_id() {
            anyhow::bail!(PROTECTED_STORE_UNAVAILABLE);
        }
        ObjectStore {
            data_dir,
            path,
            expected: Self::expected(authority, uri),
        }
        .content_bound()
    }
}

impl LibraryContext<'_> {
    pub(crate) fn from_envelope(
        request: &serde_json::Value,
    ) -> anyhow::Result<LibraryContext<'static>> {
        Ok(LibraryContext {
            authority: crate::object_authority::ObjectAuthorityV1::from_request(request)?,
            store: &ENVELOPE_STORE,
        })
    }
}

pub(crate) struct ObjectStore<'a> {
    pub data_dir: &'a Path,
    pub expected: PrincipalRootObjectExpectation<'a>,
    pub path: &'a Path,
}

#[derive(Debug)]
pub(crate) struct ProtectedObjectTooLarge;

impl std::fmt::Display for ProtectedObjectTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("protected object exceeds size limit")
    }
}

impl std::error::Error for ProtectedObjectTooLarge {}

/// Resolve current ownership and protection under the mutation lock, then bound
/// the opened envelope before key acquisition and decryption.
pub(crate) fn read_protected_principal_root_object_bounded(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    max_envelope_bytes: u64,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(test)]
    auth::principal_object_io::record_read(data_dir, path);
    let _guard = auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let resolved = auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?;
    anyhow::ensure!(
        resolved.localhost_root() == localhost_root,
        "principal root changed"
    );
    auth::validate_principal_root_object_path(data_dir, object_uri, path)?;
    let protection = auth::load_principal_root_protection(data_dir, principal_id, localhost_root)?
        .ok_or_else(|| anyhow!("protected principal root unavailable"))?;
    let store = ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: Some(&protection.data_key_id),
        },
    };
    let opened = store.open_protected_bounded(max_envelope_bytes)?;
    let key = auth::principal_root_data_key_from_protection(data_dir, &protection)?;
    opened.read(&key).map(|plain| plain.to_vec())
}

/// Read an owned agent document under the existing object mutation lock.
/// Bound the opened envelope before decrypting and the returned plaintext.
pub(crate) fn read_protected_agent_document(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Vec<u8>> {
    let _guard = auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    let resolved = auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id)?;
    anyhow::ensure!(
        resolved.kind() == Some(auth::PrincipalKind::Agent)
            && resolved.localhost_root() == localhost_root,
        "agent document requires its stored agent root"
    );
    auth::validate_principal_root_object_path(data_dir, object_uri, path)?;
    let protection = auth::load_principal_root_protection(data_dir, principal_id, localhost_root)?
        .ok_or_else(|| anyhow!("protected agent document unavailable"))?;
    let store = ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: Some(&protection.data_key_id),
        },
    };
    let opened = store.open_protected_bounded(128 * 1024)?;
    let key = auth::principal_root_data_key_from_protection(data_dir, &protection)?;
    let bytes = opened.read(&key)?;
    anyhow::ensure!(bytes.len() <= 64 * 1024, "agent document too large");
    Ok(bytes.to_vec())
}

/// A checked head keeps the existing open descriptor across key acquisition.
pub(crate) struct ProtectedRead<'a> {
    store: &'a ObjectStore<'a>,
    file: File,
    prefix: Vec<u8>,
    damage: auth::PrincipalRootObjectDamage,
    max_bytes: u64,
}

/// Encoding finishes before the adapter applies its existing parent policy.
pub(crate) struct ObjectWrite<'a> {
    store: &'a ObjectStore<'a>,
    bytes: Vec<u8>,
}

impl ObjectStore<'_> {
    fn guard_uri(&self) -> anyhow::Result<()> {
        if !auth::object_uri_is_under_root(self.expected.localhost_root, self.expected.object_uri) {
            anyhow::bail!("principal-root object URI is outside the principal root");
        }
        Ok(())
    }

    /// Writes keep the pre-move rule: the path must be the URI's lexical file,
    /// and no component of that path may be a symlink.
    fn guard_path(&self) -> anyhow::Result<()> {
        self.guard_uri()?;
        auth::validate_principal_root_object_path(
            self.data_dir,
            self.expected.object_uri,
            self.path,
        )?;
        auth::ensure_no_symlink_components(self.data_dir, self.path)
    }

    /// The old reader opened the path it was given, so a recovery backup or a
    /// media source that is not the URI's lexical file still opens. The URI
    /// must still name a canonical file: a `..` segment is refused here. Under
    /// the data root no parent may be a symlink; the leaf stays with the
    /// `O_NOFOLLOW` open, which keeps the old "failed to read" error.
    fn guard_read(&self) -> anyhow::Result<()> {
        self.guard_uri()?;
        if rooted_localhost_fs_path(self.data_dir, self.expected.object_uri).is_none() {
            anyhow::bail!("principal-root object URI has no canonical filesystem path");
        }
        match self.path.parent() {
            Some(parent) if self.path.starts_with(self.data_dir) => {
                auth::ensure_no_symlink_components(self.data_dir, parent)
            }
            _ => Ok(()),
        }
    }

    /// The regular file itself, reached through held folders. A file outside
    /// the data folder (a recovery backup) has no such folders to hold.
    fn open_file(&self) -> anyhow::Result<(File, u64)> {
        let Ok(relative) = self.path.strip_prefix(self.data_dir) else {
            return auth::open_principal_root_object_file(self.path);
        };
        let failed = || format!("failed to read {:?}", self.path);
        let file = HeldName::hold(self.data_dir, relative)
            .and_then(|held| held.open())
            .with_context(failed)?;
        let metadata = file.metadata().with_context(failed)?;
        anyhow::ensure!(
            metadata.is_file(),
            "principal-root object must be a regular file"
        );
        Ok((file, metadata.len()))
    }

    pub(crate) fn read_plaintext(&self) -> anyhow::Result<Vec<u8>> {
        self.guard_read()?;
        let path = self.path;
        let (mut file, _) = self.open_file()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("failed to read {path:?}"))?;
        Ok(bytes)
    }

    pub(crate) fn open_protected(&self) -> anyhow::Result<ProtectedRead<'_>> {
        self.open_protected_bounded(u64::MAX)
    }

    /// Bound the envelope on the same descriptor used for classification and read.
    pub(crate) fn open_protected_bounded(
        &self,
        max_bytes: u64,
    ) -> anyhow::Result<ProtectedRead<'_>> {
        self.probe_protected(max_bytes)?.ok_or_else(|| {
            anyhow!(
                "{}: {}",
                auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED,
                auth::printable_text(self.expected.object_uri)
            )
        })
    }

    // None permits a whole-file plaintext check, never a plaintext read by itself.
    fn probe_protected(&self, max_bytes: u64) -> anyhow::Result<Option<ProtectedRead<'_>>> {
        self.guard_read()?;
        let path = self.path;
        let (mut file, len) = self.open_file()?;
        if len > max_bytes {
            return Err(ProtectedObjectTooLarge.into());
        }
        let mut whole_read_budget = auth::MAX_MIGRATION_OBJECT_BYTES;
        let probe = auth::classify_principal_root_object_file(
            &mut file,
            len,
            &self.expected,
            &mut whole_read_budget,
        )
        .with_context(|| format!("failed to read {path:?}"))?;
        let damage = match probe.class {
            PrincipalRootObjectFileClass::Plaintext
            | PrincipalRootObjectFileClass::UnconfirmedPlaintext => return Ok(None),
            PrincipalRootObjectFileClass::Envelope => auth::PrincipalRootObjectDamage::FailedCheck,
            PrincipalRootObjectFileClass::Damaged(damage) => damage,
        };
        if auth::principal_root_object_label_never_opens(&damage) {
            return Err(self.damaged(damage));
        }
        Ok(Some(ProtectedRead {
            store: self,
            file,
            prefix: probe.prefix,
            damage,
            max_bytes,
        }))
    }

    fn damaged(&self, damage: auth::PrincipalRootObjectDamage) -> anyhow::Error {
        auth::principal_root_object_damaged_error(&auth::PrincipalRootObjectNotice::new(
            self.data_dir,
            self.expected.localhost_root,
            self.expected.object_uri,
            damage,
        ))
    }

    /// Launch admission refuses only labels that the viewer can never open.
    /// Plaintext stays eligible for migration; unreadable and unchecked labels
    /// defer full content and authenticity checks to the viewer's open path.
    pub(crate) fn validate_viewer_header(&self) -> anyhow::Result<()> {
        self.guard_read()?;
        let (mut file, len) = self.open_file()?;
        let mut no_whole_reads = 0;
        let probe = auth::classify_principal_root_object_file(
            &mut file,
            len,
            &self.expected,
            &mut no_whole_reads,
        )?;
        if let PrincipalRootObjectFileClass::Damaged(damage) = probe.class {
            if auth::principal_root_object_label_never_opens(&damage) {
                return Err(self.damaged(damage));
            }
        }
        Ok(())
    }

    pub(crate) fn content_bound(&self) -> anyhow::Result<u64> {
        self.guard_read()?;
        let path = self.path;
        let (mut file, len) = self.open_file()?;
        let mut no_whole_reads = 0;
        let probe = auth::classify_principal_root_object_file(
            &mut file,
            len,
            &self.expected,
            &mut no_whole_reads,
        )
        .with_context(|| format!("failed to read {path:?}"))?;
        Ok(match probe.class {
            PrincipalRootObjectFileClass::Envelope => {
                auth::envelope_bound::envelope_content_bound(len, &probe.prefix)
            }
            _ => len,
        })
    }

    pub(crate) fn legacy_plaintext(&self) -> anyhow::Result<Vec<u8>> {
        self.guard_read()?;
        let path = self.path;
        let too_large = || {
            anyhow!(
                "{}: {} is not encrypted and is larger \
             than 16 MiB, so Home will not encrypt it in place. Move it out of your Home's \
             data folder, then upload it again in Library.",
                auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED,
                auth::principal_root_home_relative_path(
                    self.expected.localhost_root,
                    self.expected.object_uri
                ),
            )
        };
        let (file, len) = self.open_file()?;
        if len > auth::MAX_MIGRATION_OBJECT_BYTES {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        file.take(auth::MAX_MIGRATION_OBJECT_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("failed to read legacy plaintext library object {path:?}"))?;
        if bytes.len() as u64 > auth::MAX_MIGRATION_OBJECT_BYTES {
            return Err(too_large());
        }
        Ok(bytes)
    }

    pub(crate) fn check_legacy_plaintext(&self, bytes: &[u8]) -> anyhow::Result<()> {
        match auth::classify_principal_root_object_bytes(bytes, &self.expected) {
            auth::PrincipalRootObjectClass::Plaintext => Ok(()),
            auth::PrincipalRootObjectClass::Envelope => {
                Err(auth::principal_root_object_changed_error(
                    self.expected.localhost_root,
                    self.expected.object_uri,
                ))
            }
            auth::PrincipalRootObjectClass::Damaged(damage) => Err(self.damaged(damage)),
        }
    }

    pub(crate) fn prepare_write(
        &self,
        key: Option<&[u8; 32]>,
        plaintext: &[u8],
    ) -> anyhow::Result<ObjectWrite<'_>> {
        let bytes = match (self.expected.data_key_id, key) {
            (None, None) => plaintext.to_vec(),
            (Some(id), Some(data_key)) if auth::principal_data_key_id(data_key) == id => {
                let mut nonce = [0u8; 12];
                rand::rngs::OsRng.fill_bytes(&mut nonce);
                let mut envelope = auth::PrincipalRootObjectEnvelopeV1 {
                    schema: auth::PRINCIPAL_ROOT_OBJECT_SCHEMA.to_string(),
                    principal_id: self.expected.principal_id.to_string(),
                    localhost_root: self.expected.localhost_root.to_string(),
                    data_key_id: id.to_string(),
                    object_uri: self.expected.object_uri.to_string(),
                    cipher: elastos_runtime::auth::DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
                    nonce: auth::b64_url(&nonce),
                    ciphertext: String::new(),
                };
                envelope.ciphertext = auth::encrypt_aes256_gcm_bytes_with_aad(
                    data_key,
                    &nonce,
                    plaintext,
                    auth::principal_root_object_aad(&envelope).as_bytes(),
                )?;
                serde_json::to_vec_pretty(&envelope)?
            }
            _ => anyhow::bail!("principal-root object key does not match its binding"),
        };
        Ok(ObjectWrite { store: self, bytes })
    }
}

#[cfg(all(test, unix))]
thread_local! {
    static PROTECTED_READ_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, unix))]
pub(crate) fn take_protected_read_bytes() -> u64 {
    PROTECTED_READ_BYTES.with(|slot| slot.replace(0))
}

impl ProtectedRead<'_> {
    pub(crate) fn read(
        mut self,
        data_key: &[u8; 32],
    ) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
        let path = self.store.path;
        let bytes = if self.max_bytes == u64::MAX {
            auth::read_principal_root_object_rest(&mut self.file, self.prefix)
                .with_context(|| format!("failed to read {path:?}"))?
        } else {
            use std::io::{Seek, SeekFrom};
            let mut bytes = self.prefix;
            self.file.seek(SeekFrom::Start(bytes.len() as u64))?;
            Read::by_ref(&mut self.file)
                .take(self.max_bytes.saturating_sub(bytes.len() as u64) + 1)
                .read_to_end(&mut bytes)
                .with_context(|| format!("failed to read {path:?}"))?;
            #[cfg(all(test, unix))]
            PROTECTED_READ_BYTES.with(|slot| slot.set(slot.get() + bytes.len() as u64));
            if bytes.len() as u64 > self.max_bytes {
                return Err(ProtectedObjectTooLarge.into());
            }
            bytes
        };
        #[cfg(all(test, unix))]
        if self.max_bytes == u64::MAX {
            PROTECTED_READ_BYTES.with(|slot| slot.set(slot.get() + bytes.len() as u64));
        }
        auth::decrypt_protected_object(data_key, &self.store.expected, &bytes)
            .map_err(|_| self.store.damaged(self.damage))
    }
}

impl ObjectWrite<'_> {
    fn hold(&self) -> anyhow::Result<HeldName> {
        self.store.guard_path()?;
        let relative = self.store.path.strip_prefix(self.store.data_dir)?;
        Ok(HeldName::hold_making_folders(
            self.store.data_dir,
            relative,
        )?)
    }

    pub(crate) fn create(self, ready: BeforeItsName<'_>) -> anyhow::Result<()> {
        let held = self.hold()?;
        #[cfg(all(test, unix))]
        auth::run_object_commit_test_hook(self.store.path);
        // A full disk still says so when only the note did not fit.
        let ready = |mark| {
            ready(mark).map_err(|error| error.downcast().unwrap_or_else(std::io::Error::other))
        };
        Ok(held.create_noted_file(&self.bytes, ready)?)
    }

    pub(crate) fn replace(self) -> anyhow::Result<()> {
        let held = self.hold()?;
        held.replace_file(&self.bytes, || {
            #[cfg(all(test, unix))]
            auth::run_object_commit_test_hook(self.store.path);
        })?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests;
