//! The Home that a person goes to.
//!
//! It fetches in the background, keeps what it has, and goes on after a break or
//! a restart. Nothing of it is in use before the person opens it. Then every
//! file is compared and put into its place, and the keys open the account.

use std::time::Duration;

use elastos_person_parcel::{
    digest, place, Address, AppNote, FileEntry, Head, MoveCode, Place, Receipt, Store,
};
use elastos_runtime::provider::ProviderRegistry;
use futures_util::{StreamExt as _, TryStreamExt as _};

use super::wire::Asker;
use super::*;

const SIDE: &str = "arriving";
const SCHEMA: &str = "elastos.person-move.arriving/v1";
const KEYS: &str = "keys.json";
const BEFORE: &str = "before";
const APPS: &str = "apps";
const MADE: &str = "record";
/// How many files are fetched at the same time.
const AT_ONCE: usize = 3;
/// The keys of a person: far more than any Wallet and list of contacts needs.
const MAX_KEYS_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Copying,
    /// Everything is here, also the keys. The person can open it.
    Complete,
    /// Files are on their way into their places, or the keys are being used.
    Opening,
    /// The person is here. The old Home is still to be told.
    There,
    /// The old Home knows. It may still have everything.
    Told,
    /// The old Home cleared what it had.
    Over,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arriving {
    schema: String,
    pub(crate) parcel: ParcelId,
    pub(crate) stage: Stage,
    started_at: u64,
    /// The old Home.
    home: String,
    secret: Sealed,
    /// The account that brought the code.
    by: String,
    head: Option<Signed<Head>>,
    /// Every file lies in its place. After this they are the person's again and
    /// may change.
    placed: bool,
    receipt: Option<Signed<Receipt>>,
    cleared: Option<Signed<Cleared>>,
}

impl Arriving {
    fn folder(&self, data_dir: &Path) -> PathBuf {
        folder(data_dir, SIDE, &self.parcel)
    }

    fn save(&self, data_dir: &Path) -> Result<()> {
        save(
            data_dir,
            &self.folder(data_dir),
            RECORD,
            &serde_json::to_vec_pretty(self)?,
        )
    }

    fn code(&self, data_dir: &Path) -> Result<MoveCode> {
        Ok(MoveCode {
            home: self.home.clone(),
            parcel: self.parcel.clone(),
            secret: open_secret(data_dir, &self.parcel, &self.secret)?,
        })
    }

    /// Who arrives. Only what the old Home signed says it, and only an account
    /// name that a Home gives, with the folder that belongs to it.
    pub(crate) fn person(&self) -> Result<Person> {
        let head = &self.head.as_ref().context("nothing arrived yet")?.says;
        let minted = head.person.strip_prefix("person:local:");
        ensure!(
            minted.is_some_and(
                |id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            ) && head.root
                == auth::principal_kind_localhost_root(&head.person, auth::PrincipalKind::Human),
            "the old Home names no person"
        );
        Ok(Person {
            id: head.person.clone(),
            root: head.root.clone(),
        })
    }

    fn list(&self, data_dir: &Path) -> Result<Arc<Known>> {
        let head = &self.head.as_ref().context("nothing arrived yet")?.says;
        known_list(&self.folder(data_dir), head)
    }

    /// Whose move this is: the account that brought the code, and after the files
    /// got their places the account that came.
    fn is_of(&self, person: &str) -> bool {
        self.by == person
            || self.placed
                && self
                    .head
                    .as_ref()
                    .is_some_and(|head| head.says.person == person)
    }
}

/// The latest move of this person to this Home.
pub(crate) fn of(data_dir: &Path, person: &str) -> Result<Option<Arriving>> {
    let mut all: Vec<_> = records::<Arriving>(data_dir, SIDE)?
        .into_iter()
        .filter(|arriving| arriving.is_of(person))
        .collect();
    all.sort_by_key(|arriving| (arriving.stage < Stage::There, arriving.started_at));
    Ok(all.pop())
}

impl PartialOrd for Stage {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Stage {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

pub(crate) fn of_parcel(data_dir: &Path, parcel: &ParcelId) -> Result<Arriving> {
    read(&folder(data_dir, SIDE, parcel).join(RECORD))?.context("this move is over")
}

fn update(
    data_dir: &Path,
    parcel: &ParcelId,
    change_it: impl FnOnce(&mut Arriving) -> Result<()>,
) -> Result<Arriving> {
    let _one = change();
    let mut arriving = of_parcel(data_dir, parcel)?;
    change_it(&mut arriving)?;
    arriving.save(data_dir)?;
    Ok(arriving)
}

/// Step 2: the person brings the code. The same code again goes on where it was.
pub(crate) fn bring(data_dir: &Path, person: &Person, code: &str) -> Result<Arriving> {
    let code = MoveCode::parse(code).map_err(|error| told(error.to_string()))?;
    ensure!(
        code.home != this_home(data_dir)?,
        told(say!("server.this_code_is_from_this_home_bring_it_to_the"))
    );
    crate::crypto::decode_did_key(&code.home)
        .map_err(|_| told(say!("server.this_is_not_a_complete_move_code_copy_it")))?;
    let _one = change();
    if let Some(known) = read::<Arriving>(&folder(data_dir, SIDE, &code.parcel).join(RECORD))? {
        ensure!(
            known.is_of(&person.id),
            told(say!("server.another_account_on_this_home_uses_this_code"))
        );
        return Ok(known);
    }
    // One move at a time. What an earlier code brought and nobody opened goes.
    for other in records::<Arriving>(data_dir, SIDE)? {
        if other.by != person.id || other.stage >= Stage::There {
            continue;
        }
        ensure!(
            other.stage != Stage::Opening,
            told(say!("server.this_home_is_opening_your_things_already"))
        );
        remove_folder(data_dir, SIDE, &other.parcel)?;
    }
    let arriving = Arriving {
        schema: SCHEMA.into(),
        stage: Stage::Copying,
        started_at: auth::now_ts(),
        secret: seal_secret(data_dir, &code.parcel, &code.secret)?,
        home: code.home.clone(),
        by: person.id.clone(),
        head: None,
        placed: false,
        receipt: None,
        cleared: None,
        parcel: code.parcel.clone(),
    };
    arriving.save(data_dir)?;
    Ok(arriving)
}

/// The person does not want to bring anything after all.
pub(crate) fn forget(data_dir: &Path, person: &str) -> Result<()> {
    let _one = change();
    let Some(arriving) = of(data_dir, person)? else {
        return Ok(());
    };
    ensure!(
        arriving.stage < Stage::Opening,
        told(say!("server.your_things_are_open_here_already"))
    );
    remove_folder(data_dir, SIDE, &arriving.parcel)
}

/// A person left this Home. What it noted when they came goes too.
pub(super) fn forget_person(data_dir: &Path, person: &str) -> Result<()> {
    let _one = change();
    for arriving in records::<Arriving>(data_dir, SIDE)? {
        let named = arriving
            .head
            .as_ref()
            .is_some_and(|head| head.says.person == person);
        if named || arriving.by == person {
            remove_folder(data_dir, SIDE, &arriving.parcel)?;
        }
    }
    Ok(())
}

/// What comes next for the worker.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Nothing before the person does something here.
    Rest,
    /// The old Home has to do something first.
    Wait(Duration),
}

/// How soon this Home asks whether the person finished at the old one.
const FINISHED_YET: Duration = Duration::from_secs(10);
/// How soon it asks whether the old Home was cleared.
const CLEARED_YET: Duration = Duration::from_secs(10 * 60);

/// One turn of the work on a move.
pub(crate) async fn step(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    parcel: &ParcelId,
) -> Result<Next> {
    if !enabled(data_dir) {
        return Ok(Next::Rest);
    }
    let arriving = of_parcel(data_dir, parcel)?;
    let asker = || Asker::new(data_dir, registry.clone(), &arriving.code(data_dir)?);
    match arriving.stage {
        Stage::Copying => copy(data_dir, &asker()?, &arriving).await,
        Stage::Complete | Stage::Opening | Stage::Over => Ok(Next::Rest),
        Stage::There => {
            // A stop right after the person arrived can leave them behind.
            let_go(data_dir, &arriving)?;
            let receipt = arriving.receipt.clone().context("a receipt is missing")?;
            ensure!(
                asker()?.arrived(receipt).await?,
                told(say!("server.your_old_home_has_not_noted_yet_that_you_are"))
            );
            update(data_dir, parcel, |arriving| {
                arriving.stage = Stage::Told;
                Ok(())
            })?;
            Ok(Next::Wait(CLEARED_YET))
        }
        Stage::Told => {
            let Some(note) = asker()?.cleared().await? else {
                return Ok(Next::Wait(CLEARED_YET));
            };
            update(data_dir, parcel, |arriving| {
                arriving.cleared = Some(note);
                arriving.stage = Stage::Over;
                Ok(())
            })?;
            Ok(Next::Rest)
        }
    }
}

async fn copy(data_dir: &Path, asker: &Asker, arriving: &Arriving) -> Result<Next> {
    let head = asker.head().await?;
    let arriving = if arriving.head.as_ref() == Some(&head) {
        arriving.clone()
    } else {
        next_round(data_dir, asker, arriving, head).await?
    };
    let list = arriving.list(data_dir)?;
    let dir = arriving.folder(data_dir);
    let store = Arc::new(Store::open(&dir)?);
    let missing: Vec<FileEntry> = {
        let (store, list) = (store.clone(), list.clone());
        blocking(move || Ok(store.missing(&list.list).into_iter().cloned().collect())).await?
    };
    futures_util::stream::iter(missing)
        .map(|file| fetch(asker, store.clone(), file))
        .buffer_unordered(AT_ONCE)
        .try_collect::<Vec<()>>()
        .await?;
    let head = &arriving.head.as_ref().context("nothing arrived yet")?.says;
    let all_here = {
        let (store, list) = (store.clone(), list.clone());
        blocking(move || store.all_here(&list.list)).await?
    };
    let (Some((keys, bytes)), true) = (&head.keys, all_here) else {
        return Ok(Next::Wait(FINISHED_YET));
    };
    ensure!(*bytes <= MAX_KEYS_BYTES, "the old Home gives too many keys");
    let keys = asker.whole("keys", keys, *bytes).await?;
    let sealed = Sealed::seal(data_dir, &keys_about(&arriving.parcel), &keys)?;
    save(data_dir, &dir, KEYS, &serde_json::to_vec(&sealed)?)?;
    let same = arriving.head.clone();
    update(data_dir, &arriving.parcel, |arriving| {
        ensure!(arriving.head == same, "another round began");
        arriving.stage = Stage::Complete;
        Ok(())
    })?;
    Ok(Next::Rest)
}

fn keys_about(parcel: &ParcelId) -> String {
    format!("elastos.person-move.arrived-keys/{}", parcel.as_str())
}

/// The old Home has another list than before.
async fn next_round(
    data_dir: &Path,
    asker: &Asker,
    arriving: &Arriving,
    head: Signed<Head>,
) -> Result<Arriving> {
    if let Some(known) = &arriving.head {
        ensure!(
            head.says.round > known.says.round
                && head.says.person == known.says.person
                && head.says.root == known.says.root,
            "the old Home answered about somebody else"
        );
    }
    let bytes = asker
        .whole("list", &head.says.list, head.says.list_bytes)
        .await?;
    let list = List::read(&bytes, &head.says)?;
    let dir = arriving.folder(data_dir);
    let earlier = arriving
        .head
        .is_some()
        .then(|| arriving.list(data_dir))
        .transpose()?;
    let names = Arriving {
        head: Some(head.clone()),
        ..arriving.clone()
    };
    names.person()?;
    let data = data_dir.to_path_buf();
    blocking(move || {
        if mixes_up_names(&dir)? {
            if let Some((one, two)) = list.names_alike().first() {
                return Err(told(format!(
                    say!("server.this_computer_cannot_keep_one_and_two_apart"),
                    one = format_args!("{:?}", one),
                    two = format_args!("{:?}", two)
                )));
            }
        }
        let store = Store::open(&dir)?;
        if let Some(earlier) = &earlier {
            for file in store.missing(&list) {
                store.take_from_earlier(file, &earlier.list)?;
            }
            store.keep_only(&[&list])?;
        }
        // Equal files travel once, and each gets its own place in the end.
        let needed = list.bytes().saturating_sub(store.progress(&list).0);
        let (_, free) = crate::install_transaction::disk_space(&dir)?;
        elastos_common::require_free_space(free, u128::from(needed))?;
        save(&data, &dir, &list_name(list.round), &bytes)
    })
    .await?;
    let before = arriving.head.as_ref().map(|head| head.says.round);
    let arriving = update(data_dir, &arriving.parcel, |arriving| {
        ensure!(
            arriving.stage == Stage::Copying,
            "this move went on already"
        );
        arriving.head = Some(head);
        Ok(())
    })?;
    if let Some(before) = before {
        let dir = arriving.folder(data_dir);
        elastos_common::owned_removal::remove_owned(&dir, Path::new(&list_name(before)), None)?;
    }
    Ok(arriving)
}

/// Whether this disk takes `a` and `A` for the same name.
fn mixes_up_names(dir: &Path) -> Result<bool> {
    // The record of the move lies there under its small name.
    Ok(std::fs::symlink_metadata(dir.join(RECORD.to_uppercase())).is_ok())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// Fetches one file, or as much of it as the old Home still has unchanged.
async fn fetch(asker: &Asker, store: Arc<Store>, file: FileEntry) -> Result<()> {
    if file.bytes == 0 {
        return blocking(move || store.put_empty(&file)).await;
    }
    let file = Arc::new(file);
    for index in store.next_piece(&file)..file.piece_count() {
        let address = Address {
            of: "file",
            digest: &file.digest,
            index,
        };
        let Some(piece) = asker.piece(address).await? else {
            return Ok(());
        };
        let (store, file) = (store.clone(), file.clone());
        blocking(move || store.put(&file, index, &piece)).await?;
    }
    Ok(())
}

/// The keys that came last. They open the person's files and Wallet.
pub(crate) fn keys(data_dir: &Path, arriving: &Arriving) -> Result<Keys> {
    ensure!(
        matches!(arriving.stage, Stage::Complete | Stage::Opening),
        told(say!("server.your_things_are_not_complete_yet"))
    );
    let head = &arriving.head.as_ref().context("nothing arrived yet")?.says;
    let sealed: Sealed =
        read(&arriving.folder(data_dir).join(KEYS))?.context("the keys of a move are gone")?;
    let keys = sealed.open(data_dir, &keys_about(&arriving.parcel))?;
    ensure!(
        head.keys
            .as_ref()
            .is_some_and(|(known, _)| *known == digest(&keys)),
        "the keys belong to another list"
    );
    Ok(Keys(keys))
}

/// Step 4 begins: every file is compared with the list and gets its place. The
/// caller has checked that the keys may open this account here.
///
/// A folder of the same person can be here from an earlier stay. It is set
/// aside, never removed and never mixed with what comes.
pub(crate) fn put_into_place(data_dir: &Path, parcel: &ParcelId) -> Result<()> {
    let _nobody_writes = auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    // Read only now: another window can have done all of this a moment ago.
    let arriving = of_parcel(data_dir, parcel)?;
    if arriving.placed {
        return Ok(());
    }
    let person = arriving.person()?;
    let list = arriving.list(data_dir)?;
    let dir = arriving.folder(data_dir);
    let own = person.folder(data_dir)?;
    let documents = crate::documents::records_folder(data_dir)?;
    if arriving.stage == Stage::Complete {
        set_aside(data_dir, &own, &dir.join(BEFORE).join("folder"))?;
        for (did, folder) in crate::documents::records_of(data_dir, &person.id)? {
            set_aside(
                data_dir,
                &folder,
                &dir.join(BEFORE).join("documents").join(did),
            )?;
        }
        // Also what a run before this one set aside.
        let before = dir.join(BEFORE);
        let users = own.parent().context("a person has a folder under Users")?;
        on_the_disk(
            data_dir,
            &[&before.join("documents"), &before, users, &documents],
        )?;
        update(data_dir, &arriving.parcel, |arriving| {
            arriving.stage = Stage::Opening;
            Ok(())
        })?;
    }
    auth::create_owner_only_dir_all(data_dir, &own)?;
    auth::create_owner_only_dir_all(data_dir, &documents)?;
    place(&Store::open(&dir)?, &list.list, data_dir, &|place, path| {
        Ok(match place {
            Place::Person => own.join(path),
            Place::Documents => documents.join(path),
            Place::App => dir.join(APPS).join(path),
            Place::Record => dir.join(MADE).join(path),
        })
    })?;
    update(data_dir, &arriving.parcel, |arriving| {
        arriving.placed = true;
        Ok(())
    })?;
    Ok(())
}

/// Brings the names in these folders, and the folders themselves, to the disk.
/// The record of a move says that a step is done only after this.
fn on_the_disk(data_dir: &Path, folders: &[&Path]) -> Result<()> {
    for folder in folders {
        if folder.is_dir() {
            elastos_common::durable_file::confirm(data_dir, &folder.join("any"))
                .with_context(|| folder.display().to_string())?;
        }
    }
    Ok(())
}

fn set_aside(data_dir: &Path, from: &Path, to: &Path) -> Result<()> {
    if std::fs::symlink_metadata(from).is_err() {
        return Ok(());
    }
    let folder = to.parent().context("a folder has a place")?;
    auth::create_owner_only_dir_all(data_dir, folder)?;
    std::fs::rename(from, to).with_context(|| format!("{} was not set aside", from.display()))
}

/// Step 4 ends: the account is open here. This Home signs what it got, and lets
/// go of the keys that travelled.
pub(crate) fn is_there(data_dir: &Path, arriving: &Arriving, keys: &Keys) -> Result<()> {
    let person = arriving.person()?;
    keep_history(data_dir, arriving, &person, keys)?;
    let head = &arriving.head.as_ref().context("nothing arrived yet")?.says;
    let receipt = Receipt::for_head(head, &this_home(data_dir)?, auth::now_ts());
    let receipt = Signed::sign(data_dir, RECEIPT_DOMAIN, receipt)?;
    leaving::is_back(data_dir, &person.id)?;
    update(data_dir, &arriving.parcel, |arriving| {
        ensure!(arriving.placed, "the files are not in their places");
        arriving.receipt = Some(receipt);
        arriving.stage = Stage::There;
        Ok(())
    })?;
    let_go(data_dir, arriving)
}

/// The keys that travelled, and what nobody needs beside the person's folder.
fn let_go(data_dir: &Path, arriving: &Arriving) -> Result<()> {
    let dir = arriving.folder(data_dir);
    for name in [KEYS, MADE, "files"] {
        elastos_common::owned_removal::remove_owned(&dir, Path::new(name), None)?;
    }
    Ok(())
}

/// What the old Home and its Wallet wrote down about the person is theirs. It
/// gets a place in their own folder, sealed with their own key, and goes with
/// them from now on.
fn keep_history(data_dir: &Path, arriving: &Arriving, person: &Person, keys: &Keys) -> Result<()> {
    let record = arriving
        .folder(data_dir)
        .join(MADE)
        .join("home-record.json");
    let history = [
        ("home-record.json", std::fs::read(&record)?),
        ("payments.json", keys.payments()?.to_vec()),
    ];
    let folder = format!(".AppData/ElastOS/History/{}", arriving.parcel.as_str());
    let kept = person.folder(data_dir)?.join(&folder);
    auth::create_owner_only_dir_all(data_dir, &kept)?;
    for (name, bytes) in history {
        let path = kept.join(name);
        let name = format!("{folder}/{name}");
        auth::write_principal_root_object(
            data_dir,
            &person.id,
            &person.root,
            &format!("{}/{name}", person.root),
            &path,
            &bytes,
        )?;
    }
    // What it was made from is let go next.
    on_the_disk(data_dir, &[&kept])
}

/// The programs of apps that came with this person, and what they were.
pub(super) fn brought_apps(data_dir: &Path, person: &str) -> Result<Vec<(AppNote, PathBuf)>> {
    let mut all = Vec::new();
    for arriving in records::<Arriving>(data_dir, SIDE)? {
        if !arriving.is_of(person) || arriving.stage < Stage::There {
            continue;
        }
        for app in &arriving.list(data_dir)?.list.apps {
            let program = arriving.folder(data_dir).join(APPS).join(&app.cid);
            if program.is_dir() {
                all.push((app.clone(), program));
            }
        }
    }
    Ok(all)
}

/// The moves that a worker is busy with, and what wakes it.
type Workers = BTreeMap<(PathBuf, ParcelId), Arc<Worker>>;
static WORKERS: LazyLock<Mutex<Workers>> = LazyLock::new(Default::default);

#[derive(Default)]
struct Worker {
    wake: tokio::sync::Notify,
    problem: Mutex<Option<String>>,
}

fn worker(data_dir: &Path, parcel: &ParcelId) -> Option<Arc<Worker>> {
    let workers = WORKERS.lock().unwrap_or_else(PoisonError::into_inner);
    workers
        .get(&(data_dir.to_path_buf(), parcel.clone()))
        .cloned()
}

/// Works on this move in the background until the person has to do something.
/// When a worker is there already, it looks again now.
pub(crate) fn work(data_dir: &Path, registry: &Arc<ProviderRegistry>, parcel: &ParcelId) {
    let who = (data_dir.to_path_buf(), parcel.clone());
    let worker = {
        let mut workers = WORKERS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(worker) = workers.get(&who) {
            worker.wake.notify_one();
            return;
        }
        let worker = Arc::new(Worker::default());
        workers.insert(who.clone(), worker.clone());
        worker
    };
    let registry = Arc::downgrade(registry);
    tokio::spawn(async move {
        const SOONEST: Duration = Duration::from_secs(5);
        const LATEST: Duration = Duration::from_secs(5 * 60);
        let mut again = SOONEST;
        loop {
            let Some(registry) = registry.upgrade() else {
                break;
            };
            let next = step(&who.0, &registry, &who.1).await;
            drop(registry);
            let problem = next.as_ref().err().map(words);
            *worker
                .problem
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = problem;
            let wait = match next {
                Ok(Next::Rest) => break,
                Ok(Next::Wait(wait)) => {
                    again = SOONEST;
                    wait
                }
                // The code is worth nothing any more, or the move is gone.
                Err(_) if of_parcel(&who.0, &who.1).is_err() => break,
                Err(_) => {
                    again = (again * 2).min(LATEST);
                    again
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = worker.wake.notified() => {}
            }
        }
        let mut workers = WORKERS.lock().unwrap_or_else(PoisonError::into_inner);
        workers.remove(&who);
    });
}

/// Turns moving off here and waits until nobody works on this move any more.
#[cfg(test)]
pub(crate) async fn end_work_for_test(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    parcel: &ParcelId,
) {
    crate::config_file::update(data_dir, |config| {
        config.insert(super::SWITCH.into(), toml::Value::Boolean(false));
        Ok(())
    })
    .unwrap();
    // Whoever sleeps wakes up, sees that it is off, and ends.
    work(data_dir, registry, parcel);
    let ended = async {
        while worker(data_dir, parcel).is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(60), ended).await;
    ended.expect("the work on this move ends");
}

/// At the start of Home: goes on with every move that is not over.
pub(super) fn go_on(data_dir: &Path, registry: &Arc<ProviderRegistry>) {
    if !enabled(data_dir) {
        return;
    }
    match records::<Arriving>(data_dir, SIDE) {
        Ok(all) => {
            for arriving in all {
                if arriving.stage != Stage::Over {
                    work(data_dir, registry, &arriving.parcel);
                }
            }
        }
        Err(error) => tracing::warn!("Home cannot look for moves to go on with: {error:#}"),
    }
}

/// For the page of the person who arrives.
pub(crate) fn view(data_dir: &Path, person: &str) -> Result<serde_json::Value> {
    // A record and the list that it names, also while the next round begins.
    let (arriving, list) = {
        let _one = change();
        let Some(arriving) = of(data_dir, person)? else {
            return Ok(serde_json::Value::Null);
        };
        let list = arriving.head.is_some().then(|| arriving.list(data_dir));
        (arriving, list.transpose()?)
    };
    let dir = arriving.folder(data_dir);
    let problem = worker(data_dir, &arriving.parcel).and_then(|worker| {
        let problem = worker.problem.lock();
        problem.unwrap_or_else(PoisonError::into_inner).clone()
    });
    let mut view = serde_json::json!({
        "stage": arriving.stage,
        "started_at": arriving.started_at,
        "problem": problem,
        "before": dir.join(BEFORE).is_dir(),
        "cleared": arriving.cleared.as_ref().map(|note| &note.says),
    });
    if let (Some(head), Some(list)) = (&arriving.head, &list) {
        let list = &list.list;
        let (here, all) = if arriving.stage == Stage::Copying {
            Store::open(&dir)?.progress(list)
        } else {
            (list.bytes(), list.bytes())
        };
        view["files"] = head.says.files.into();
        view["here"] = here.into();
        view["all"] = all.into();
        view["last"] = head.says.last.into();
        view["stays"] = serde_json::to_value(&list.stays)?;
        view["apps"] = serde_json::to_value(&list.apps)?;
    }
    Ok(view)
}
