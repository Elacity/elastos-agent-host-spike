//! The end of the door in the process that Home started.

use super::*;

// -- the second process -----------------------------------------------------

pub(super) type OpenCalls = Arc<Mutex<Option<BTreeMap<u64, oneshot::Sender<Value>>>>>;

/// News that must arrive and found no room, in its order. While any waits here,
/// one task passes it on and nothing goes before it. Where the person of a run
/// did something last counts alone, so a run has at most one of those here.
pub(super) type Late = Arc<Mutex<VecDeque<(Option<String>, Vec<u8>)>>>;

pub(super) fn lock_late(late: &Late) -> MutexGuard<'_, VecDeque<(Option<String>, Vec<u8>)>> {
    late.lock().unwrap_or_else(|error| error.into_inner())
}

/// This process's end of the door.
pub(super) struct Entrance {
    pub(super) frames: mpsc::Sender<Vec<u8>>,
    pub(super) late: Late,
    /// `None` once Home is gone. No call starts after that.
    pub(super) calls: OpenCalls,
    pub(super) next: AtomicU64,
}

/// `None` inside: Home started this process without a door, so it is shut.
pub(super) static ENTRANCE: OnceLock<Option<Entrance>> = OnceLock::new();

/// Marks this process as one that Home started, and takes the door from its
/// standard input when there is one. Programs started from here inherit an
/// empty standard input instead.
pub fn enter_from_home() -> io::Result<()> {
    let door = std::io::stdin().as_fd().try_clone_to_owned()?;
    let nothing = std::fs::File::open("/dev/null")?;
    // SAFETY: both descriptors are open, and replacing descriptor 0 with
    // /dev/null leaves a valid standard input behind.
    if unsafe { libc::dup2(nothing.as_raw_fd(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let door = StdStream::from(door);
    // Only a connected socket has a peer. Anything else is not a door.
    let entrance = match door.peer_addr() {
        Ok(_) => Some(Entrance::new(door)?),
        Err(_) => None,
    };
    let _ = ENTRANCE.set(entrance);
    Ok(())
}

impl Entrance {
    pub(super) fn new(door: StdStream) -> io::Result<Self> {
        door.set_nonblocking(true)?;
        let (mut from, to) = UnixStream::from_std(door)?.into_split();
        let calls: OpenCalls = Arc::new(Mutex::new(Some(BTreeMap::new())));
        let open = calls.clone();
        tokio::spawn(async move {
            while let Ok(Answer { id, answer }) = read_frame(&mut from).await {
                let waiting = lock(&open).as_mut().and_then(|calls| calls.remove(&id));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            lock(&open).take();
        });
        Ok(Self {
            frames: write_frames(to),
            late: Late::default(),
            calls,
            next: AtomicU64::new(0),
        })
    }

    pub(super) fn say(&self, message: &FromApps) -> Option<()> {
        let frame = frame(message)?;
        let late = lock_late(&self.late);
        late.is_empty().then(|| self.frames.try_send(frame).ok())?
    }

    /// For news that must arrive: when there is no room now, it waits for
    /// some, see [`Late`].
    pub(super) fn say_surely(&self, message: &FromApps) {
        use mpsc::error::TrySendError::{Closed, Full};
        let Some(mut frame) = frame(message) else {
            return;
        };
        let mut late = lock_late(&self.late);
        if late.is_empty() {
            match self.frames.try_send(frame) {
                Ok(()) | Err(Closed(_)) => return,
                Err(Full(again)) => frame = again,
            }
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let (frames, late) = (self.frames.clone(), self.late.clone());
            runtime.spawn(async move {
                while let Ok(room) = frames.reserve().await {
                    let mut late = lock_late(&late);
                    if let Some((_, frame)) = late.pop_front() {
                        room.send(frame);
                    }
                    if late.is_empty() {
                        return;
                    }
                }
                lock_late(&late).clear();
            });
        }
        let used = match message {
            FromApps::Used { launch, .. } => Some(launch.clone()),
            _ => None,
        };
        if used.is_some() {
            late.retain(|(earlier, _)| *earlier != used);
        }
        late.push_back((used, frame));
    }

    /// `None` when Home never got the call. When it did and gives no answer,
    /// because it is slow or gone, the call says what that means.
    pub(super) async fn ask(&self, launch: &str, call: HomeCall) -> Option<Value> {
        let (timeout, no_answer) = (call.timeout(), call.no_answer());
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        {
            let mut calls = lock(&self.calls);
            let calls = calls.as_mut()?;
            if calls.len() >= MAX_CALLS_OF_APPS {
                return Some(refused("busy", "too many apps ask at the same time"));
            }
            calls.insert(id, answer);
        }
        let _open = OpenCall { entrance: self, id };
        self.say(&FromApps::Call {
            id,
            launch: launch.to_string(),
            call,
        })?;
        match tokio::time::timeout(timeout, answered).await {
            Ok(Ok(answer)) => Some(answer),
            _ => Some(no_answer),
        }
    }
}

pub(super) fn lock(
    calls: &OpenCalls,
) -> MutexGuard<'_, Option<BTreeMap<u64, oneshot::Sender<Value>>>> {
    calls.lock().unwrap_or_else(|error| error.into_inner())
}

/// Tells Home when a call ends here without its answer.
pub(super) struct OpenCall<'a> {
    pub(super) entrance: &'a Entrance,
    pub(super) id: u64,
}

impl Drop for OpenCall<'_> {
    fn drop(&mut self) {
        let open = lock(&self.entrance.calls)
            .as_mut()
            .and_then(|calls| calls.remove(&self.id));
        if open.is_some() {
            self.entrance.say_surely(&FromApps::Cancel { id: self.id });
        }
    }
}

/// Whether Home started this process. Then only [`ask_home`] can answer what
/// is on the list. Any other Runtime holds the contacts itself.
pub(crate) fn home_is_elsewhere() -> bool {
    ENTRANCE.get().is_some()
}

/// What Archive asks about a file its person opened. Home answers it, in
/// this process or in the one that started it.
pub(crate) async fn ask_about_archive(
    data_dir: &Path,
    launch: &str,
    ask: ArchiveAsk,
    stopped: impl Fn() -> bool,
) -> Value {
    if home_is_elsewhere() {
        return ask_home(launch, HomeCall::Archive(ask), stopped).await;
    }
    let answer = answer_call(data_dir, launch, HomeCall::Archive(ask), Arc::default(), 0);
    unless_stopped(answer, stopped).await
}

pub(super) async fn unless_stopped(
    answer: impl Future<Output = Value>,
    stopped: impl Fn() -> bool,
) -> Value {
    let ended = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        answer = answer => answer,
        () = ended => refused("stopped", "this app is stopping"),
    }
}

/// Passes one call of a running app on to Home.
pub(crate) async fn ask_home(launch: &str, call: HomeCall, stopped: impl Fn() -> bool) -> Value {
    let unavailable = || refused("unavailable", "this is not available on this Home");
    let Some(Some(entrance)) = ENTRANCE.get() else {
        return unavailable();
    };
    let answer = async { entrance.ask(launch, call).await.unwrap_or_else(unavailable) };
    unless_stopped(answer, stopped).await
}

/// The one way of an app's call to its person's Home, for a message as for a
/// call of the larger screen. A Runtime that is part of the process that owns
/// the Home asks it directly, with the same checks.
pub(crate) async fn ask_home_or_own(
    data_dir: &Path,
    launch: &str,
    call: HomeCall,
    stopped: impl Fn() -> bool,
) -> Value {
    match home_is_elsewhere() {
        true => ask_home(launch, call, stopped).await,
        false => ask_here(data_dir, launch, call, stopped).await,
    }
}

/// Tells Home that a launch ended here, so its record ends too.
pub(crate) fn launch_ended(launch: &str) {
    if let Some(entrance) = ENTRANCE.get() {
        if let Some(entrance) = entrance {
            entrance.say_surely(&FromApps::Ended {
                launch: launch.to_string(),
            });
        }
        return;
    }
    crate::resource_bridge::capability_wait::forget_grants(launch);
    let of_launch = |(dir, home): (&PathBuf, &Home)| {
        let known = home.launches.contains_key(launch);
        known.then(|| dir.clone())
    };
    let here: Vec<_> = homes().iter().filter_map(of_launch).collect();
    for dir in here {
        app_ended(&dir, launch);
    }
}
