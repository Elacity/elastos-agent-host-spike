//! What a build made, so that the next one may take exactly that away.
//!
//! `capsule build` writes `<bundle>.built.json` beside the bundle: the app's
//! name, and every file with its SHA-256, taken from its private work folder
//! before the bundle gets its place. `capsule sign` adds the record that it
//! writes. A folder that differs from its list in any way holds something else.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const SCHEMA: &str = "elastos.capsule.build-list/v1";
const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
/// More than any bundle may hold.
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildList {
    schema: String,
    app: String,
    /// Path with `/`, and SHA-256.
    files: BTreeMap<String, String>,
}

pub fn list_path(bundle: &Path) -> io::Result<PathBuf> {
    let mut name = bundle
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the bundle has no name"))?
        .to_os_string();
    name.push(".built.json");
    Ok(bundle.with_file_name(name))
}

/// The list beside `bundle`. A missing or damaged one proves nothing.
pub fn read(bundle: &Path) -> Option<BuildList> {
    let mut bytes = Vec::new();
    let mut file = open(&list_path(bundle).ok()?).ok()?.take(MAX_LIST_BYTES);
    file.read_to_end(&mut bytes).ok()?;
    if file.limit() == 0 {
        return None; // There may be more, so this is not the whole list.
    }
    serde_json::from_slice::<BuildList>(&bytes)
        .ok()
        .filter(|list| list.schema == SCHEMA)
}

/// Whether the list's name is free, or taken by a list of a build.
pub fn may_write(bundle: &Path) -> io::Result<bool> {
    let taken = std::fs::symlink_metadata(list_path(bundle)?).is_ok();
    Ok(!taken || read(bundle).is_some())
}

/// Add a file that this program has just written into a listed bundle.
pub(crate) fn add(bundle: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let Some(mut list) = read(bundle) else {
        return Ok(());
    };
    let digest = hex::encode(Sha256::digest(bytes));
    list.files.insert(name.to_string(), digest);
    list.save(bundle)
}

impl BuildList {
    /// The list of what a build of `app` made in `work`, a folder of its own.
    pub fn of(app: &str, work: &Path) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        walk(work, "", &mut |path, file| {
            files.insert(path.to_string(), digest(file)?);
            Ok(())
        })?;
        Ok(Self {
            schema: SCHEMA.to_string(),
            app: app.to_string(),
            files,
        })
    }

    /// Write it beside `bundle`, over an earlier list but over nothing else.
    pub fn save(&self, bundle: &Path) -> io::Result<()> {
        self.prepare(bundle)?.place()
    }

    /// Everything that can run out of room, before anything moves.
    pub fn prepare(&self, bundle: &Path) -> io::Result<Prepared> {
        let path = list_path(bundle)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        let bundle = bundle.to_owned();
        Ok(Prepared { file, bundle })
    }

    /// `folder` is this app's, and holds exactly the listed files with the
    /// listed bytes. It opens no file that is not listed.
    pub fn matches(&self, app: &str, folder: &Path) -> bool {
        if self.app != app {
            return false;
        }
        let mut seen = 0;
        let walked = walk(folder, "", &mut |path, file| {
            let listed = self.files.get(path).ok_or(io::ErrorKind::InvalidData)?;
            if digest(file)? != *listed {
                return Err(io::ErrorKind::InvalidData.into());
            }
            seen += 1;
            Ok(())
        });
        walked.is_ok() && seen == self.files.len()
    }
}

/// A finished list that does not have its name yet.
pub struct Prepared {
    file: tempfile::NamedTempFile,
    bundle: PathBuf,
}

impl Prepared {
    pub fn place(self) -> io::Result<()> {
        let path = list_path(&self.bundle)?;
        if read(&self.bundle).is_some() {
            self.file.persist(path)?;
        } else {
            self.file.persist_noclobber(path)?;
        }
        Ok(())
    }
}

/// A regular file, without following a link or waiting for a pipe.
fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn digest(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut file = open(path)?.take(MAX_FILE_BYTES);
    io::copy(&mut file, &mut hash)?;
    if file.limit() == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(hex::encode(hash.finalize()))
}

/// Give each file under `folder` to `visit`. A link, a special file, an empty
/// folder and a path as deep as no bundle has are errors.
fn walk(
    folder: &Path,
    prefix: &str,
    visit: &mut dyn FnMut(&str, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let other = || io::Error::from(io::ErrorKind::InvalidData);
    let depth = prefix.matches('/').count();
    if depth > 16 || !std::fs::symlink_metadata(folder)?.is_dir() {
        return Err(other());
    }
    let mut empty = true;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        empty = false;
        let name = entry.file_name();
        let path = format!("{prefix}{}", name.to_str().ok_or_else(other)?);
        match entry.file_type()? {
            kind if kind.is_dir() => walk(&entry.path(), &format!("{path}/"), visit)?,
            kind if kind.is_file() => visit(&path, &entry.path())?,
            _ => return Err(other()),
        }
    }
    if empty {
        return Err(other());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_exact_folder_of_the_same_app_matches() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("bundle");
        fs::create_dir_all(bundle.join("icons")).unwrap();
        fs::write(bundle.join("app.wasm"), "app").unwrap();
        fs::write(bundle.join("icons/a.png"), "icon").unwrap();
        assert!(read(&bundle).is_none());
        BuildList::of("demo", &bundle)
            .unwrap()
            .save(&bundle)
            .unwrap();
        let matches = || read(&bundle).unwrap().matches("demo", &bundle);
        assert!(matches());
        assert!(!read(&bundle).unwrap().matches("other", &bundle));

        // The signature's record becomes part of the list, with its bytes.
        fs::write(bundle.join("record.json"), "record").unwrap();
        assert!(!matches());
        add(&bundle, "record.json", b"record").unwrap();
        assert!(matches());

        fs::write(bundle.join("app.wasm"), "mine").unwrap();
        assert!(!matches());
        fs::write(bundle.join("app.wasm"), "app").unwrap();
        fs::remove_file(bundle.join("icons/a.png")).unwrap();
        assert!(!matches());
        fs::write(bundle.join("icons/a.png"), "icon").unwrap();
        fs::create_dir(bundle.join("mine")).unwrap();
        assert!(!matches());
        fs::remove_dir(bundle.join("mine")).unwrap();
        assert!(matches());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = temp.path().join("link");
            symlink(&bundle, &link).unwrap();
            assert!(!read(&bundle).unwrap().matches("demo", &link));
            fs::remove_file(bundle.join("app.wasm")).unwrap();
            fs::write(temp.path().join("app"), "app").unwrap();
            symlink("../app", bundle.join("app.wasm")).unwrap();
            assert!(!matches());
        }
    }

    #[test]
    fn a_file_that_is_no_list_is_never_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("bundle");
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join("app.wasm"), "app").unwrap();
        let list = BuildList::of("demo", &bundle).unwrap();
        let path = temp.path().join("bundle.built.json");
        assert!(may_write(&bundle).unwrap());
        let real = serde_json::to_string(&list).unwrap();
        let too_long = real + &" ".repeat(MAX_LIST_BYTES as usize);
        for mine in ["{}", "my notes", &too_long] {
            fs::write(&path, mine).unwrap();
            assert!(!may_write(&bundle).unwrap());
            assert!(list.save(&bundle).is_err());
            assert!(add(&bundle, "record.json", b"record").is_ok());
            assert_eq!(fs::read_to_string(&path).unwrap(), mine);
        }
        fs::remove_file(&path).unwrap();
        list.save(&bundle).unwrap();
        list.save(&bundle).unwrap();
        assert!(may_write(&bundle).unwrap());
    }
}
