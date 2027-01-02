//! For which people of this Home a shared file is here.
//!
//! The file store keeps one copy for the whole Home and knows no person. The
//! index of shared files also notes who of this Home shared a file or got it
//! from a contact. For everybody else here such a file is not here. A file that
//! nobody is noted for stays readable for all of them: covers, listings, models
//! and sites, and what came before Home kept these notes. A note goes with the
//! last copy of its file.

use super::*;
use crate::content::SharedContentGet;

/// The people by the name of the file. A file without people is on its way.
#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct People(std::collections::BTreeMap<String, BTreeSet<String>>);

/// The person of the Home at `data_dir` for whom a contact's file comes.
#[derive(Clone, Copy)]
pub(crate) struct ComesFor<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) principal_id: &'a str,
}

/// One name for every way of writing the address of a file.
fn name(cid: &str) -> String {
    match cid::Cid::try_from(cid) {
        Ok(cid) => hex::encode(cid.hash().to_bytes()),
        Err(_) => cid.to_string(),
    }
}

impl People {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn note(&mut self, cid: &str, principal_id: &str) {
        let people = self.0.entry(name(cid)).or_default();
        people.insert(principal_id.to_string());
    }

    /// What anybody may read is for nobody alone.
    pub(super) fn note_entry(&mut self, entry: &PublishedEntry) {
        for cid in entry.cids.iter().filter(|_| !entry.any_peer) {
            self.note(cid, &entry.principal_id);
        }
    }

    pub(super) fn note_reader(&mut self, reader: &person_share::Reader) {
        self.note(&reader.cid, &reader.principal_id);
    }
}

impl PublishedIndex {
    /// Notes the people of everything that is shared now.
    pub(super) fn note_what_is_shared(&mut self) {
        for entry in self.publications.values() {
            self.kept_for.note_entry(entry);
        }
        for reader in self.people.values() {
            self.kept_for.note_reader(reader);
        }
    }
}

/// Whether this person of the Home may read the file that the Home has at `cid`.
/// `None`: the notes cannot be read, so nobody can tell.
pub(crate) fn may_read_here(data_dir: &Path, cid: &str, principal_id: &str) -> Option<bool> {
    let mut index = {
        let _guard = PUBLISHED_INDEX_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        load_published_index(data_dir).ok()?
    };
    let file = name(cid);
    for entry in index.publications.values() {
        if entry.any_peer && entry.cids.iter().any(|cid| name(cid) == file) {
            return Some(true);
        }
        index.kept_for.note_entry(entry);
    }
    for reader in index.people.values() {
        index.kept_for.note_reader(reader);
    }
    let people = index.kept_for.0.get(&file);
    Some(people.is_none_or(|people| people.contains(principal_id)))
}

/// One file at a time goes into the file store for a person. Else somebody whose
/// copy was not the right one could take the note away while another copy of the
/// same file is being stored.
static STORING: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(Default::default);

/// While this is held, no file goes into the file store for a person. `None`:
/// one is on its way for longer than anybody waits here.
pub(super) async fn nobody_stores() -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let alone = STORING.clone().lock_owned();
    let wait = std::time::Duration::from_secs(5);
    tokio::time::timeout(wait, alone).await.ok()
}

/// Takes back the note of a file whose last copy is gone from the file store.
/// The caller got `alone` before it learnt that. What somebody shares now stays
/// noted, since a repair can bring it back.
pub(super) async fn forget(data_dir: &Path, cid: &str, alone: tokio::sync::OwnedMutexGuard<()>) {
    let file = name(cid);
    let gone = note_off_thread(data_dir, move |index| {
        let _alone = alone;
        index.kept_for.0.remove(&file);
        index.note_what_is_shared();
    });
    if let Err(error) = gone.await {
        tracing::warn!(%error, "library: the note of a file that is gone stays for now");
    }
}

/// Looks again at a file that is not here for the person who asks. It may not
/// be here at all: it did not come, or it went without Home noticing. Then its
/// note goes, so that nobody misses a public file, such as a cover, for it.
/// Whatever else the file store says, or does not say, changes nothing.
pub(crate) async fn forget_what_is_not_here(
    data_dir: &Path,
    registry: &ProviderRegistry,
    cid: &str,
) {
    let Some(alone) = nobody_stores().await else {
        return;
    };
    if crate::content::content_is_missing_here(registry, cid).await {
        forget(data_dir, cid, alone).await;
    }
}

/// Puts a contact's file into the file store with `store`, for one person of this
/// Home. From before it is there until Home has noted for whom, nobody can read
/// it here. Only a note that this call made goes again: an older one can belong
/// to a copy of which Home does not know whether it is there.
pub(crate) async fn store_for_person(
    data_dir: &Path,
    cid: &str,
    principal_id: &str,
    store: impl std::future::Future<Output = anyhow::Result<SharedContentGet>>,
) -> anyhow::Result<SharedContentGet> {
    let alone = STORING.clone().lock_owned().await;
    let file = name(cid);
    let expected = file.clone();
    let made = note_off_thread(data_dir, move |index| {
        let people = &mut index.kept_for;
        let made = !people.0.contains_key(&expected);
        people.0.entry(expected).or_default();
        made
    })
    .await?;
    let got = store.await;
    match got {
        Ok(SharedContentGet::Local) => {
            let person = principal_id.to_string();
            note_off_thread(data_dir, move |index| {
                index.kept_for.0.entry(file).or_default().insert(person);
            })
            .await?;
        }
        // It can be there all the same, so it stays noted for nobody until
        // `forget_what_is_not_here` looks.
        Ok(SharedContentGet::Timeout) | Err(_) => {}
        Ok(_) if made => {
            let gone = note_off_thread(data_dir, move |index| {
                // The next one waits for this also when nobody waits for `gone`.
                let _alone = alone;
                let people = &mut index.kept_for;
                if people.0.get(&file).is_some_and(BTreeSet::is_empty) {
                    people.0.remove(&file);
                }
            });
            if let Err(error) = gone.await {
                tracing::warn!(%error, "library: a file that did not come stays noted for nobody");
            }
        }
        Ok(_) => {}
    }
    got
}

/// A write of the index waits for a file that is being moved.
async fn note_off_thread<T: Send + 'static>(
    data_dir: &Path,
    change: impl FnOnce(&mut PublishedIndex) -> T + Send + 'static,
) -> anyhow::Result<T> {
    let data_dir = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut told = None;
        update_published_index(&data_dir, |index| {
            told = Some(change(index));
        })?;
        told.context("the notes of shared files were not changed")
    })
    .await?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    const FILE: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    const ANN: &str = "person:local:ann";
    const BO: &str = "person:local:bo";

    /// Who of Ann and Bo may read the file.
    fn readers(dir: &Path) -> [Option<bool>; 2] {
        [ANN, BO].map(|person| may_read_here(dir, FILE, person))
    }

    /// While a file is stored for Ann, and until Home knows whether it is, it is
    /// here for nobody else. One that did not come leaves everything as it was.
    #[tokio::test]
    async fn a_file_that_comes_for_one_person_is_not_here_for_the_others() {
        for (got, after) in [
            (SharedContentGet::Local, [Some(true), Some(false)]),
            (SharedContentGet::Timeout, [Some(false); 2]),
            (SharedContentGet::NotShared, [Some(true); 2]),
        ] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path();
            assert_eq!(readers(dir), [Some(true); 2], "nobody is noted yet");
            let store = async {
                assert_eq!(readers(dir), [Some(false); 2], "it is on its way");
                Ok(got)
            };
            let done = store_for_person(dir, FILE, ANN, store).await.unwrap();
            assert_eq!(done, got);
            assert_eq!(readers(dir), after, "{got:?}");
        }
    }

    /// Ann and Bo get the same file at one time. That Bo's copy was not the right
    /// one opens Ann's to nobody while it is being stored.
    #[tokio::test]
    async fn a_wrong_copy_for_one_person_leaves_the_note_of_another_ones_copy() {
        use tokio::sync::oneshot::channel;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let ((bo_stores, bo_began), (ann_stores, ann_began)) = (channel(), channel());
        let (bo_ends, bo_ended) = channel();
        let bo = async {
            let store = async {
                bo_stores.send(()).unwrap();
                // Time enough for Ann's copy, if it does not have to wait.
                let _ = tokio::time::timeout(Duration::from_millis(500), ann_began).await;
                Ok(SharedContentGet::Mismatch)
            };
            let got = store_for_person(dir, FILE, BO, store).await;
            bo_ends.send(()).unwrap();
            got.unwrap()
        };
        let ann = async {
            bo_began.await.unwrap();
            let store = async {
                let _ = ann_stores.send(());
                bo_ended.await.unwrap();
                assert_eq!(readers(dir), [Some(false); 2], "it is on its way for Ann");
                Ok(SharedContentGet::Local)
            };
            store_for_person(dir, FILE, ANN, store).await.unwrap()
        };
        let got = tokio::join!(bo, ann);
        assert_eq!(got, (SharedContentGet::Mismatch, SharedContentGet::Local));
        assert_eq!(readers(dir), [Some(true), Some(false)]);
    }

    /// Home does not know whether Ann's copy is there. A wrong one for Bo later
    /// says nothing about it.
    #[tokio::test]
    async fn a_wrong_copy_leaves_the_note_of_an_earlier_one_that_may_be_there() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let failed = async { Err(anyhow!("the file store did not answer")) };
        assert!(store_for_person(dir, FILE, ANN, failed).await.is_err());
        let wrong = async { Ok(SharedContentGet::Mismatch) };
        store_for_person(dir, FILE, BO, wrong).await.unwrap();
        assert_eq!(readers(dir), [Some(false); 2]);
    }

    /// Nothing is stored when Home could not note for whom, and notes that
    /// cannot be read are no yes.
    #[tokio::test]
    async fn unreadable_notes_let_nobody_read_and_store_nothing() {
        let home = tempfile::tempdir().unwrap();
        break_published_index_for_test(home.path());
        assert_eq!(readers(home.path()), [None; 2]);
        let stored = std::cell::Cell::new(false);
        let store = async {
            stored.set(true);
            Ok(SharedContentGet::Local)
        };
        let got = store_for_person(home.path(), FILE, ANN, store).await;
        assert!(got.is_err() && !stored.get());
    }
}
