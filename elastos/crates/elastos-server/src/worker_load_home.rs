//! Home owns a single admitted worker from Ready through reaped exit.
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::worker_resident::StartFailure;
#[cfg(test)]
use crate::worker_resident::TestStop;
use crate::worker_resident::{drive, Resident};
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::Outcome;
use elastos_common::worker_load::{
    app::{is_app_frame, unpack, Assembly},
    body_length, Admitted, Load, Loaded, MadeFor, MAX_CHUNK_BYTES, MAX_COMPILED_BYTES,
    MAX_TOTAL_BYTES,
};
use elastos_common::{CapsuleManifest, ProviderAuthority};
use elastos_compute::providers::{
    AppPreparer, ComponentProvider, DriverCause, WorkerJob, WorkerLauncher, WorkerStart,
    LINKED_INTERFACES,
};
use elastos_runtime::provider::{bridge::WorkerChannel, CheckedExecutable, ProviderBridge};
use futures_util::future::Either;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{timeout_at, Instant},
};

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

/// The provider each of this Home's Runtimes uses for its apps.
pub fn app_provider(home: &Path) -> ComponentProvider {
    Arc::new(Workers::new(home)).provider()
}

/// A program compiled from one app, as its worker handed it over.
#[derive(Clone)]
pub(super) struct Made {
    pub app: MadeFor,
    /// The worker program that compiled it. Only the same one loads it.
    worker: String,
    /// Noted when it arrived. The app's worker checks it before it loads.
    pub digest: [u8; 32],
    pub program: Vec<u8>,
}

/// Prepared programs are held in memory only, up to these limits. What does
/// not fit is compiled when its app is opened.
const KEPT_APPS: usize = 32;
const KEPT_BYTES: usize = 64 * 1024 * 1024;

/// The workers of one Home, and the programs prepared for its apps. Home holds
/// those programs as plain bytes. It never loads or runs one.
pub(super) struct Workers {
    home: PathBuf,
    pub kept: Mutex<Vec<(PathBuf, Arc<Made>)>>,
    #[cfg(target_os = "macos")]
    copy: Arc<elastos_runtime::provider::CheckedCopy>,
}

impl Workers {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            kept: Mutex::default(),
            #[cfg(target_os = "macos")]
            copy: Arc::default(),
        }
    }

    pub fn provider(self: Arc<Self>) -> ComponentProvider {
        ComponentProvider::in_workers(self.launcher()).preparing(self)
    }

    /// Every app of this Home runs in a process this returns. The worker is
    /// named by the release before the app is accepted, and its bytes are
    /// checked when they start. There is no other way to run an app.
    fn launcher(self: &Arc<Self>) -> WorkerLauncher {
        let workers = self.clone();
        Arc::new(move |app: &[u8]| {
            let workers = workers.clone();
            let missing = crate::component::interface_outside(app, LINKED_INTERFACES);
            Box::pin(async move {
                if let Some(name) = missing {
                    return Err(format!(
                        "it needs {name}, which that process does not provide"
                    ));
                }
                let begun = std::time::Instant::now();
                let worker = workers.worker().await?;
                stage("worker-named", begun);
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
                        let kept = workers.find(&digest_of(&job.bytes), &worker.1);
                        let prepared = kept.clone();
                        let run = run_app(&workers.home, &worker, job.bytes, resident, kept);
                        let end = resident_result(run.await);
                        if let (Err(_), Some(prepared)) = (&end, prepared) {
                            // It may be the program's fault. The next press
                            // compiles the app again.
                            let mut kept = workers.kept.lock().expect("prepared apps");
                            kept.retain(|(_, made)| !Arc::ptr_eq(made, &prepared));
                        }
                        end
                    })
                });
                Ok(start)
            })
        })
    }

    async fn worker(&self) -> std::result::Result<(CheckedExecutable, String), String> {
        let home = self.home.clone();
        let pinned = tokio::task::spawn_blocking(move || pinned_worker(&home))
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| format!("{err:#}"));
        #[cfg(target_os = "macos")]
        let pinned = pinned.map(|(worker, pin)| (worker.with_checked_copy(&self.copy), pin));
        pinned
    }

    fn find(&self, app: &str, worker: &str) -> Option<Arc<Made>> {
        let kept = self.kept.lock().expect("prepared apps");
        let made = kept.iter().map(|(_, made)| made);
        made.clone()
            .find(|made| made.app.app == app && made.worker == worker)
            .cloned()
    }
}

impl AppPreparer for Workers {
    fn prepare(
        self: Arc<Self>,
        folder: PathBuf,
        app: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>> {
        Box::pin(async move {
            let worker = self.worker().await?;
            if self.find(&digest_of(&app), &worker.1).is_some() {
                return Ok(());
            }
            // The folder has another app now, or there is another worker.
            self.keep(&|kept| kept != folder);
            if self.kept.lock().expect("prepared apps").len() >= KEPT_APPS {
                return Ok(());
            }
            let end = Instant::now() + EXCHANGE;
            let made = compile(&self.home, &worker, app, &manifest, end).await;
            let Either::Left(made) = made.map_err(|err| format!("{err:#}"))? else {
                return Err("no compiler takes it".into());
            };
            let mut kept = self.kept.lock().expect("prepared apps");
            let held: usize = kept.iter().map(|(_, made)| made.program.len()).sum();
            if held + made.program.len() <= KEPT_BYTES {
                kept.push((folder, Arc::new(made)));
            }
            Ok(())
        })
    }

    fn keep(&self, folder: &dyn Fn(&Path) -> bool) {
        let mut kept = self.kept.lock().expect("prepared apps");
        kept.retain(|(path, _)| folder(path));
    }
}

/// Measuring only.
fn stage(name: &str, begun: std::time::Instant) {
    eprintln!(
        "PERFSTAGE {name} {:.1}",
        begun.elapsed().as_secs_f64() * 1000.0
    );
}

fn digest_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Runs one app in a worker of its own. That worker does not compile: it loads
/// the program kept for this app, or one that another worker makes now. The
/// two together have the time that one start always had.
pub(super) async fn run_app(
    home: &Path,
    worker: &(CheckedExecutable, String),
    app: Vec<u8>,
    mut resident: Resident,
    kept: Option<Arc<Made>>,
) -> Completion {
    let start_by = Instant::now() + EXCHANGE;
    let made = match kept {
        Some(made) => made,
        None => {
            let manifest = resident.manifest.clone();
            let begun = std::time::Instant::now();
            let made = tokio::select! {
                biased;
                _ = &mut resident.stop => return Err(resident.stopped_before_run()),
                made = compile(home, worker, app, &manifest, start_by) => made?,
            };
            stage("compile-at-click", begun);
            match made {
                Either::Left(made) => Arc::new(made),
                Either::Right(outcome) => return Ok(Either::Right(outcome)),
            }
        }
    };
    resident.made = Some((made.app.clone(), made.digest));
    resident.start_by = Some(start_by);
    let begun = std::time::Instant::now();
    let (ready, was) = oneshot::channel();
    let told = std::mem::replace(&mut resident.ready, ready);
    tokio::spawn(async move {
        if was.await.is_ok() {
            stage("app-worker-ready", begun);
            let _ = told.send(());
        }
    });
    let work = Work::Run(Box::new(resident));
    spawn(home, &worker.0, made.program.clone(), work).await
}

/// Has one worker compile one app. It ends with its answer.
async fn compile(
    home: &Path,
    worker: &(CheckedExecutable, String),
    app: Vec<u8>,
    manifest: &CapsuleManifest,
    end: Instant,
) -> Result<Either<Made, Outcome>> {
    let wanted = digest_of(&app);
    let (answer, program) = oneshot::channel();
    let work = Work::Compile(Box::new(manifest.clone()), answer, end);
    let done = spawn(home, &worker.0, app, work).await;
    let stopped = |err| anyhow::anyhow!("the program that compiles this app stopped: {err:#}");
    match done.map_err(stopped)? {
        Either::Right(outcome) => Ok(Either::Right(outcome)),
        Either::Left(_) => {
            let program = program.await?;
            let (app, _): (MadeFor, _) = unpack(program.clone())?;
            ensure!(app.app == wanted, "a program was compiled from another app");
            Ok(Either::Left(Made {
                app,
                worker: worker.1.clone(),
                digest: Sha256::digest(&program).into(),
                program,
            }))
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
    let pin = match crate::setup::installed_component_digest(home, WORKER, &path)? {
        Some(signed) => signed,
        // A source Home with dev_mode = true has no signed release. The bytes
        // found now are pinned, and the process is confined all the same.
        None => format!("sha256:{}", digest_of(&std::fs::read(&path)?)),
    };
    let checked = CheckedExecutable::pinned(&path, &pin).map_err(anyhow::Error::msg)?;
    Ok((checked.with_home_data_dir(home), pin))
}

#[cfg(test)]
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
}

#[cfg(test)]
impl From<Option<Resident>> for Work {
    fn from(resident: Option<Resident>) -> Self {
        resident.map_or(Self::LoadOnly, |resident| Self::Run(Box::new(resident)))
    }
}

pub(super) async fn spawn(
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
    let limit = match resident {
        Some(resident) if resident.made.is_some() => MAX_COMPILED_BYTES,
        _ => MAX_TOTAL_BYTES,
    };
    ensure!(
        (1..=limit).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
    if let Some(request) = resident.filter(|r| !r.stop.is_empty()) {
        return Err(request.stopped_before_run());
    }
    // No storage, no engine, no capability: nothing for a guest to reach.
    let authority = ProviderAuthority {
        reason: "Runs one app in a separate process".into(),
        capabilities: Vec::new(),
        audit_events: Vec::new(),
        rights: Vec::new(),
        engine_rights: Vec::new(),
    };
    let confined =
        ProviderBridge::spawn_path_allow(WORKER, &authority, executable, home, Default::default())
            .await?;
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
        let channel = confined.into_worker_channel()?;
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
                let program = compiled(&mut channel, &receipt, &manifest, end).await?;
                close_worker(&mut channel, &mut exit, end).await?;
                let Some(program) = program else {
                    return Ok(Either::Right(Outcome::Trapped));
                };
                let _ = answer.send(program);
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
        digest: noted.unwrap_or_else(|| Sha256::digest(&bytes).into()),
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
