//! What a build made, so that the next one may take exactly that away.
//!
//! `capsule build` writes `<bundle>.built.json` beside the bundle, with every
//! file and its SHA-256; `capsule sign` adds the record that it writes. A folder
//! that differs from its list in any way holds something a person put there.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const SCHEMA: &str = "elastos.capsule.build-list/v1";
const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildList {
    schema: String,
    /// Path with `/`, and SHA-256.
    files: BTreeMap<String, String>,
}

fn list_path(bundle: &Path) -> io::Result<PathBuf> {
    let mut name = bundle
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the bundle has no name"))?
        .to_os_string();
    name.push(".built.json");
    Ok(bundle.with_file_name(name))
}

/// Write down what is in `bundle` now. Only the build that just made it does so.
pub fn write(bundle: &Path) -> io::Result<()> {
    let list = BuildList {
        schema: SCHEMA.to_string(),
        files: files(bundle, usize::MAX)?,
    };
    save(bundle, &list)
}

fn save(bundle: &Path, list: &BuildList) -> io::Result<()> {
    let path = list_path(bundle)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, list)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// The list beside `bundle`. A missing or damaged one proves nothing.
pub fn read(bundle: &Path) -> Option<BuildList> {
    use std::io::Read as _;
    let path = list_path(bundle).ok()?;
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_LIST_BYTES).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice::<BuildList>(&bytes)
        .ok()
        .filter(|list| list.schema == SCHEMA)
}

/// Add a file that this program has just written into a listed bundle.
pub(crate) fn add(bundle: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let Some(mut list) = read(bundle) else {
        return Ok(());
    };
    let digest = hex::encode(Sha256::digest(bytes));
    list.files.insert(name.to_string(), digest);
    save(bundle, &list)
}

impl BuildList {
    /// `folder` holds exactly the listed files, with the listed bytes.
    pub fn matches(&self, folder: &Path) -> bool {
        files(folder, self.files.len()).is_ok_and(|now| now == self.files)
    }
}

/// Every file of `folder` with its digest. A link, a special file, an empty
/// folder or more than `most` files is an error.
fn files(folder: &Path, most: usize) -> io::Result<BTreeMap<String, String>> {
    fn walk(
        folder: &Path,
        prefix: &str,
        most: usize,
        found: &mut BTreeMap<String, String>,
    ) -> io::Result<()> {
        let other = |what: String| io::Error::new(io::ErrorKind::InvalidData, what);
        let mut empty = true;
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            empty = false;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| other("a file name is not UTF-8".to_string()))?;
            let path = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(&entry.path(), &format!("{path}/"), most, found)?;
            } else if kind.is_file() && found.len() < most {
                let digest = Sha256::digest(std::fs::read(entry.path())?);
                found.insert(path, hex::encode(digest));
            } else {
                return Err(other(format!("{path} is not a listed file")));
            }
        }
        if empty {
            return Err(other(format!("{prefix} is empty")));
        }
        Ok(())
    }
    let mut found = BTreeMap::new();
    walk(folder, "", most, &mut found)?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_exact_folder_matches_its_list() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("bundle");
        fs::create_dir_all(bundle.join("icons")).unwrap();
        fs::write(bundle.join("app.wasm"), "app").unwrap();
        fs::write(bundle.join("icons/a.png"), "icon").unwrap();
        assert!(read(&bundle).is_none());
        write(&bundle).unwrap();
        let matches = || read(&bundle).unwrap().matches(&bundle);
        assert!(matches());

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
            fs::remove_file(bundle.join("app.wasm")).unwrap();
            fs::write(temp.path().join("app"), "app").unwrap();
            std::os::unix::fs::symlink("../app", bundle.join("app.wasm")).unwrap();
            assert!(!matches());
        }
        fs::write(temp.path().join("bundle.built.json"), "{}").unwrap();
        assert!(read(&bundle).is_none());
    }
}
