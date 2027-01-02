//! Home owns a single admitted worker from Ready through reaped exit.
use std::{
    fs::OpenOptions,
    future::Future,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::running_executable::sha256_of;
use crate::worker_resident::StartFailure;
#[cfg(test)]
use crate::worker_resident::TestStop;
use crate::worker_resident::{drive, Resident};
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::Outcome;
use elastos_common::worker_load::{
    app::{is_app_frame, unpack, Assembly, Program},
    body_length, Admitted, Load, Loaded, MadeFor, MAX_CHUNK_BYTES, MAX_LOAD_BYTES, MAX_TOTAL_BYTES,
};
use elastos_common::{CapsuleManifest, ProviderAuthority};
use elastos_compute::providers::{
    AppPreparer, ComponentProvider, DriverCause, WorkerJob, WorkerLauncher, WorkerStart,
    LINKED_INTERFACES, PAID_INTERFACE,
};
use elastos_runtime::provider::{
    bridge::{BridgeError, WorkerChannel},
    CheckedExecutable, Confined, ProviderBridge,
};
use futures_util::future::Either;
use rand::RngCore;
use tokio::sync::oneshot;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{timeout_at, Instant},
};

mod stored;
pub(super) use stored::StoredProgram;

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) async fn load(home: PathBuf, bytes: Vec<u8>) -> Result<Loaded> {
    load_only(spawn(&home, &admit(&home)?, bytes, None).await?)
}

#[cfg(test)]
fn load_only(reply: Either<Loaded, Outcome>) -> Result<Loaded> {
    match reply {
        Either::Left(receipt) => Ok(receipt),
        Either::Right(_) => anyhow::bail!("unexpected resident"),
    }
}

type Completion = Result<Either<Loaded, Outcome>>;
type Exit = watch::Receiver<Option<i32>>;

pub(super) fn resident_result(result: Completion) -> std::result::Result<Outcome, DriverCause> {
    match result {
        Ok(Either::Right(outcome)) => Ok(outcome),
        Ok(Either::Left(_)) => Err(DriverCause::LostChild),
        Err(err) => {
            if let Some(StartFailure(outcome)) = err.downcast_ref() {
                return Ok(*outcome);
            }
            Err(err
                .chain()
                .find_map(|cause| cause.downcast_ref::<DriverCause>().cloned())
                .unwrap_or_else(|| DriverCause::Failed(err.to_string())))
        }
    }
}

const WORKER: &str = "elastos-component-worker";

mod answers;
mod begun;
pub(crate) use answers::{Answered, Answers, Kind as AnswerKind};

/// The provider each of this Home's Runtimes uses for its apps.
pub fn app_provider(home: &Path) -> ComponentProvider {
    Arc::new(Workers::new(home)).provider()
}

/// The workers that programs of other people run in which answer questions: the
/// rules of WebSpaces, and parts that describe themselves.
/// With `preview` a developer's own worker may do it, as for a preview.
pub(crate) fn answering_workers(home: &Path, preview: bool) -> Arc<Workers> {
    Arc::new(match preview {
        true => Workers::for_preview(home),
        false => Workers::new(home),
    })
}

/// The provider a preview uses. An installed Home keeps the signed worker.
/// A developer with no trusted source runs the worker that belongs to this
/// program, and those bytes are the ones the start checks.
pub fn preview_provider(home: &Path, store: &Path) -> ComponentProvider {
    let mut workers = Workers::for_preview(home);
    workers.preview_store = Some(store.to_owned());
    Arc::new(workers).provider()
}

/// A program compiled from one app, as its worker handed it over.
#[derive(Clone)]
pub(super) struct Made {
    pub app: MadeFor,
    /// The worker program that compiled it. Only the same one loads it.
    worker: String,
    /// Noted when it arrived. The app's worker checks it before it loads.
    pub digest: [u8; 32],
    pub program: StoredProgram,
    /// It is kept like any other, so that each press is refused at once.
    too_large: bool,
}

/// Prepared programs are held for this run of Home only, up to these limits.
/// What does not fit is compiled when its app is opened.
pub(super) const KEPT_APPS: usize = 32;
pub(super) const KEPT_BYTES: usize = 64 * 1024 * 1024;

/// The workers of one Home, and the programs prepared for its apps. Home holds
/// those programs as plain bytes (`stored`). It never loads or runs one.
pub(crate) struct Workers {
    home: PathBuf,
    preview: bool,
    preview_store: Option<PathBuf>,
    /// Each with the folder it was prepared for, or none yet after a press that
    /// came before the preparing.
    pub kept: Mutex<Vec<(Option<PathBuf>, Arc<Made>)>>,
    /// The worker that a press has begun.
    begun: Arc<begun::Begun>,
    /// The one checked copy of the worker that these workers start from.
    #[cfg(target_os = "macos")]
    copy: Arc<elastos_runtime::provider::CheckedCopy>,
}

/// The worker copy of each Home of this process. A Runtime that ends does not drop all it
/// holds, so the program's end removes them by name.
#[cfg(target_os = "macos")]
static COPIES: Mutex<
    Vec<(
        PathBuf,
        std::sync::Weak<elastos_runtime::provider::CheckedCopy>,
    )>,
> = Mutex::new(Vec::new());

/// Called once, when nothing starts an app any more.
#[cfg(target_os = "macos")]
pub fn end_copies() {
    let mut copies = COPIES.lock().unwrap_or_else(|err| err.into_inner());
    for copy in copies.drain(..).filter_map(|(_, copy)| copy.upgrade()) {
        copy.end();
    }
}

impl Workers {
    pub fn new(home: &Path) -> Self {
        #[cfg(target_os = "macos")]
        let copy = {
            let mut copies = COPIES.lock().unwrap_or_else(|err| err.into_inner());
            copies.retain(|(_, copy)| copy.strong_count() > 0);
            let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
            let same = copies.iter().find(|(of, _)| *of == home);
            same.and_then(|(_, copy)| copy.upgrade())
                .unwrap_or_else(|| {
                    let copy = Arc::default();
                    copies.push((home, Arc::downgrade(&copy)));
                    copy
                })
        };
        Self {
            home: home.to_path_buf(),
            preview: false,
            preview_store: None,
            kept: Mutex::default(),
            begun: Arc::default(),
            #[cfg(target_os = "macos")]
            copy,
        }
    }

    fn for_preview(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            preview: true,
            preview_store: None,
            kept: Mutex::default(),
            begun: Arc::default(),
            #[cfg(target_os = "macos")]
            copy: Arc::default(),
        }
    }

    pub fn provider(self: Arc<Self>) -> ComponentProvider {
        ComponentProvider::in_workers(self.launcher()).preparing(self)
    }

    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub fn has_begun_worker(&self) -> bool {
        self.begun.waits()
    }

    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub async fn begun_of(&self, pin: &str) -> Option<Confined> {
        self.begun.claim()?.ready(pin).await
    }

    /// Every app of this Home runs in a process this returns. The worker is
    /// named by the release before the app is accepted, and its bytes are
    /// checked when they start. There is no other way to run an app.
    fn launcher(self: &Arc<Self>) -> WorkerLauncher {
        let workers = self.clone();
        Arc::new(move |app: &[u8], manifest: &CapsuleManifest| {
            let workers = workers.clone();
            let mut provided = LINKED_INTERFACES.to_vec();
            // The worker gives the proof only to an app that names a paid item.
            provided.extend(manifest.access.as_ref().map(|_| PAID_INTERFACE));
            // And the command set only to one that pins it.
            use elastos_common::command_set;
            if manifest.wit_interfaces.contains_key(command_set::PIN) {
                provided.extend(command_set::INTERFACES);
            }
            let missing = crate::component::interface_outside(app, &provided);
            Box::pin(async move {
                if let Some(name) = missing {
                    return Err(format!(
                        "it needs {name}, which that process does not provide"
                    ));
                }
                let worker = workers.worker().await?;
                let begun = workers.begun.claim();
                let start: WorkerStart = Box::new(move |job: WorkerJob| {
                    Box::pin(async move {
                        let resident = Resident {
                            manifest: job.manifest,
                            ready: job.ready,
                            stop: job.stop,
                            order: job.order,
                            bus: Some(job.bus),
                            made: None,
                            start_by: None,
                            #[cfg(test)]
                            mode: TestStop::Cooperate,
                            #[cfg(test)]
                            run_sent: None,
                        };
                        let run = workers.run_app(begun, &worker, job.bytes, resident);
                        resident_result(run.await)
                    })
                });
                Ok(start)
            })
        })
    }

    async fn worker(&self) -> std::result::Result<(CheckedExecutable, String), String> {
        let home = self.home.clone();
        let preview = self.preview;
        let store = self.preview_store.clone();
        let pinned = tokio::task::spawn_blocking(move || {
            if preview {
                Self::pinned_preview_worker(&home, store.as_deref(), PREVIEW_WORKER)
            } else {
                pinned_worker(&home)
            }
        })
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"));
        // A preview has no Home of its own that would remove the copy.
        #[cfg(target_os = "macos")]
        let pinned = match self.preview {
            true => pinned,
            false => pinned.map(|(worker, pin)| (worker.with_checked_copy(&self.copy), pin)),
        };
        pinned
    }

    /// The program made from this app by this worker. A prepared app takes it
    /// for its folder, if a press left it here before.
    fn find(&self, app: &str, worker: &str, folder: Option<&Path>) -> Option<Arc<Made>> {
        let mut kept = self.kept.lock().expect("prepared apps");
        let same = |made: &Made| made.app.app == app && made.worker == worker;
        let (place, made) = kept.iter_mut().find(|(_, made)| same(made))?;
        if place.is_none() {
            *place = folder.map(Path::to_owned);
        }
        Some(made.clone())
    }

    /// The bytes of a kept program. One that cannot be read is kept no longer.
    async fn read(&self, made: Arc<Made>) -> Option<(Arc<Made>, Vec<u8>)> {
        let program = made.program.clone();
        let read = tokio::task::spawn_blocking(move || program.read()).await;
        match read {
            Ok(Ok(program)) => Some((made, program)),
            why => {
                let why = why.map(|read| read.err());
                tracing::warn!(?why, "a prepared app cannot be read and is compiled again");
                let mut kept = self.kept.lock().expect("prepared apps");
                kept.retain(|(_, other)| !Arc::ptr_eq(other, &made));
                None
            }
        }
    }

    /// Whether one more program may be kept, as far as is known before it is
    /// made.
    fn has_room(&self) -> bool {
        let kept = self.kept.lock().expect("prepared apps");
        kept.len() < KEPT_APPS && held(&kept) < KEPT_BYTES
    }

    fn hold(&self, folder: Option<PathBuf>, made: Arc<Made>) {
        let mut kept = self.kept.lock().expect("prepared apps");
        if kept.len() < KEPT_APPS && held(&kept) + made.program.len() <= KEPT_BYTES {
            kept.push((folder, made));
        }
    }

    /// Runs one app in a worker of its own. That worker does not compile: it
    /// loads the program kept for this app, or one that another worker makes
    /// now. The two together have the time that one start always had. While the
    /// app runs, only the digest of its program stays here.
    pub(super) async fn run_app(
        &self,
        begun: Option<begun::Claimed>,
        worker: &(CheckedExecutable, String),
        app: Vec<u8>,
        mut resident: Resident,
    ) -> Completion {
        let start_by = Instant::now() + EXCHANGE;
        let name = digest_of(&app);
        let kept = match self.find(&name, &worker.1, None) {
            Some(made) => self.read(made).await,
            None => None,
        };
        let made_now = kept.is_none();
        let (made, program) = match kept {
            Some(kept) => kept,
            None => {
                let manifest = resident.manifest.clone();
                let bus = resident.bus.as_ref().context("an app has a bus")?;
                let source = bus.source(&app)?;
                let made = tokio::select! {
                    biased;
                    _ = &mut resident.stop => return Err(resident.stopped_before_run()),
                    made = compile(&self.home, worker, &name, source, &manifest, start_by) => made?,
                };
                let (made, program) = match made {
                    Either::Left((made, program)) => (Arc::new(made), program),
                    Either::Right(outcome) => return Ok(Either::Right(outcome)),
                };
                if manifest.agent.is_none() {
                    // The app was opened too early. Preparing it takes this one.
                    self.hold(None, made.clone());
                }
                (made, program)
            }
        };
        drop(app);
        if let Some(bus) = &resident.bus {
            crate::speed::note_compiled(&bus.opening_id(), made_now);
        }
        ensure!(
            !made.too_large,
            "app_too_large: this app is too large to open; its program is over {} MiB",
            MAX_LOAD_BYTES / 1024 / 1024
        );
        let digest = made.digest;
        resident.made = Some((made.app.clone(), digest));
        resident.start_by = Some(start_by);
        drop(made);
        let work = Work::Run(Box::new(resident));
        let begun = begun.map(|begun| (begun, worker.1.as_str()));
        let end = spawn_in(begun, &self.home, &worker.0, program, work).await;
        // On a slow computer making it can take nearly all the time. It stays then,
        // so that the next press has the whole time to open it.
        let cut_short = made_now && Instant::now() >= start_by;
        if !cut_short && end.as_ref().is_err_and(|err| !err.is::<StartFailure>()) {
            // It may be the program's fault. The next press compiles again.
            let mut kept = self.kept.lock().expect("prepared apps");
            kept.retain(|(_, made)| made.digest != digest);
        }
        end
    }
}

fn held(kept: &[(Option<PathBuf>, Arc<Made>)]) -> usize {
    kept.iter().map(|(_, made)| made.program.len()).sum()
}

impl AppPreparer for Workers {
    fn prepare(
        self: Arc<Self>,
        folder: PathBuf,
        app: [u8; 32],
        source: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>> {
        Box::pin(async move {
            let worker = self.worker().await?;
            let app = hex::encode(app);
            if self.find(&app, &worker.1, Some(&folder)).is_some() {
                return Ok(());
            }
            // The folder has another app now, or there is another worker.
            self.keep(&|kept| kept != Some(folder.as_path()));
            if !self.has_room() {
                return Ok(());
            }
            let end = Instant::now() + EXCHANGE;
            let made = compile(&self.home, &worker, &app, source, &manifest, end).await;
            let Either::Left((made, _)) = made.map_err(|err| format!("{err:#}"))? else {
                return Err("no compiler takes it".into());
            };
            self.hold(Some(folder), Arc::new(made));
            Ok(())
        })
    }

    fn keep(&self, folder: &dyn Fn(Option<&Path>) -> bool) {
        let mut kept = self.kept.lock().expect("prepared apps");
        kept.retain(|(path, _)| folder(path.as_deref()));
    }

    fn expect(self: Arc<Self>) -> Option<Box<dyn Send + Sync>> {
        let begun = self.begun.clone();
        let start = async move {
            let (worker, pin) = self.worker().await.map_err(anyhow::Error::msg)?;
            Ok((confined(&self.home, &worker).await?, pin))
        };
        begun.begin(start)
    }
}

fn digest_of(bytes: &[u8]) -> String {
    hex::encode(sha256_of(bytes))
}

/// Has one worker compile one app with its parts. It ends with its answer.
async fn compile(
    home: &Path,
    worker: &(CheckedExecutable, String),
    wanted: &str,
    source: Vec<u8>,
    manifest: &CapsuleManifest,
    end: Instant,
) -> Result<Either<(Made, Vec<u8>), Outcome>> {
    let (answer, program) = oneshot::channel();
    let work = Work::Compile(Box::new(manifest.clone()), answer, end);
    let done = spawn(home, &worker.0, source, work).await;
    let stopped = |err: anyhow::Error| {
        let why = format!("{err:#}");
        if why.contains("app_worker_unavailable") {
            return anyhow::anyhow!(why);
        }
        tracing::warn!(%why, "the program that compiles an app stopped");
        anyhow::anyhow!("app_not_prepared: the program that compiles this app stopped: {why}")
    };
    match done.map_err(stopped)? {
        Either::Right(outcome) => Ok(Either::Right(outcome)),
        Either::Left(_) => {
            let program = program.await?;
            // Only its head is read here. A copy of all of it would be as
            // large as the app.
            let size = program
                .first_chunk::<4>()
                .map_or(0, |size| u32::from_be_bytes(*size));
            let head = program.len().min((size as usize).saturating_add(4));
            let (made, _): (Program, _) = unpack(program[..head].to_vec())?;
            let (app, too_large) = (made.made, made.too_large);
            ensure!(app.app == wanted, "a program was compiled from another app");
            let made = Made {
                app,
                worker: worker.1.clone(),
                digest: sha256_of(&program),
                program: StoredProgram::keep(home, &program),
                too_large,
            };
            Ok(Either::Left((made, program)))
        }
    }
}

/// The installed worker, pinned to the digest this Home's signed release
/// names. It is not a provider: it has no manifest and no rights to read.
pub(super) fn pinned_worker(home: &Path) -> Result<(CheckedExecutable, String)> {
    let path = home.join("bin").join(WORKER);
    ensure!(
        path.is_file(),
        "{WORKER} is not installed. Run `elastos setup` again"
    );
    // The bytes are checked once, when they are held for the start.
    // A source Home's second Runtime has no word of its own on this: the Home
    // that started it does.
    let owner = match crate::setup::installed_release_source(home)? {
        Some(_) => home.to_path_buf(),
        None => crate::runtime::shared_home_bundle_and_trust_dir(home),
    };
    let pin = match crate::setup::installed_component_digest(&owner, WORKER, &path)? {
        Some(signed) => signed,
        // A source Home with dev_mode = true has no signed release. The bytes
        // found now are pinned, and the process is confined all the same.
        None => format!("sha256:{}", digest_of(&std::fs::read(&path)?)),
    };
    let checked = CheckedExecutable::pinned(&path, &pin).map_err(anyhow::Error::msg)?;
    Ok((checked.with_home_data_dir(home), pin))
}

/// Installed native files are read up to this many bytes.
const PREVIEW_WORKER_MAX_BYTES: u64 = 512 << 20;
// Packed by build.rs, and empty in a source build. One place in the program
// for all who use it. A constant this large is copied into each use.
static PREVIEW_WORKER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/preview-worker"));

struct HeldPreviewWorker {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Workers {
    /// An installed Home keeps its signed worker. A standalone preview can
    /// use the worker embedded in elastos before setup installs components,
    /// or when no trusted source and no external copy exist.
    /// Every start checks the selected bytes and runs a private copy.
    fn pinned_preview_worker(
        home: &Path,
        store: Option<&Path>,
        packed: &[u8],
    ) -> Result<(CheckedExecutable, String)> {
        let installed = home.join("bin").join(WORKER);
        if crate::setup::installed_release_source(home)?.is_some() {
            if let Some(store) = store.filter(|_| !packed.is_empty()) {
                if path_absent(&home.join("components.json"))? && path_absent(&installed)? {
                    return embedded_preview_worker(home, store, packed);
                }
            }
            return pinned_worker(home);
        }
        let beside = worker_beside_program()?;
        let held = match (beside, held_preview_worker(&installed)?) {
            (Some(beside), Some(installed)) => {
                ensure!(
                    beside.bytes == installed.bytes,
                    "the app worker beside this program differs from the copy in the data folder"
                );
                installed
            }
            (Some(beside), None) => beside,
            (None, Some(installed)) => installed,
            (None, None) => {
                // Only a standalone app preview owns a store. Its normal stop
                // and crash recovery both remove the extracted worker with it.
                let Some(store) = store.filter(|_| !packed.is_empty()) else {
                    anyhow::bail!(
                        "{WORKER} is not beside this program and is not in the data folder"
                    )
                };
                return embedded_preview_worker(home, store, packed);
            }
        };
        preview_pin(home, &held.path, &held.bytes)
    }
}

fn path_absent(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(err) => Err(err.into()),
    }
}

fn embedded_preview_worker(
    home: &Path,
    store: &Path,
    packed: &[u8],
) -> Result<(CheckedExecutable, String)> {
    let mut bytes = Vec::new();
    let unpacked = flate2::read::GzDecoder::new(packed);
    std::io::Read::take(unpacked, PREVIEW_WORKER_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= PREVIEW_WORKER_MAX_BYTES,
        "{WORKER} is larger than an installed file may be"
    );
    let path = store.join(WORKER);
    // Publish complete bytes once. Replacing a concurrent winner
    // would change its inode during verification at spawn.
    if !path.try_exists()? {
        let mut file = tempfile::NamedTempFile::new_in(store)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.as_file().sync_all()?;
        if let Err(err) = file.persist_noclobber(&path) {
            if err.error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(err.error.into());
            }
        }
    }
    preview_pin(home, &path, &bytes)
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn pinned_preview_worker(home: &Path) -> Result<(CheckedExecutable, String)> {
    Workers::pinned_preview_worker(home, None, PREVIEW_WORKER)
}

fn preview_pin(home: &Path, path: &Path, bytes: &[u8]) -> Result<(CheckedExecutable, String)> {
    let pin = format!("sha256:{}", digest_of(bytes));
    let checked = CheckedExecutable::pinned(path, &pin).map_err(anyhow::Error::msg)?;
    let checked = checked.with_home_data_dir(home).require_private_copy();
    Ok((checked, pin))
}

fn worker_beside_program() -> Result<Option<HeldPreviewWorker>> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("this program's real path cannot be taken"))?;
    let folder = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("this program has no folder"))?;
    held_preview_worker(&folder.join(WORKER))
}

fn preview_owner_ok(uid: u32) -> bool {
    uid == 0 || uid == unsafe { libc::geteuid() }
}

struct PreviewWorkerFacts {
    is_file: bool,
    nlink: u64,
    uid: u32,
    mode: u32,
    len: u64,
    folder_is_dir: bool,
    folder_uid: u32,
    folder_mode: u32,
}

fn admit_preview_worker(facts: &PreviewWorkerFacts) -> Result<()> {
    ensure!(facts.is_file, "{WORKER} is not a regular file");
    ensure!(facts.nlink == 1, "{WORKER} has more than one name");
    ensure!(
        preview_owner_ok(facts.uid),
        "{WORKER} does not belong to this user or to root"
    );
    ensure!(facts.mode & 0o022 == 0, "{WORKER} can be written by others");
    ensure!(
        facts.mode & 0o7000 == 0,
        "{WORKER} has a special permission bit"
    );
    ensure!(
        facts.len <= PREVIEW_WORKER_MAX_BYTES,
        "{WORKER} is larger than an installed file may be"
    );
    ensure!(
        facts.folder_is_dir,
        "the folder of {WORKER} is not a directory this preview can use"
    );
    ensure!(
        preview_owner_ok(facts.folder_uid),
        "the folder of {WORKER} does not belong to this user or to root"
    );
    ensure!(
        facts.folder_mode & 0o022 == 0,
        "the folder of {WORKER} can be written by others"
    );
    Ok(())
}

fn held_preview_worker(path: &Path) -> Result<Option<HeldPreviewWorker>> {
    match std::fs::symlink_metadata(path) {
        Ok(listed) if !listed.file_type().is_file() => {
            anyhow::bail!("{WORKER} is not a regular file")
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => anyhow::bail!("{WORKER} cannot be read"),
    }
    let folder = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("the folder of {WORKER} cannot be read"))?;
    let folder_meta = std::fs::symlink_metadata(folder)
        .map_err(|_| anyhow::anyhow!("the folder of {WORKER} cannot be read"))?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| anyhow::anyhow!("{WORKER} cannot be read"))?;
    let opened = file
        .metadata()
        .map_err(|_| anyhow::anyhow!("{WORKER} cannot be read"))?;
    admit_preview_worker(&PreviewWorkerFacts {
        is_file: opened.file_type().is_file(),
        nlink: opened.nlink(),
        uid: opened.uid(),
        mode: opened.mode(),
        len: opened.len(),
        folder_is_dir: folder_meta.file_type().is_dir(),
        folder_uid: folder_meta.uid(),
        folder_mode: folder_meta.mode(),
    })?;
    let mut bytes = Vec::new();
    file.take(PREVIEW_WORKER_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("{WORKER} cannot be read"))?;
    ensure!(
        bytes.len() as u64 <= PREVIEW_WORKER_MAX_BYTES,
        "{WORKER} is larger than an installed file may be"
    );
    Ok(Some(HeldPreviewWorker {
        path: path.to_path_buf(),
        bytes,
    }))
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn admit(home: &Path) -> Result<CheckedExecutable> {
    Ok(pinned_worker(home)?.0)
}

/// What one worker is started for.
pub(super) enum Work {
    #[cfg(test)]
    LoadOnly,
    /// Compile the load for this manifest and send the program here.
    Compile(Box<CapsuleManifest>, oneshot::Sender<Vec<u8>>, Instant),
    Run(Box<Resident>),
    /// Answer these questions, after the word that the program is ready.
    Answer(
        AnswerKind,
        tokio::sync::mpsc::Receiver<answers::Question>,
        oneshot::Sender<()>,
    ),
}

#[cfg(test)]
impl From<Option<Resident>> for Work {
    fn from(resident: Option<Resident>) -> Self {
        resident.map_or(Self::LoadOnly, |resident| Self::Run(Box::new(resident)))
    }
}

/// Starts one worker: checked, confined, ready, and with nothing in it.
async fn confined(home: &Path, executable: &CheckedExecutable) -> Result<Confined> {
    // No storage, no engine, no capability: nothing for a guest to reach.
    let authority = ProviderAuthority {
        reason: "Runs one app in a separate process".into(),
        capabilities: Vec::new(),
        audit_events: Vec::new(),
        rights: Vec::new(),
        engine_rights: Vec::new(),
    };
    ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        executable,
        home,
        Default::default(),
    )
    .await
    .map_err(|why| match why {
        // Missing or not the signed bytes. One that merely died says
        // so itself, and another press may help.
        BridgeError::Refused(why) => anyhow::anyhow!("app_worker_unavailable: {why}"),
        why => why.into(),
    })
}

pub(super) async fn spawn(
    home: &Path,
    executable: &CheckedExecutable,
    bytes: Vec<u8>,
    work: impl Into<Work>,
) -> Completion {
    spawn_in(None, home, executable, bytes, work).await
}

/// The same in a worker that a press has begun, if that one has this pin.
async fn spawn_in(
    begun: Option<(begun::Claimed, &str)>,
    home: &Path,
    executable: &CheckedExecutable,
    bytes: Vec<u8>,
    work: impl Into<Work>,
) -> Completion {
    let work = work.into();
    let resident = match &work {
        Work::Run(resident) => Some(resident),
        _ => None,
    };
    let bare = match &work {
        Work::Run(resident) => resident.made.is_none(),
        Work::Compile(..) => false,
        Work::Answer(..) => true,
        #[cfg(test)]
        Work::LoadOnly => true,
    };
    let limit = if bare {
        MAX_TOTAL_BYTES
    } else {
        MAX_LOAD_BYTES
    };
    ensure!(
        (1..=limit).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
    if let Some(request) = resident.filter(|r| !r.stop.is_empty()) {
        return Err(request.stopped_before_run());
    }
    let begun = match begun {
        Some((begun, pin)) => begun.ready(pin).await,
        None => None,
    };
    let confined = match begun {
        Some(worker) => worker,
        None => confined(home, executable).await?,
    };
    let exit = confined.bridge().clone_exit_watch().await;
    let supervised = resident.is_some();
    if exit.is_none() {
        if let Some(request) = resident {
            request.order.observe_exit();
        }
    }
    let (done, result) = oneshot::channel();
    // A refused transfer can wait for reap in Drop. Complete it on the blocking
    // pool and hand a successful transfer directly to its independent owner.
    let cleanup = tokio::task::spawn_blocking(move || {
        let exit = exit.context("missing worker reaper")?;
        let mut channel = confined.into_worker_channel()?;
        if let Work::Run(request) = &work {
            if let Some(bus) = &request.bus {
                crate::speed::note_worker(&bus.opening_id(), channel.worker_pid());
            }
        }
        let kill = WorkerChannel::signal_kill;
        let owner = tokio::spawn(exchange(channel, exit, bytes, work, done, kill));
        Ok::<_, anyhow::Error>(owner)
    })
    .await??;
    if supervised {
        cleanup.await?;
    }
    result.await?
}

const FRAME: Duration = Duration::from_secs(5);
const EXCHANGE: Duration = Duration::from_secs(30);

// A ready future can win a Tokio timeout even after its deadline.
async fn bounded<T>(end: Instant, op: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let deadline = end.min(Instant::now() + FRAME);
    let value = timeout_at(deadline, op).await??;
    ensure!(Instant::now() < deadline, "worker deadline elapsed");
    Ok(value)
}

// The task owns the slot until reap even when the caller leaves or the
// result deadline expires. Only the blocking pool drops a live child.
async fn exchange<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut channel: T,
    mut exit: Exit,
    bytes: Vec<u8>,
    work: Work,
    mut done: oneshot::Sender<Completion>,
    signal_kill: impl Fn(&mut T) + Send,
) {
    #[cfg(test)]
    let signal_kill = move |channel: &mut T| {
        use elastos_provider_fence::test_hooks::take_sigkills;
        // Drain the fence's thread-local log on the thread that sends the signal.
        take_sigkills();
        signal_kill(channel);
        SIGKILLS.lock().unwrap().extend(take_sigkills());
    };
    let order = match &work {
        Work::Run(resident) => Some(resident.order.clone()),
        _ => None,
    };
    let exchange = async {
        let end = Instant::now() + EXCHANGE;
        match work {
            Work::Run(mut request) => {
                let noted = request.made.as_ref().map(|(_, digest)| *digest);
                // Compiling may have used some of the time to start.
                let end = request.start_by.map_or(end, |by| by.min(end));
                let receipt = tokio::select! {
                    biased;
                    _ = &mut request.stop => return Err(request.stopped_before_run()),
                    receipt = send_app(&mut channel, bytes, noted, end) => receipt?,
                };
                let outcome =
                    drive(&mut channel, signal_kill, &mut exit, receipt, *request).await?;
                Ok(Either::Right(outcome))
            }
            Work::Compile(manifest, answer, end) => {
                let receipt = send_app(&mut channel, bytes, None, end).await?;
                #[cfg(test)]
                hold::watch_exit(&exit);
                let program = compiled(&mut channel, &receipt, &manifest, end).await?;
                close_worker(&mut channel, &mut exit, end).await?;
                let Some(program) = program else {
                    return Ok(Either::Right(Outcome::Trapped));
                };
                let _ = answer.send(program);
                Ok(Either::Left(receipt))
            }
            Work::Answer(kind, questions, ready) => {
                let receipt = send_app(&mut channel, bytes, None, end).await?;
                let asked = (kind, questions, ready);
                answers::answering(&mut channel, &mut exit, &receipt, asked, end).await?;
                close_worker(&mut channel, &mut exit, Instant::now() + FRAME).await?;
                Ok(Either::Left(receipt))
            }
            #[cfg(test)]
            Work::LoadOnly => {
                let receipt = send_app(&mut channel, bytes, None, end).await?;
                close_worker(&mut channel, &mut exit, end).await?;
                Ok(Either::Left(receipt))
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = done.closed() => Err(anyhow::anyhow!("worker caller left")),
        result = exchange => result,
    };
    if let Some(order) = order {
        // `drive` already froze a validated limit bit. This records an exit
        // the driver left open, and it cannot turn that bit on.
        order.observe_exit();
    }
    let cleanup = tokio::task::spawn_blocking(move || drop(channel));
    // A load-only caller can inspect the wait word as soon as it receives the result.
    let reaped = *exit.borrow();
    #[cfg(test)]
    REAPED.lock().unwrap().extend(reaped);
    let _ = done.send(result);
    if reaped.is_none() {
        let _ = exit.wait_for(Option::is_some).await;
        #[cfg(test)]
        REAPED.lock().unwrap().extend(*exit.borrow());
    }
    let _ = cleanup.await;
}

/// Orders the loaded app compiled and reads the one answer: its program, or
/// `None` when no compiler takes it.
async fn compiled(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    receipt: &Loaded,
    manifest: &CapsuleManifest,
    end: Instant,
) -> Result<Option<Vec<u8>>> {
    let mut order = Vec::new();
    let chunks = receipt.total.div_ceil(MAX_CHUNK_BYTES as u64);
    receipt.write_compile(&mut order, chunks, manifest)?;
    bounded(end, async {
        channel.write_all(&order).await?;
        Ok(channel.flush().await?)
    })
    .await?;
    #[cfg(test)]
    hold::compiler().await;
    let mut program = Assembly::default();
    loop {
        // Compiling may take until the end. What follows its first byte may not.
        let mut header = [0; 4];
        timeout_at(end, channel.read_exact(&mut header[..1])).await??;
        let body = bounded(end, async {
            channel.read_exact(&mut header[1..]).await?;
            let mut body = vec![0; body_length(header)?];
            channel.read_exact(&mut body).await?;
            Ok(body)
        })
        .await?;
        if !is_app_frame(&body) && !program.is_partial() {
            receipt.check_rejected(&body)?;
            return Ok(None);
        }
        if let Some(program) = program.push(&body)? {
            return Ok(Some(program));
        }
    }
}

/// `noted` is the digest Home holds for these bytes already. The worker
/// refuses bytes that do not have it.
async fn send_app(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    bytes: Vec<u8>,
    noted: Option<[u8; 32]>,
    end: Instant,
) -> Result<Loaded> {
    let mut random = [0; 16];
    rand::rngs::OsRng.try_fill_bytes(&mut random)?;
    let expected = Loaded {
        activation: hex::encode(random),
        generation: 1,
        total: bytes.len() as u64,
        digest: noted.unwrap_or_else(|| sha256_of(&bytes)),
    };
    for (index, chunk) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
        bounded(end, async {
            let mut frame = Vec::new();
            Load {
                activation: expected.activation.clone(),
                generation: expected.generation,
                seq: index as u64 + 1,
                index: index as u64,
                total: expected.total,
                chunk: chunk.to_vec(),
                admitted: (index == 0).then_some(Admitted {
                    digest: expected.digest,
                }),
            }
            .write(&mut frame)?;
            channel.write_all(&frame).await?;
            channel.flush().await?;
            Ok(())
        })
        .await?;
    }
    bounded(end, async {
        let mut header = [0; 4];
        channel.read_exact(&mut header).await?;
        let mut body = vec![0; body_length(header)?];
        channel.read_exact(&mut body).await?;
        ensure!(
            Loaded::decode(&body)? == expected,
            "worker acknowledgement mismatch"
        );
        Ok(())
    })
    .await?;
    Ok(expected)
}

async fn close_worker(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    exit: &mut Exit,
    end: Instant,
) -> Result<()> {
    bounded(end, async {
        channel.shutdown().await?;
        ensure!(channel.read(&mut [0]).await? == 0, "extra worker output");
        // The reaper publishes the raw wait word. Only zero is a clean exit.
        let status = *exit.wait_for(Option::is_some).await?;
        ensure!(status == Some(0), "worker failed to exit cleanly");
        Ok(())
    })
    .await
}

#[cfg(test)]
#[path = "worker_load_home_tests.rs"]
mod tests;

// The isolated test collects both logs after completion, on another thread.
#[cfg(test)]
static REAPED: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
#[cfg(test)]
static SIGKILLS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

/// Lets a test hold a compiler at its work. For a test in a process of its own.
#[cfg(test)]
pub mod hold {
    use super::{oneshot, watch, Mutex};

    /// A compiler that Home has ordered to compile. Home reads nothing from it
    /// until this is dropped, so it cannot end if the pipe cannot take its
    /// whole program.
    pub struct Held {
        pub exit: watch::Receiver<Option<i32>>,
        _go_on: oneshot::Sender<()>,
    }

    type Asked = (oneshot::Sender<Held>, Option<super::Exit>);
    static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

    pub fn next_compiler() -> oneshot::Receiver<Held> {
        let (sender, held) = oneshot::channel();
        *ASKED.lock().unwrap() = Some((sender, None));
        held
    }

    pub(super) fn watch_exit(exit: &super::Exit) {
        if let Some((_, watch)) = ASKED.lock().unwrap().as_mut() {
            *watch = Some(exit.clone());
        }
    }

    pub(super) async fn compiler() {
        let asked = ASKED.lock().unwrap().take();
        if let Some((sender, Some(exit))) = asked {
            let (_go_on, dropped) = oneshot::channel();
            let _ = sender.send(Held { exit, _go_on });
            let _ = dropped.await;
        }
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn take_evidence() -> (Vec<i32>, Vec<i32>) {
    (
        std::mem::take(&mut *REAPED.lock().unwrap()),
        std::mem::take(&mut *SIGKILLS.lock().unwrap()),
    )
}

#[cfg(test)]
pub(super) fn request(
    json: &[u8],
    mode: TestStop,
) -> Result<(Resident, oneshot::Receiver<()>, oneshot::Sender<Instant>)> {
    let (ready, start) = oneshot::channel();
    let (control, stop) = oneshot::channel();
    let manifest = serde_json::from_slice(json)?;
    let run = Resident {
        manifest,
        ready,
        stop,
        mode,
        order: Default::default(),
        run_sent: None,
        bus: None,
        made: None,
        start_by: None,
    };
    Ok((run, start, control))
}

#[cfg(test)]
mod preview_worker_admission_tests {
    use super::{
        admit_preview_worker, preview_owner_ok, PreviewWorkerFacts, PREVIEW_WORKER_MAX_BYTES,
    };

    fn ok() -> PreviewWorkerFacts {
        let uid = unsafe { libc::geteuid() };
        PreviewWorkerFacts {
            is_file: true,
            nlink: 1,
            uid,
            mode: 0o700,
            len: 16,
            folder_is_dir: true,
            folder_uid: uid,
            folder_mode: 0o700,
        }
    }

    fn refuse(facts: PreviewWorkerFacts, sentence: &str) {
        let err = admit_preview_worker(&facts).unwrap_err();
        assert_eq!(err.to_string(), sentence);
    }

    #[test]
    fn preview_worker_of_this_user_or_root_is_admitted() {
        admit_preview_worker(&ok()).unwrap();
        admit_preview_worker(&PreviewWorkerFacts {
            is_file: true,
            nlink: 1,
            uid: 0,
            mode: 0o755,
            len: 16,
            folder_is_dir: true,
            folder_uid: 0,
            folder_mode: 0o755,
        })
        .unwrap();
        assert!(preview_owner_ok(0));
        assert!(preview_owner_ok(unsafe { libc::geteuid() }));
    }

    #[test]
    fn preview_worker_that_is_not_a_regular_file_is_refused() {
        let mut facts = ok();
        facts.is_file = false;
        refuse(facts, "elastos-component-worker is not a regular file");
    }

    #[test]
    fn preview_worker_with_more_than_one_name_is_refused() {
        let mut facts = ok();
        facts.nlink = 2;
        refuse(facts, "elastos-component-worker has more than one name");
    }

    #[test]
    fn preview_worker_of_another_user_is_refused() {
        let mut facts = ok();
        facts.uid += 1;
        refuse(
            facts,
            "elastos-component-worker does not belong to this user or to root",
        );
    }

    #[test]
    fn preview_worker_writable_by_others_is_refused() {
        let mut facts = ok();
        facts.mode = 0o702;
        refuse(facts, "elastos-component-worker can be written by others");
        let mut facts = ok();
        facts.mode = 0o720;
        refuse(facts, "elastos-component-worker can be written by others");
    }

    #[test]
    fn preview_worker_with_a_special_permission_bit_is_refused() {
        let mut facts = ok();
        facts.mode = 0o4700;
        refuse(
            facts,
            "elastos-component-worker has a special permission bit",
        );
    }

    #[test]
    fn preview_worker_folder_that_is_a_link_is_refused() {
        let mut facts = ok();
        facts.folder_is_dir = false;
        refuse(
            facts,
            "the folder of elastos-component-worker is not a directory this preview can use",
        );
    }

    #[test]
    fn preview_worker_larger_than_an_installed_file_is_refused() {
        let mut facts = ok();
        facts.len = PREVIEW_WORKER_MAX_BYTES + 1;
        refuse(
            facts,
            "elastos-component-worker is larger than an installed file may be",
        );
    }

    #[test]
    fn preview_worker_folder_writable_by_others_is_refused() {
        let mut facts = ok();
        facts.folder_mode = 0o777;
        refuse(
            facts,
            "the folder of elastos-component-worker can be written by others",
        );
    }

    #[test]
    fn preview_worker_folder_of_another_user_is_refused() {
        let mut facts = ok();
        facts.folder_uid += 1;
        refuse(
            facts,
            "the folder of elastos-component-worker does not belong to this user or to root",
        );
    }
}
