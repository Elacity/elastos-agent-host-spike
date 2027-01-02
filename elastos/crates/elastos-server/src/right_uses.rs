//! When one of Home's own apps last used a permission, by the day.
//!
//! In the form in which an answer lasts, a permission that nobody used for
//! three months ends by itself (`app_answers::Lasts`). The list starts with the
//! first use after this version came, so no permission ends for the time
//! before.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::app_answers::{lasts, unused, Lasts, DAY};

const FILE: &str = "right-uses.json";
const MAX_BYTES: u64 = 16 * 1024;

/// What this process wrote down already, so that a page that asks every
/// second costs no write and no read.
static NOTED: Mutex<Option<HashMap<(PathBuf, String), u64>>> = Mutex::new(None);

fn noted(dir: &Path, name: &str, day: u64, set: bool) -> bool {
    let mut noted = NOTED.lock().unwrap_or_else(|err| err.into_inner());
    let noted = noted.get_or_insert_with(HashMap::new);
    let key = (dir.to_path_buf(), name.to_owned());
    let known = noted.get(&key) == Some(&day);
    if set {
        noted.insert(key, day);
    }
    known
}

fn read(dir: &Path) -> BTreeMap<String, u64> {
    use std::io::Read;
    let read = || {
        let mut bytes = Vec::new();
        let file = std::fs::File::open(dir.join(FILE)).ok()?;
        file.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    read().unwrap_or_default()
}

pub(crate) fn last(dir: &Path, name: &str) -> Option<u64> {
    read(dir).get(name).copied()
}

/// The permission `name` was used now.
pub(crate) fn note(dir: &Path, name: &str, now: u64) {
    if noted(dir, name, now / DAY, true) {
        return;
    }
    let mut uses = read(dir);
    uses.insert(name.to_owned(), now);
    let saved = serde_json::to_vec(&uses)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::auth::atomic_write(&dir.join(FILE), &bytes));
    if let Err(error) = saved {
        tracing::warn!(%error, name, "the use of a permission was not written down");
    }
}

/// A new yes starts a new count.
pub(crate) fn start_again(dir: &Path, name: &str, now: u64) {
    noted(dir, name, u64::MAX, true);
    note(dir, name, now);
}

/// Whether the permission `name` ended because nobody used it.
pub(crate) fn ended(dir: &Path, name: &str, now: u64) -> bool {
    !noted(dir, name, now / DAY, false)
        && last(dir, name).is_some_and(|at| unused(at, now))
        && lasts(&crate::runtime::shared_home_bundle_and_trust_dir(dir)) == Lasts::UntilTakenBack
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::app_answers::{set_lasts, UNUSED_DAYS};

    #[test]
    fn a_permission_that_is_not_used_ends_only_in_the_form_that_lasts() {
        let home = tempfile::tempdir().unwrap();
        let (dir, now) = (home.path(), 2_000 * DAY);
        let late = now + (UNUSED_DAYS + 1) * DAY;
        assert!(!ended(dir, "browser", late), "nothing is known yet");
        note(dir, "browser", now);
        assert_eq!(last(dir, "browser"), Some(now));
        assert!(!ended(dir, "browser", late), "today's form knows no end");
        set_lasts(dir, Lasts::UntilTakenBack, now).unwrap();
        assert!(!ended(dir, "browser", now + UNUSED_DAYS * DAY));
        assert!(ended(dir, "browser", late));
        assert!(!ended(dir, "wallet", late), "each has its own count");
        start_again(dir, "browser", late);
        assert!(!ended(dir, "browser", late + DAY));
    }
}
