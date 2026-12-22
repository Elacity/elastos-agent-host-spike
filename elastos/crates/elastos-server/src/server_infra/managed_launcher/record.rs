//! The installer's record of a managed install. The installer names the
//! identity once. Every later start compares the installed key with it.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    num::NonZeroU64,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const MARKER: &str = "managed-install";
const RECORD: &str = "identity.json";
const SCHEMA: &str = "elastos.managed-install/v1";
const REPAIR: &str =
    "The managed installation record is damaged. Ask your administrator to restore managed-install/identity.json, or to remove it and run the installer again with --managed.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    schema: String,
    pub install: NonZeroU64,
    pub did: String,
}

/// Accept only a private record in a private folder of this user.
fn private(meta: &fs::Metadata) -> Result<()> {
    ensure!(
        meta.uid() == nix::unistd::Uid::effective().as_raw() && meta.mode() & 0o077 == 0,
        REPAIR
    );
    Ok(())
}

/// None means the installer has not named an identity yet.
pub(super) fn load(root: &Path) -> Result<Option<Record>> {
    let dir = root.join(MARKER);
    let meta = fs::symlink_metadata(&dir).context(REPAIR)?;
    ensure!(meta.is_dir(), REPAIR);
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(RECORD))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context(REPAIR),
    };
    private(&meta)?;
    let meta = file.metadata()?;
    private(&meta)?;
    ensure!(meta.is_file() && meta.nlink() == 1, REPAIR);
    let mut bytes = Vec::new();
    (&mut file).take(1025).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024, REPAIR);
    let record: Record = serde_json::from_slice(&bytes).context(REPAIR)?;
    ensure!(record.schema == SCHEMA, REPAIR);
    elastos_identity::decode_did_key(&record.did).context(REPAIR)?;
    Ok(Some(record))
}

/// The installer runs this after it placed the verified program. It creates
/// the identity on a new install and never replaces a recorded one.
pub(crate) fn enroll(root: &Path) -> Result<()> {
    let dir = root.join(MARKER);
    let existing = load(root)?;
    let (_, did) = match &existing {
        Some(_) => elastos_identity::load_existing_did(root)?,
        None => elastos_identity::load_or_create_did(root)?,
    };
    if let Some(record) = existing {
        ensure!(
            record.did == did,
            "The installed identity differs from the managed installation record. Restore the identity folder before you update."
        );
        return Ok(());
    }
    private(&fs::symlink_metadata(&dir)?)?;
    let record = Record {
        schema: SCHEMA.into(),
        install: NonZeroU64::new(rand::random()).context("Run setup again.")?,
        did,
    };
    let temp = dir.join(format!(".{RECORD}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&serde_json::to_vec(&record)?)?;
        file.sync_all()?;
        // hard_link refuses an existing record, so two installers cannot race.
        fs::hard_link(&temp, dir.join(RECORD))?;
        Ok(())
    })();
    let _ = fs::remove_file(&temp);
    File::open(&dir)?.sync_all()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};

    fn managed() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.path().join(MARKER))
            .unwrap();
        root
    }

    #[test]
    fn enrollment_names_the_installed_identity_once() {
        let home = managed();
        let root = home.path();
        assert!(load(root).unwrap().is_none());
        enroll(root).unwrap();
        let record = load(root).unwrap().unwrap();
        assert_eq!(
            record.did,
            elastos_identity::load_existing_did(root).unwrap().1
        );
        enroll(root).unwrap();
        assert_eq!(load(root).unwrap().unwrap(), record);
        assert_eq!(fs::read_dir(root.join(MARKER)).unwrap().count(), 1);

        // A replaced key cannot be enrolled over the first one.
        fs::remove_file(root.join("identity/device.key")).unwrap();
        assert!(enroll(root).is_err());
        assert!(!root.join("identity/device.key").exists());
        elastos_identity::load_or_create_did(root).unwrap();
        assert!(enroll(root)
            .unwrap_err()
            .to_string()
            .contains("differs from the managed installation record"));
        assert_eq!(load(root).unwrap().unwrap(), record);
    }

    #[test]
    fn unsafe_records_are_refused() {
        type Change = fn(&Path);
        let cases: [(&str, Change); 6] = [
            ("shared file", |r| {
                fs::set_permissions(
                    r.join(MARKER).join(RECORD),
                    fs::Permissions::from_mode(0o640),
                )
                .unwrap()
            }),
            ("shared folder", |r| {
                fs::set_permissions(r.join(MARKER), fs::Permissions::from_mode(0o750)).unwrap()
            }),
            ("second link", |r| {
                fs::hard_link(r.join(MARKER).join(RECORD), r.join("copy")).unwrap()
            }),
            ("symlink", |r| {
                let record = r.join(MARKER).join(RECORD);
                fs::rename(&record, r.join("moved")).unwrap();
                symlink(r.join("moved"), record).unwrap()
            }),
            ("extra field", |r| {
                let record = r.join(MARKER).join(RECORD);
                let mut value: serde_json::Value =
                    serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
                value["path"] = "elsewhere".into();
                fs::write(record, value.to_string()).unwrap()
            }),
            ("linked folder", |r| {
                fs::rename(r.join(MARKER), r.join("moved")).unwrap();
                symlink(r.join("moved"), r.join(MARKER)).unwrap()
            }),
        ];
        for (name, change) in cases {
            let home = managed();
            enroll(home.path()).unwrap();
            change(home.path());
            assert_eq!(
                load(home.path()).err().map(|e| e.to_string()).as_deref(),
                Some(REPAIR),
                "{name}"
            );
        }
    }
}
