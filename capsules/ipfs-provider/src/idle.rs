//! Stops a Kubo that nobody has used for a while, and records each attempt.

use super::*;

/// How this provider treats an idle Kubo and how often its own watcher found
/// one idle and began to stop it, kept beside the coord. It does not say that
/// the attempt worked or who ended Kubo: a coord that is gone says that Kubo
/// ended. Home passes a provider's words on to nobody, so a check from outside
/// reads this. Fixed words and numbers only. Nothing depends on it, and another
/// provider of the same Home writes its own number over it.
#[derive(Debug, Serialize)]
pub(crate) struct IdleRecord {
    provider_pid: u32,
    runtime_host_role: HostRole,
    idle_stop_after_seconds: Option<u64>,
    pub(crate) idle_stop_attempts: u64,
}

impl IdleRecord {
    pub(crate) fn new(role: HostRole) -> Self {
        Self {
            provider_pid: std::process::id(),
            runtime_host_role: role,
            idle_stop_after_seconds: role.idle_limit(),
            idle_stop_attempts: 0,
        }
    }
}

/// The old record goes first: one that cannot be kept is missing, never old.
/// False: neither was possible, so an older count may still stand there.
pub(crate) fn write_idle_record(data_dir: &Path, record: &IdleRecord) -> bool {
    let folder = data_dir.join("ipfs-coord");
    let _ = fs::create_dir(&folder);
    let path = folder.join("idle.json");
    let gone = match fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    replace_json(&path, record) || gone
}

/// Stops an idle Kubo and drops its coord. One that an earlier provider
/// started is out of a signal's reach, so the process that holds the repo is
/// asked through its API too. Its coord stays for as long as it holds the
/// repo: without the coord no provider could use or stop it any more. Each
/// attempt is counted before Kubo is asked, whatever comes of it. While an old
/// count can be neither replaced nor removed, Kubo is left for the next look.
pub(crate) fn stop_idle_kubo(coord: &CoordFile, data_dir: &Path, record: &mut IdleRecord) {
    // A different provider may still be reading, even if this one is idle.
    let Ok(_stop) = sharing::stopping(data_dir, Instant::now()) else {
        return;
    };
    // A start or another use can have overtaken the watcher's observation.
    let Ok(lock) = open_startup_lock(data_dir) else {
        return;
    };
    let unchanged = || read_coord_file(data_dir).as_ref() == Some(coord);
    if !try_flock_exclusive(&lock) || !unchanged() {
        return;
    }
    record.idle_stop_attempts += 1;
    if !write_idle_record(data_dir, record) {
        return;
    }
    let repo = data_dir.join("ipfs-repo");
    let holds_repo = || holds_repo_lock(coord.kubo_pid, &repo);
    // Only a live child has a number we can hold until the signal is sent.
    // The activity guard keeps its parent from reaping it in the meantime.
    #[cfg(unix)]
    if coord.names_process(&repo)
        && matches!(
            elastos_common::process_identity::observe_exit(coord.kubo_pid),
            Ok(None)
        )
    {
        ask_kubo_to_stop(coord.kubo_pid);
    }
    if holds_repo() && coord.names_process(&repo) {
        stop_through_api(coord.api_port);
    }
    let deadline = Instant::now() + KUBO_STOP_TIMEOUT;
    while holds_repo() {
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(KUBO_STOP_POLL_INTERVAL);
    }
    sharing::remove_matching(data_dir, coord);
}

pub(crate) fn spawn_idle_watcher(data_dir: PathBuf, activity: Arc<Mutex<()>>, role: HostRole) {
    std::thread::spawn(move || {
        let mut record = IdleRecord::new(role);
        loop {
            std::thread::sleep(IDLE_CHECK_INTERVAL);
            // The provider keeps startup and active reads ahead of an idle stop.
            let _activity = activity.lock().unwrap();
            if let Some(coord) = read_coord_file(&data_dir) {
                let idle_secs = now_unix_secs().saturating_sub(coord.last_used);
                if role.idle_stop_due(coord.last_used, now_unix_secs()) {
                    eprintln!(
                        "ipfs-provider: Kubo idle for {}s (threshold {}s), stopping",
                        idle_secs, IDLE_TIMEOUT_SECS
                    );
                    stop_idle_kubo(&coord, &data_dir, &mut record);
                }
            }
        }
    });
}
