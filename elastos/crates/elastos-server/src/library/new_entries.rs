//! Files and folders made by one copy or extraction. Record a file before
//! publication, since even the final directory sync can run out of space.
use super::*;
use elastos_common::held_path::FileMark;
use std::cell::RefCell;

#[derive(Debug, Default)]
pub(super) struct NewEntries {
    files: RefCell<Vec<(PathBuf, FileMark)>>,
    folders: RefCell<Vec<PathBuf>>,
}

impl NewEntries {
    pub(super) fn new_folder(&self, path: &Path) {
        self.folders.borrow_mut().push(path.to_owned());
    }

    // Keep existing destination folders, including empty ones.
    pub(super) fn folders(&self, home: &Path, path: &Path) -> anyhow::Result<()> {
        if path == home {
            return Ok(());
        }
        match object_metadata(home, path) {
            Ok(meta) if meta.is_dir() => return Ok(()),
            Ok(_) => return make_folders(home, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        if let Some(parent) = path.parent() {
            self.folders(home, parent)?;
        }
        match held(home, path)?.make_folder() {
            Ok(()) => self.new_folder(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                make_folders(home, path)?
            }
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }

    pub(super) fn create(
        &self,
        home: &Path,
        context: &LibraryContext<'_>,
        target: &LibraryTarget,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        // The shares of the file that was here follow it, or end with it.
        person_share::finish_moves_of(home, context, &[&target.uri]);
        withdraw_missing_publication(home, context, &target.uri)?;
        context
            .create_noted(home, &target.uri, &target.path, bytes, &|mark, _| {
                self.files.borrow_mut().push((target.path.clone(), mark));
                Ok(())
            })
            .map_err(or_name_is_taken)
    }

    pub(super) fn rollback_if_full<T>(
        &self,
        home: &Path,
        result: anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        if result.as_ref().is_err_and(is_full_disk) {
            for (path, mark) in self.files.borrow().iter().rev() {
                if let Ok(name) = held(home, path) {
                    let _ = name.remove_as_marked(Some(*mark));
                }
            }
            for path in self.folders.borrow().iter().rev() {
                if let Ok(name) = held(home, path) {
                    let _ = name.remove_empty_folder();
                }
            }
        }
        result
    }
}
