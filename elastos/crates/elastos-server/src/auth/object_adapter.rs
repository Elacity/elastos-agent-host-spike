//! Existing Auth adapters. Runtime keeps authority acquisition and write policy here.
use super::*;
use crate::object_store::{BeforeItsName, NoteOfNew, ObjectStore};

impl PrincipalRootObjectMutation<'_> {
    /// Like [`Self::write`] for a new file. One that is there stays.
    pub(crate) fn create(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
        path: &Path,
        plaintext: &[u8],
    ) -> anyhow::Result<()> {
        let note: NoteOfNew<'_> = &|_, _| Ok(());
        self.create_noted(
            principal_id,
            localhost_root,
            object_uri,
            path,
            plaintext,
            note,
        )
    }

    /// The same with a `note` that is saved before the file has its name.
    pub(super) fn create_noted(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
        path: &Path,
        plaintext: &[u8],
        note: NoteOfNew<'_>,
    ) -> anyhow::Result<()> {
        let ready: BeforeItsName<'_> = &|mark| {
            note(mark, &|uri, path, bytes| {
                self.write(principal_id, localhost_root, uri, path, bytes)
            })
        };
        write_principal_root_object_locked(
            self.data_dir,
            principal_id,
            localhost_root,
            object_uri,
            path,
            plaintext,
            PrincipalRootObjectWriteOptions {
                require_protection: false,
                create_only: Some(ready),
                precondition: None,
                create_owner_only_parent: false,
                kept_elsewhere: false,
            },
        )
    }
}

impl PrincipalRootObjectPrecondition<'_> {
    pub(super) fn creates(&self) -> Option<BeforeItsName<'static>> {
        match self {
            Self::Absent => Some(&|_| Ok(())),
            Self::Revision(_) => None,
        }
    }
}

/// Runs once, when the next object of this thread is about to get its name.
#[cfg(all(test, unix))]
pub(crate) fn before_the_next_object_commit(hook: impl FnOnce(&Path) + 'static) {
    OBJECT_COMMIT_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

// Caller holds principal_root_object_mutation_lock, including conditional writes.
pub(super) fn read_principal_root_object_locked(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Vec<u8>> {
    let Some(protection) = load_principal_root_protection(data_dir, principal_id, localhost_root)?
    else {
        return ObjectStore {
            data_dir,
            path,
            expected: PrincipalRootObjectExpectation {
                principal_id,
                localhost_root,
                object_uri,
                data_key_id: None,
            },
        }
        .read_plaintext();
    };
    read_protected_principal_root_object_file(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        &protection,
    )
}

/// Opens a protected object under the root's protection. No byte of the file
/// leaves here unless the whole envelope passes AES-GCM with its binding. A
/// file that is not clearly plaintext is never reported as plaintext, so no
/// caller re-wraps it; a non-canonical but authentic envelope still opens.
pub(super) fn read_protected_principal_root_object_file(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(test)]
    PRINCIPAL_ROOT_OBJECT_OPENS
        .lock()
        .expect("principal-root object open lock")
        .entry(data_dir.to_path_buf())
        .or_default()
        .push(object_uri.to_string());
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
    let opened = store.open_protected()?;
    let data_key = principal_root_data_key_from_protection(data_dir, protection)?;
    opened
        .read(&data_key)
        .map(|mut plain| std::mem::take(&mut *plain))
}

/// The most a Library read of this object can return, from its head and tail
/// only, never its body (#481). A canonical envelope subtracts the 16-byte
/// AES-GCM tag. Anything else counts its whole length.
pub(crate) fn principal_root_object_content_bound(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    data_key_id: Option<&str>,
) -> anyhow::Result<u64> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id,
        },
    }
    .content_bound()
}

/// Lazy protection of a legacy plaintext Library file. Only a file of at
/// most 16 MiB whose whole bytes are plaintext is encrypted; damaged or
/// envelope bytes are never wrapped.
pub(crate) fn protect_legacy_plaintext_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Vec<u8>> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    let mut store = ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: None,
        },
    };
    let bytes = store.legacy_plaintext()?;
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?
        .ok_or_else(|| anyhow!("principal-root protection is missing"))?;
    store.expected.data_key_id = Some(&protection.data_key_id);
    store.check_legacy_plaintext(&bytes)?;
    write_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        &bytes,
    )?;
    Ok(bytes)
}

pub(super) fn write_principal_root_object_locked_unchecked(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    options: PrincipalRootObjectWriteOptions<'_>,
) -> anyhow::Result<()> {
    // Every writer that shares this function refuses a path that passes
    // through a symlink. The protected writer keeps its own, stricter parent
    // check below (and its own error); the others get this one.
    if !options.require_protection {
        ensure_no_symlink_components(data_dir, path)?;
    }
    if let Some(precondition) = options.precondition {
        let exists = match std::fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(err) if err.kind() == ErrorKind::NotFound => false,
            Err(err) => return Err(err.into()),
        };
        let matches = match precondition {
            PrincipalRootObjectPrecondition::Absent => !exists,
            PrincipalRootObjectPrecondition::Revision(expected) => {
                exists
                    && principal_root_object_revision(
                        principal_id,
                        object_uri,
                        &read_principal_root_object_locked(
                            data_dir,
                            principal_id,
                            localhost_root,
                            object_uri,
                            path,
                        )?,
                    ) == expected
            }
        };
        if !matches {
            return Err(PrincipalRootObjectWriteConflict.into());
        }
    }
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?;
    if protection.is_none() && options.kept_elsewhere {
        return Err(ProtectedRecordKeptElsewhere.into());
    }
    let _parent_lifecycle = if protection.is_none() {
        reads::guard_child_root(data_dir, principal_id, localhost_root)?
    } else {
        None
    };
    if protection.is_none() && options.require_protection {
        anyhow::bail!("protected principal-root object requires active principal-root protection");
    }
    let data_key = protection
        .as_ref()
        .map(|protection| principal_root_data_key_from_protection(data_dir, protection))
        .transpose()?;
    let store = ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: protection
                .as_ref()
                .map(|protection| protection.data_key_id.as_str()),
        },
    };
    let write = store.prepare_write(data_key.as_deref(), plaintext)?;
    if options.require_protection {
        ensure_protected_principal_root_object_parent(data_dir, path)?;
    }
    if options.create_owner_only_parent {
        if let Some(parent) = path.parent() {
            create_owner_only_dir_all(data_dir, parent)?;
        }
    }
    if let Some(ready) = options.create_only {
        return write.create(ready);
    }
    write.replace()
}
