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

pub(crate) enum PrincipalRootObjectPrecondition<'a> {
    Absent,
    Revision(&'a str),
    Seen(held_path::FileMark),
}

impl PrincipalRootObjectPrecondition<'_> {
    pub(super) fn creates(&self) -> Option<BeforeItsName<'static>> {
        match self {
            Self::Absent => Some(&|_| Ok(())),
            Self::Revision(_) | Self::Seen(_) => None,
        }
    }
}

impl PrincipalRootObjectMutation<'_> {
    /// Like [`Self::write`], in place of a file that still holds `old`.
    pub(crate) fn write_over(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
        path: &Path,
        old: &[u8],
        plaintext: &[u8],
    ) -> anyhow::Result<()> {
        let old = principal_root_object_revision(principal_id, object_uri, old);
        write_principal_root_object_locked(
            self.data_dir,
            principal_id,
            localhost_root,
            object_uri,
            path,
            plaintext,
            PrincipalRootObjectWriteOptions {
                require_protection: false,
                create_only: None,
                precondition: Some(PrincipalRootObjectPrecondition::Revision(&old)),
                create_owner_only_parent: false,
                kept_elsewhere: false,
            },
        )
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
/// envelope bytes are never wrapped. It is read and replaced under one lock.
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
    let _guard = PrincipalRootObjectMutation::acquire(data_dir)?;
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?
        .ok_or_else(|| anyhow!("principal-root protection is missing"))?;
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    ObjectStore {
        data_dir,
        path,
        expected: PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri,
            data_key_id: Some(&protection.data_key_id),
        },
    }
    .open_or_seal(&principal_root_data_key_from_protection(
        data_dir,
        &protection,
    )?)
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
        crate::object_store::guard_components(data_dir, path)?;
    }
    let mut seen = None;
    if let Some(precondition) = options.precondition {
        // Taken before the content is read, so every save after it is a later
        // one, also that of another process, which this lock does not hold up.
        let there = crate::object_store::mark_at(data_dir, path)?;
        seen = there;
        let matches = match precondition {
            PrincipalRootObjectPrecondition::Absent => there.is_none(),
            PrincipalRootObjectPrecondition::Seen(mark) => {
                seen = Some(mark);
                there.is_some()
            }
            PrincipalRootObjectPrecondition::Revision(expected) => {
                there.is_some()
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
    let data_key = data_key.as_ref().map(|key| key as &dyn FilesKey);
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
    let write = store.prepare_write(data_key, plaintext)?;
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
    match seen {
        Some(mark) => write.replace_seen(mark),
        None => write.replace(),
    }
}

/// Puts the sealed file in the place of the plain one that it was made from. A
/// file of the person's own keeps the rights that they gave it.
#[cfg(unix)]
pub(super) fn commit_staged_object(
    data_dir: &Path,
    localhost_root: &str,
    object: &PreparedPrincipalRootMigrationObject,
) -> anyhow::Result<()> {
    tempfile::TempPath::try_from_path(object.journal.stage_path.clone())?
        .persist(&object.path)
        .map_err(|error| error.error)
        .context("failed to atomically commit staged principal-root object")?;
    if crate::object_store::is_the_persons_own(localhost_root, &object.journal.object_uri) {
        held_path::HeldName::hold(data_dir, object.path.strip_prefix(data_dir)?)?
            .give_rights(object.journal.original_mode)?;
    }
    sync_parent_directory(&object.path)
}
