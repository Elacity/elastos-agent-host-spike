//! A prepared program while nobody opens its app.
//!
//! Home prepares every app ahead of a press, and the programs together can be
//! many megabytes. They lie in files without a name, which take nothing of
//! Home's own memory: the system keeps them there while there is room and reads
//! them again when there is none. A file ends with the last use of it, also
//! when Home stops in the middle.
//!
//! Home does not trust the file. The digest of the program stays in memory, and
//! the worker that loads the bytes refuses any that do not have it. The app is
//! then compiled again.

use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct StoredProgram {
    len: usize,
    place: Arc<Place>,
}

enum Place {
    File(File),
    /// The disk is full or takes no such file.
    Memory(Vec<u8>),
}

impl StoredProgram {
    pub fn keep(folder: &Path, program: &[u8]) -> Self {
        let place = match in_a_file(folder, program) {
            Ok(file) => Place::File(file),
            Err(_) => Place::Memory(program.to_vec()),
        };
        Self {
            len: program.len(),
            place: Arc::new(place),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn read(&self) -> io::Result<Vec<u8>> {
        match &*self.place {
            Place::Memory(program) => Ok(program.clone()),
            Place::File(file) => {
                let mut program = vec![0; self.len];
                file.read_exact_at(&mut program, 0)?;
                Ok(program)
            }
        }
    }
}

fn in_a_file(folder: &Path, program: &[u8]) -> io::Result<File> {
    let mut file = tempfile::tempfile_in(folder)?;
    file.write_all(program)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_program_leaves_no_name_and_comes_back_whole() {
        let folder = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (0..100_000).map(|n| n as u8).collect();
        let kept = StoredProgram::keep(folder.path(), &bytes);
        assert!(matches!(*kept.place, Place::File(_)));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        assert_eq!(kept.len(), bytes.len());
        // Two openings at once read it independently.
        assert_eq!(kept.read().unwrap(), bytes);
        assert_eq!(kept.clone().read().unwrap(), bytes);
    }

    #[test]
    fn without_a_place_on_the_disk_it_stays_in_memory() {
        let folder = tempfile::tempdir().unwrap();
        let kept = StoredProgram::keep(&folder.path().join("missing"), &[7; 9]);
        assert!(matches!(*kept.place, Place::Memory(_)));
        assert_eq!(kept.read().unwrap(), [7; 9]);
    }

    #[test]
    fn a_file_that_lost_bytes_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let kept = StoredProgram::keep(folder.path(), &[7; 9]);
        let Place::File(file) = &*kept.place else {
            panic!("not in a file");
        };
        file.set_len(3).unwrap();
        kept.read().unwrap_err();
    }
}
