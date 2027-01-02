//! `files.txt`: the places on the disk that Home may use.

use std::path::{Path, PathBuf};

/// One row for each place: how it is used, then the place. `{data}` is Home's
/// data folder, `{program}` the file of this program, `{tmp}` the folder for
/// temporary files.
pub const PLACES: &str = include_str!("../files.txt");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// See the names in a folder and in all folders below it. Open no file.
    Names,
    /// Read files and folders.
    Read,
    /// Read, and start programs.
    Run,
    /// Read, and make, change and remove files and folders.
    Write,
    /// Everything of `Run` and `Write`: Home's own folder.
    Own,
    /// Nothing. Home asks for this place and goes on when Linux refuses it. The
    /// row tells `scripts/fixed-host-watch.py` that this is no surprise.
    Without,
}

/// The rows of the list with the folders of this Home. A row that cannot be
/// read is an error.
pub fn rows(list: &str, data: &Path, tmp: &Path) -> Result<Vec<(How, PathBuf)>, String> {
    let mut found = Vec::new();
    for row in list.lines() {
        let row = row.split('#').next().unwrap_or_default().trim();
        if row.is_empty() {
            continue;
        }
        let Some((how, place)) = row.split_once(' ') else {
            return Err(format!("the row {row:?} of the list has no place"));
        };
        let how = match how {
            "names" => How::Names,
            "read" => How::Read,
            "run" => How::Run,
            "write" => How::Write,
            "own" => How::Own,
            "without" => How::Without,
            _ => {
                return Err(format!(
                    "the row {row:?} of the list starts with a wrong word"
                ))
            }
        };
        let place = match place.trim() {
            "{data}" => data.to_path_buf(),
            // Linux opens the very file that runs, whatever its name is now.
            "{program}" => "/proc/self/exe".into(),
            "{tmp}" => tmp.to_path_buf(),
            place if place.starts_with('/') => PathBuf::from(place),
            _ => return Err(format!("the row {row:?} of the list names no whole place")),
        };
        if !place.is_absolute() {
            return Err(format!("{} is not a whole path", place.display()));
        }
        found.push((how, place));
    }
    if found.is_empty() {
        return Err("the list is empty".into());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number of rows. A longer list needs a change here too, in the open.
    const LENGTH: usize = 32;

    #[test]
    fn the_places_do_not_grow_by_themselves() {
        let found = rows(PLACES, Path::new("/home/a/data"), Path::new("/tmp")).unwrap();
        assert_eq!(found.len(), LENGTH, "the list of places has another length");
        for (how, place) in &found {
            if *how != How::Names {
                assert_ne!(place, Path::new("/"), "the whole disk is not a place");
            }
            assert_ne!(
                place,
                Path::new("/home"),
                "other people's files are not Home's"
            );
            if matches!(how, How::Write | How::Own) {
                assert!(
                    [
                        "/home/a/data",
                        "/tmp",
                        "/dev/null",
                        "/dev/ptmx",
                        "/dev/pts",
                        "/proc"
                    ]
                    .iter()
                    .any(|own| place.starts_with(own)),
                    "Home may not write to {}",
                    place.display()
                );
            }
        }
    }

    #[test]
    fn a_row_that_nobody_can_read_is_refused() {
        let rows = |list| rows(list, Path::new("/d"), Path::new("/t"));
        assert_eq!(rows("own {data}").unwrap(), [(How::Own, "/d".into())]);
        assert_eq!(
            rows("write {tmp} # why").unwrap(),
            [(How::Write, "/t".into())]
        );
        for list in [
            "",
            "# words",
            "read",
            "look /etc",
            "read etc",
            "read ../etc",
            "read {home}",
        ] {
            assert!(rows(list).is_err(), "{list:?}");
        }
        assert!(super::rows("own {data}", Path::new("data"), Path::new("/t")).is_err());
    }
}
