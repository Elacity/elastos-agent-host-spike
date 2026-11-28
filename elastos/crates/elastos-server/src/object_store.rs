//! Object bytes and the existing envelope codec. Callers own authority, key
//! acquisition, protection activation, parent policy and the mutation lock.
use crate::auth::{self, PrincipalRootObjectExpectation, PrincipalRootObjectFileClass};
use anyhow::{anyhow, Context};
use rand::RngCore;
use std::{fs::File, io::Read, path::Path};

/// Library receives an admitted identity and a byte adapter. The existing
/// adapter retains current protection, key selection and mutation locking.
pub(crate) struct LibraryContext<'a> {
    pub authority: crate::object_authority::ObjectAuthorityV1,
    pub store: &'a dyn LibraryObjectStore,
}

pub(crate) trait LibraryObjectStore: Sync {
    fn is_protected(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<bool>;
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<u64>;
    fn guard_target(
        &self,
        data_dir: &Path,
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
    fn write(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        create_only: bool,
    ) -> anyhow::Result<()>;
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
        self.store
            .write(data_dir, &self.authority, uri, path, bytes, create_only)
    }
}

struct ExistingLibraryStore;

impl LibraryObjectStore for ExistingLibraryStore {
    fn is_protected(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
    ) -> anyhow::Result<bool> {
        Ok(auth::load_principal_root_protection(
            data_dir,
            authority.principal_id(),
            authority.root(),
        )?
        .is_some())
    }
    fn content_bound(
        &self,
        data_dir: &Path,
        authority: &crate::object_authority::ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<u64> {
        let protection = auth::load_principal_root_protection(
            data_dir,
            authority.principal_id(),
            authority.root(),
        )?;
        auth::principal_root_object_content_bound(
            data_dir,
            authority.principal_id(),
            authority.root(),
            uri,
            path,
            protection
                .as_ref()
                .map(|protection| protection.data_key_id.as_str()),
        )
    }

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
        create_only: bool,
    ) -> anyhow::Result<()> {
        let write = if create_only {
            auth::create_principal_root_object
        } else {
            auth::write_principal_root_object
        };
        write(
            data_dir,
            authority.principal_id(),
            authority.root(),
            uri,
            path,
            bytes,
        )
    }
}

pub(crate) struct ObjectStore<'a> {
    pub data_dir: &'a Path,
    pub expected: PrincipalRootObjectExpectation<'a>,
    pub path: &'a Path,
}

/// A checked head keeps the existing open descriptor across key acquisition.
pub(crate) struct ProtectedRead<'a> {
    store: &'a ObjectStore<'a>,
    file: File,
    prefix: Vec<u8>,
    damage: auth::PrincipalRootObjectDamage,
}

/// Encoding finishes before the adapter applies its existing parent policy.
pub(crate) struct ObjectWrite<'a> {
    store: &'a ObjectStore<'a>,
    bytes: Vec<u8>,
}

impl ObjectStore<'_> {
    fn guard_path(&self) -> anyhow::Result<()> {
        if !auth::object_uri_is_under_root(self.expected.localhost_root, self.expected.object_uri) {
            anyhow::bail!("principal-root object URI is outside the principal root");
        }
        auth::validate_principal_root_object_path(
            self.data_dir,
            self.expected.object_uri,
            self.path,
        )?;
        auth::ensure_no_symlink_components(self.data_dir, self.path)
    }

    pub(crate) fn read_plaintext(&self) -> anyhow::Result<Vec<u8>> {
        let path = self.path;
        let (mut file, _) = auth::open_principal_root_object_file(path)?;
        self.guard_path()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("failed to read {path:?}"))?;
        Ok(bytes)
    }

    pub(crate) fn open_protected(&self) -> anyhow::Result<ProtectedRead<'_>> {
        let path = self.path;
        let (mut file, len) = auth::open_principal_root_object_file(path)?;
        self.guard_path()?;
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
            | PrincipalRootObjectFileClass::UnconfirmedPlaintext => {
                anyhow::bail!(
                    "{}: {}",
                    auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED,
                    auth::printable_text(self.expected.object_uri)
                );
            }
            PrincipalRootObjectFileClass::Envelope => auth::PrincipalRootObjectDamage::FailedCheck,
            PrincipalRootObjectFileClass::Damaged(damage) => damage,
        };
        if auth::principal_root_object_label_never_opens(&damage) {
            return Err(self.damaged(damage));
        }
        Ok(ProtectedRead {
            store: self,
            file,
            prefix: probe.prefix,
            damage,
        })
    }

    fn damaged(&self, damage: auth::PrincipalRootObjectDamage) -> anyhow::Error {
        auth::principal_root_object_damaged_error(&auth::PrincipalRootObjectNotice::new(
            self.data_dir,
            self.expected.localhost_root,
            self.expected.object_uri,
            damage,
        ))
    }

    pub(crate) fn content_bound(&self) -> anyhow::Result<u64> {
        let path = self.path;
        let (mut file, len) = auth::open_principal_root_object_file(path)?;
        self.guard_path()?;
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
        let path = self.path;
        let too_large = || {
            anyhow!(
                "{}: {} is not encrypted and is larger \
             than 16 MiB, so Home will not encrypt it in place. Move it out of {}, then upload \
             it again in Library.",
                auth::PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED,
                auth::principal_root_home_relative_path(
                    self.expected.localhost_root,
                    self.expected.object_uri
                ),
                auth::principal_root_disk_folder(self.data_dir, self.expected.object_uri),
            )
        };
        let (file, len) = auth::open_principal_root_object_file(path)?;
        self.guard_path()?;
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

impl ProtectedRead<'_> {
    pub(crate) fn read(mut self, data_key: &[u8; 32]) -> anyhow::Result<Vec<u8>> {
        let path = self.store.path;
        let bytes = auth::read_principal_root_object_rest(&mut self.file, self.prefix)
            .with_context(|| format!("failed to read {path:?}"))?;
        auth::decrypt_principal_root_object_envelope_bytes(data_key, &self.store.expected, &bytes)
            .map_err(|_| self.store.damaged(self.damage))
    }
}

impl ObjectWrite<'_> {
    pub(crate) fn create(self) -> anyhow::Result<()> {
        self.store.guard_path()?;
        let path = self.store.path;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        auth::write_owner_only_new_file(path, &self.bytes)?;
        crate::auth_state_files::sync_parent_directory(path)
    }

    pub(crate) fn replace(self) -> anyhow::Result<()> {
        self.store.guard_path()?;
        auth::atomic_write(self.store.path, &self.bytes)
    }
}

#[cfg(all(test, unix))]
mod tests;
