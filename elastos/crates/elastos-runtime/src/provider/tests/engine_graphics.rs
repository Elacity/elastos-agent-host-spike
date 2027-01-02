//! The kept graphics code on a Mac, with the stand-in engine in its real box.
use super::*;
use crate::provider::engine_graphics::{for_start, until_gone, Folder, Making, LINGER, PREFIX};
use elastos_common::local_engine::graphics::{key, this_mac, GraphicsHost, Kept};

/// The engine asks macOS for its cache folder, as the real one does, and reports in `probes`.
const LOOK: &str = r#"
#include <dirent.h>
#include <sys/stat.h>
#include <sys/clonefile.h>
extern char **environ;
static char code[1100];
static int graphics_folder(void) {
    char cache[1024];
    if (!environ[0] || environ[1] || strncmp(environ[0], "DIRHELPER_USER_DIR_SUFFIX=", 26)) return 0;
    if (!confstr(_CS_DARWIN_USER_CACHE_DIR, cache, sizeof cache)) return 0;
    snprintf(code, sizeof code, "%s/com.apple.metal", cache);
    return 1;
}
static int file(const char *name, int make) {
    char path[1300]; snprintf(path, sizeof path, "%s/%s", code, name);
    int fd = open(path, make ? O_CREAT|O_EXCL|O_WRONLY : O_RDONLY, 0600);
    if (fd >= 0 && make) { if (write(fd, "made", 4) != 4) fd = -1; }
    if (fd >= 0) close(fd);
    return fd >= 0;
}
static int graphics(void) {
    if (!environ[0]) return 256;
    if (!graphics_folder()) return 512;
    int seen = 1 | file("32024/libraries.data", 0) << 1 | file("left", 0) << 2;
    seen |= file("left", 1) << 3;
    seen |= (chmod(code, 0) < 0) << 4;
    seen |= (!file("../beside", 1) && !file("../.copy-live.lock", 0)) << 5;
    char other[1200]; snprintf(other, sizeof other, "%s/../..", code);
    seen |= !opendir(other) << 6;
    snprintf(other, sizeof other, "%s/shut", code);
    seen |= (mkdir(other, 0) == 0) << 7;
    /* No other name gets a folder, in none of the owner's three system folders. */
    int keys[3] = {_CS_DARWIN_USER_CACHE_DIR, _CS_DARWIN_USER_TEMP_DIR, _CS_DARWIN_USER_DIR}, named = 0;
    setenv("DIRHELPER_USER_DIR_SUFFIX", OTHER_NAME, 1);
    for (int i = 0; i < 3; i++) named += confstr(keys[i], other, sizeof other) != 0;
    /* Nor can the folder itself make way for a link. */
    int kept = rmdir(code) < 0 && errno == EPERM;
    /* No file gets a second name here: not its own, not the owner's. */
    char own[1200]; snprintf(own, sizeof own, "%s/32024/libraries.data", code);
    snprintf(other, sizeof other, "%s/second", code);
    const char *files[3] = {own, OTHER_WEIGHT, JOURNAL}; int single = 1;
    for (int i = 0; i < 3; i++) single &= link(files[i], other) < 0 && clonefile(files[i], other, 0) < 0;
    return seen | (named == 0) << 10 | kept << 11 | single << 12;
}
static int make_graphics(void) {
    char path[1200];
    if (!graphics_folder()) return 97;
    usleep(MAKING_US);
    snprintf(path, sizeof path, "%s/32024", code);
    return mkdir(path, 0700) || !file("32024/libraries.data", 1) ? 98 : 0;
}
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--list-devices")) return make_graphics();
    int seen_graphics = graphics();
    SPOILED
"#;
const COLD: u64 = 256;
/// Its folder, the kept code, no trace of an earlier start, and every refusal.
const WARM: u64 = 0b1_1100_1111_1011;

/// A name that no earlier run can have left a folder for.
fn other_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| format!("elastos-engine-other-{}", uuid::Uuid::new_v4()))
}

fn fixture(making_us: u32, spoiled: &str) -> Fixture {
    let probe = include_str!("engine_owner_probe.c");
    let main = "int main(int argc, char **argv) {";
    assert_eq!(probe.matches(main).count(), 1);
    assert_eq!(probe.matches("int probes = 1 |").count(), 1);
    let look = LOOK
        .replace("MAKING_US", &making_us.to_string())
        .replace("OTHER_NAME", &format!("{:?}", other_name()))
        .replace("SPOILED", spoiled);
    let probe = probe
        .replace(main, &look)
        .replace("int probes = 1 |", "int probes = seen_graphics << 16 | 1 |");
    Fixture::build_with_probe(false, false, 0, false, false, &probe)
}

fn host(graphics: fn() -> Option<GraphicsHost>) -> EngineHost {
    EngineHost {
        graphics,
        ..plain(ample_memory)
    }
}

async fn owner(fixture: &Fixture, graphics: fn() -> Option<GraphicsHost>) -> EngineOwner {
    fixture
        .owner_on(host(graphics), authority(), Default::default())
        .await
}

/// Start the engine; what it saw, and its folder as the system shows its environment.
async fn start(owner: &EngineOwner) -> (u64, Option<PathBuf>) {
    let (socket, (pid, _)) = owner.ensure("slot-a").await.unwrap();
    let ask = b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let answer = broker_request(socket.to_str().unwrap(), ask).await;
    let body = answer.split("\r\n\r\n").nth(1).unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let shown = std::process::Command::new("/bin/ps")
        .args(["-wwE", "-o", "command=", "-p", &pid.to_string()])
        .test_output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    let folder = shown
        .split("DIRHELPER_USER_DIR_SUFFIX=")
        .nth(1)
        .map(|name| this_mac().unwrap().cache.join(name.trim()));
    if let Some(folder) = &folder {
        let name = folder.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(PREFIX) && folder.is_dir(), "{shown}");
    }
    (body["probes"].as_u64().unwrap() >> 16, folder)
}

async fn kept(fixture: &Fixture, owner: &EngineOwner) -> Option<Kept> {
    let offer = owner.assigned("slot-a").await.unwrap();
    let key = key(&offer, &this_mac().unwrap());
    Kept::load(std::path::Path::new(&fixture.config.base_path), &key)
}

async fn wait_kept(fixture: &Fixture, owner: &EngineOwner) -> Kept {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(kept) = kept(fixture, owner).await {
            return kept;
        }
        assert!(Instant::now() < deadline, "no graphics code was kept");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn one_start_leaves_nothing_for_the_next() {
    let fixture = fixture(0, "");
    let first = owner(&fixture, this_mac).await;
    // The first start of a new Home is today's start, and nothing was made before it.
    assert_eq!(kept(&fixture, &first).await, None);
    assert_eq!(start(&first).await, (COLD, None));
    assert_eq!(kept(&fixture, &first).await, None);
    first.release(Some("slot-a")).await.unwrap();
    let made = wait_kept(&fixture, &first).await;
    let mut earlier = Vec::new();
    for _ in 0..2 {
        // Each engine writes `left` and a folder that nobody may enter into its copy.
        let (seen, folder) = start(&first).await;
        assert_eq!(seen, WARM, "{seen:b}");
        let folder = folder.unwrap();
        assert!(folder.join("com.apple.metal/left").exists());
        first.release(Some("slot-a")).await.unwrap();
        assert!(!folder.exists(), "the copy goes away with its engine");
        assert!(!earlier.contains(&folder));
        earlier.push(folder);
        assert_eq!(kept(&fixture, &first).await.as_ref(), Some(&made));
    }
    let cache = this_mac().unwrap().cache;
    for folder in ["C", "T", "0"] {
        let other = cache.with_file_name(folder).join(other_name());
        assert!(!other.exists(), "the engine had a folder made: {other:?}");
    }
    // The kept result serves the next Home start as well.
    let second = owner(&fixture, this_mac).await;
    assert_eq!(start(&second).await.0, WARM);
    second.release(Some("slot-a")).await.unwrap();
}

#[tokio::test]
async fn a_changed_result_or_an_unusable_folder_starts_the_engine_as_before() {
    let fixture = fixture(0, "");
    let first = owner(&fixture, this_mac).await;
    start(&first).await;
    first.release(Some("slot-a")).await.unwrap();
    wait_kept(&fixture, &first).await;
    let elsewhere = || {
        let cache = "/nonexistent".into();
        this_mac().map(|mac| GraphicsHost { cache, ..mac })
    };
    let unusable = owner(&fixture, elsewhere).await;
    assert_eq!(start(&unusable).await, (COLD, None));
    unusable.release(Some("slot-a")).await.unwrap();
    let store = std::path::Path::new(&fixture.config.base_path).join("engine-graphics");
    let file = fs::read_dir(&store)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&file, b"changed").unwrap();
    assert_eq!(start(&first).await, (COLD, None));
    first.release(Some("slot-a")).await.unwrap();
    // It is made once more, and used again.
    wait_kept(&fixture, &first).await;
    assert_eq!(start(&first).await.0, WARM);
    first.release(Some("slot-a")).await.unwrap();
}

const STALL: &str = r#"struct stat info;
        if (!stat(argument(argc, argv, "-m"), &info) && info.st_mtime < 1000) sleep(600);"#;

fn stall_fixture(probe: &str, limit: Duration) -> (Fixture, fs::File) {
    let mut fixture = fixture(0, probe);
    let adapter = &mut fixture.config.extra["offers"][0]["adapter"];
    adapter["settings"]["health_timeout_ms"] = serde_json::json!(limit.as_millis() as u64);
    let model = fs::File::open(adapter["model"]["path"].as_str().unwrap()).unwrap();
    (fixture, model)
}

#[tokio::test]
async fn an_engine_that_ends_on_its_graphics_code_is_started_without() {
    let probe = format!("if (seen_graphics & 2) return 99; {STALL}");
    let (fixture, model) = stall_fixture(&probe, Duration::from_secs(9));
    let owner = owner(&fixture, this_mac).await;
    start(&owner).await;
    owner.release(Some("slot-a")).await.unwrap();
    wait_kept(&fixture, &owner).await;
    assert_eq!(start(&owner).await, (COLD, None));
    owner.release(Some("slot-a")).await.unwrap();
    // Discarding the copy still leaves a compiler that can stall on the next cold start.
    assert_eq!(stall_once(&fixture, &owner, model).await, COLD);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn a_stalled_cold_start_retries_before_the_question_times_out() {
    check_stalled_start(false).await;
}

#[tokio::test]
async fn a_single_stall_keeps_graphics_for_the_retry_and_the_next_question() {
    check_stalled_start(true).await;
}

async fn check_stalled_start(with_copy: bool) {
    let (fixture, model) = stall_fixture(STALL, Duration::from_secs(9));
    let owner = owner(&fixture, this_mac).await;
    let made = if with_copy {
        assert_eq!(start(&owner).await, (COLD, None));
        owner.release(Some("slot-a")).await.unwrap();
        Some(wait_kept(&fixture, &owner).await)
    } else {
        None
    };
    let seen = stall_once(&fixture, &owner, model).await;
    assert_eq!(seen, if with_copy { WARM } else { COLD });
    if with_copy {
        assert_eq!(kept(&fixture, &owner).await, made);
        owner.release(Some("slot-a")).await.unwrap();
        assert_eq!(start(&owner).await.0, WARM);
    }
    owner.release(None).await.unwrap();
}

// Only the first process sees the old modification time.
async fn stall_once(fixture: &Fixture, owner: &EngineOwner, model: fs::File) -> u64 {
    model
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    let change = async {
        while !engines(&fixture.config.base_path).1 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        model.set_modified(std::time::SystemTime::now()).unwrap();
    };
    let began = Instant::now();
    let ((seen, _), ()) = tokio::time::timeout(Duration::from_secs(9), async {
        tokio::join!(start(owner), change)
    })
    .await
    .unwrap();
    assert!(began.elapsed() >= Duration::from_secs(3));
    seen
}

// The owner and the test share a current-thread executor. Each start gets a
// different folder, so a previous engine cannot announce the next stall.
thread_local! {
    static STARTS: std::cell::RefCell<Option<mpsc::UnboundedSender<(PathBuf, Instant)>>> =
        const { std::cell::RefCell::new(None) };
    static WINDOW: std::cell::Cell<Option<oneshot::Sender<Instant>>> =
        const { std::cell::Cell::new(None) };
}

pub(in crate::provider::engine_owner) fn observe_window(
    launches: &std::collections::VecDeque<Instant>,
) {
    if let Some(tx) = WINDOW.take() {
        assert_eq!(launches.len(), LAUNCHES.0);
        let _ = tx.send(launches[0] + LAUNCHES.1);
    }
}

pub(in crate::provider::engine_owner) fn observe_start(child: &Running) {
    STARTS.with_borrow(|watch| {
        if let (Some(tx), Some(folder)) = (watch, &child.graphics) {
            let code = folder.plan(false).dir.join(engine_plan::Graphics::FOLDER);
            let _ = tx.send((code.join("stalled"), child.deadline));
        }
    });
}

async fn pass_stalls(
    mut starts: mpsc::UnboundedReceiver<(PathBuf, Instant)>,
    end: std::time::Instant,
) {
    // Startup reserves two thirds for the retry, then half of what is left
    // for the cold start. Advance only after each real child reports its stall.
    for (keep, parts) in [(2_u32, 3_u32), (1, 2)] {
        let (marker, deadline) = starts.recv().await.unwrap();
        tokio::task::spawn_blocking(move || {
            while !marker.is_file() {
                let left = end.saturating_duration_since(std::time::Instant::now());
                assert!(!left.is_zero(), "missing stall marker");
                std::thread::sleep(Duration::from_millis(5).min(left));
            }
        })
        .await
        .unwrap();
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::advance(remaining - remaining * keep / parts).await;
    }
}

// Blocking work inhibits Tokio's automatic advance. Give health probes and
// reaps a tick, but spend at most 3 s of the 10 s window in a 60 s run.
// The two explicit stall advances take another 5 1/3 s at most.
async fn drive_launch_clock() {
    let end = std::time::Instant::now() + START_WAIT;
    while std::time::Instant::now() < end {
        tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(20)))
            .await
            .unwrap();
        tokio::time::advance(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn an_engine_that_hangs_on_its_graphics_code_is_started_without() {
    let stall = STALL.replace("sleep(600)", r#"{ file("stalled", 1); sleep(600); }"#);
    let probe = format!("if (seen_graphics & 2) {{ {stall} }}");
    let limit = Duration::from_secs(8);
    let (fixture, model) = stall_fixture(&probe, limit);
    let first = owner(&fixture, this_mac).await;
    start(&first).await;
    first.release(Some("slot-a")).await.unwrap();
    wait_kept(&fixture, &first).await;
    // Fill the rate window with two quick starts and the question that stalls.
    let owner = owner(&fixture, this_mac).await;
    tokio::time::pause();
    tokio::select! {
        () = drive_launch_clock() => panic!("launch window test timed out"),
        () = check_launch_window(&fixture, &owner, model, limit) => {}
    }
}

async fn check_launch_window(
    fixture: &Fixture,
    owner: &EngineOwner,
    model: fs::File,
    limit: Duration,
) {
    let began = Instant::now();
    for _ in 0..2 {
        assert_eq!(start(owner).await.0, WARM);
        owner.release(Some("slot-a")).await.unwrap();
    }
    model
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    // The retry must leave time for the same question.
    let (tx, starts) = mpsc::unbounded_channel();
    STARTS.set(Some(tx));
    let end = std::time::Instant::now() + limit;
    let stalled = Instant::now();
    let (answer, ()) = tokio::time::timeout(limit, async {
        tokio::join!(start(owner), pass_stalls(starts, end))
    })
    .await
    .unwrap();
    STARTS.set(None);
    assert_eq!(answer, (COLD, None));
    assert!(stalled.elapsed() < limit);
    assert!(std::time::Instant::now() < end);
    assert_eq!(
        kept(fixture, owner).await,
        None,
        "it would hang the next Home"
    );
    owner.release(Some("slot-a")).await.unwrap();
    // A fourth question still waits for its turn.
    let (tx, window) = oneshot::channel();
    WINDOW.set(Some(tx));
    let end = std::time::Instant::now() + limit;
    let again = Instant::now();
    let answer = tokio::time::timeout(limit, async {
        let next = start(owner);
        tokio::pin!(next);
        // A slow launch alone cannot prove that the owner enforced the window.
        let opens = tokio::select! {
            biased;
            _ = &mut next => panic!("fourth start did not wait"),
            opens = window => opens.unwrap(),
        };
        assert!(opens >= began + LAUNCHES.1);
        tokio::time::advance(opens.saturating_duration_since(Instant::now())).await;
        next.await
    })
    .await
    .unwrap();
    assert_eq!(answer, (COLD, None));
    assert!(again.elapsed() < limit);
    assert!(std::time::Instant::now() < end);
    assert!(began.elapsed() >= LAUNCHES.1);
    owner.release(Some("slot-a")).await.unwrap();
}

/// This Home's live engines: is one making graphics code, does one serve prompts?
fn engines(base: &str) -> (bool, bool) {
    let copies = std::path::Path::new(base).join("provider-copies");
    // The first start makes this folder.
    let Ok(copies) = fs::canonicalize(copies) else {
        return (false, false);
    };
    let shown = std::process::Command::new("/bin/ps")
        .args(["-axww", "-o", "command="])
        .test_output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    let own = || {
        shown
            .lines()
            .filter(|line| line.starts_with(copies.to_str().unwrap()))
    };
    (
        own().any(|line| line.ends_with(" --list-devices")),
        own().any(|line| line.contains(" --gpu-layers ")),
    )
}

async fn wait_making(fixture: &Fixture) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !engines(&fixture.config.base_path).0 {
        assert!(Instant::now() < deadline, "the making did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn prompts_that_end_the_making_do_not_use_up_its_tries() {
    let fixture = fixture(3_000_000, "");
    let owner = owner(&fixture, this_mac).await;
    for _ in 0..3 {
        assert_eq!(start(&owner).await, (COLD, None));
        owner.release(Some("slot-a")).await.unwrap();
        wait_making(&fixture).await;
    }
    wait_kept(&fixture, &owner).await;
}

/// Tests that start a making share this, so a linger set by one cannot stretch another.
static LINGER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct LingerHold {
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl LingerHold {
    async fn millis(ms: u64) -> Self {
        let lock = LINGER_LOCK.lock().await;
        LINGER.store(ms, std::sync::atomic::Ordering::Relaxed);
        Self { _lock: lock }
    }
}

impl Drop for LingerHold {
    fn drop(&mut self) {
        LINGER.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tokio::test]
async fn a_linger_ends_with_the_test_that_asked_for_it() {
    {
        let _hold = LingerHold::millis(6_000).await;
        assert_eq!(LINGER.load(std::sync::atomic::Ordering::Relaxed), 6_000);
    }
    assert_eq!(LINGER.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_prompt_ends_the_making_before_its_engine_starts() {
    // The ended making lives on for longer than this engine needs to start, however long.
    let _linger = LingerHold::millis(6_000).await;
    let fixture = fixture(60_000_000, "");
    let owner = owner(&fixture, this_mac).await;
    start(&owner).await;
    owner.release(Some("slot-a")).await.unwrap();
    wait_making(&fixture).await;
    let answered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (stop, base) = (answered.clone(), fixture.config.base_path.clone());
    let looking = std::thread::spawn(move || {
        let mut both = false;
        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            both |= engines(&base) == (true, true);
        }
        both
    });
    let prompt = Instant::now();
    assert_eq!(start(&owner).await, (COLD, None));
    answered.store(true, std::sync::atomic::Ordering::Release);
    assert!(!looking.join().unwrap(), "two engines of one Home at once");
    assert!(prompt.elapsed() < Duration::from_secs(30), "it waited");
    assert_eq!(engines(&fixture.config.base_path), (false, true));
    assert_eq!(kept(&fixture, &owner).await, None);
    owner.release(Some("slot-a")).await.unwrap();
}

#[tokio::test]
async fn the_next_home_start_removes_what_a_crash_left() {
    let cache = this_mac().unwrap().cache;
    let leave = |live: bool| {
        let mut name = tempfile::Builder::new();
        let name = name
            .prefix(PREFIX)
            .permissions(fs::Permissions::from_mode(0o700));
        let dir = name.tempdir_in(&cache).unwrap();
        let lock = crate::provider::checked_executable::create_ipc_liveness_lock(dir.path());
        let shut = dir.path().join("com.apple.metal/shut");
        fs::create_dir_all(&shut).unwrap();
        fs::write(shut.join("left"), b"left").unwrap();
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o0)).unwrap();
        (dir.keep(), live.then_some(lock.unwrap()))
    };
    let ((dead, _), (live, lock)) = (leave(false), leave(true));
    let home = tempfile::tempdir().unwrap();
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
    crate::provider::recover_verified_copies(home.path()).unwrap();
    assert!(!dead.exists());
    assert!(live.exists(), "another Home's engine keeps its folder");
    // A link in the folder's place is removed. What it names stays as it is.
    let outside = tempfile::tempdir().unwrap();
    let theirs = outside.path().join("theirs");
    fs::create_dir(&theirs).unwrap();
    for folder in [outside.path(), &theirs] {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o750)).unwrap();
    }
    let link = |dir: &std::path::Path| {
        let code = dir.join("com.apple.metal");
        fs::set_permissions(code.join("shut"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&code).unwrap();
        std::os::unix::fs::symlink(outside.path(), &code).unwrap();
    };
    link(&live);
    let folder = Folder::for_test(&cache).unwrap();
    let own = folder.plan(false).dir;
    fs::create_dir(own.join("com.apple.metal/shut")).unwrap();
    link(&own);
    drop(folder);
    assert!(!own.exists());
    drop(lock);
    crate::provider::recover_verified_copies(home.path()).unwrap();
    assert!(!live.exists());
    for folder in [outside.path(), &theirs] {
        let mode = fs::symlink_metadata(folder).unwrap().mode() & 0o7777;
        assert_eq!(mode, 0o750, "{folder:?} is not the engine's");
    }
}

/// Whatever a boxed engine can leave in its folder goes away, and nothing else.
#[tokio::test]
async fn a_deep_locked_folder_goes_away_and_what_its_links_name_stays() {
    let cache = this_mac().unwrap().cache;
    let theirs = tempfile::tempdir().unwrap();
    fs::write(theirs.path().join("file"), b"theirs").unwrap();
    fs::set_permissions(theirs.path(), fs::Permissions::from_mode(0o750)).unwrap();
    let folder = Folder::for_test(&cache).unwrap();
    let (dir, mut deep) = (folder.plan(false).dir, vec![]);
    let mut at = dir.join("com.apple.metal");
    for level in 0..150 {
        fs::write(at.join("file"), b"x").unwrap();
        std::os::unix::fs::symlink(theirs.path(), at.join("link")).unwrap();
        at = at.join(["d", "e"][level % 2]);
        fs::create_dir(&at).unwrap();
        deep.push(at.clone());
    }
    for folder in deep.iter().rev() {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o0)).unwrap();
    }
    drop(folder);
    assert!(!dir.exists());
    assert_eq!(fs::read(theirs.path().join("file")).unwrap(), b"theirs");
    let mode = fs::metadata(theirs.path()).unwrap().mode() & 0o7777;
    assert_eq!(mode, 0o750);
}

/// A process that holds a gigabyte needs some time to end. Its birth is gone long before.
#[tokio::test]
async fn the_wait_lasts_until_a_large_process_has_really_ended() {
    let home = tempfile::tempdir().unwrap();
    let (source, large) = (home.path().join("large.c"), home.path().join("large"));
    let text = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(void) {
    int ready[2]; char byte; if (pipe(ready)) return 1;
    int child = fork();
    if (!child) { close(0); close(1); close(2); size_t held = (size_t)1 << 30; char *all = malloc(held); memset(all, 1, held); write(ready[1], all, 1); pause(); }
    read(ready[0], &byte, 1); printf("%d", child); return 0;
}
"#;
    fs::write(&source, text).unwrap();
    let mut build = std::process::Command::new("cc");
    let built = build
        .arg(&source)
        .arg("-o")
        .arg(&large)
        .test_status()
        .unwrap();
    assert!(built.success());
    // A failed wait removes its folder, so macOS checks it first.
    elastos_common::first_check::let_macos_check([large.clone()]);
    for _ in 0..3 {
        // Its parent has ended, as a watcher that was ended first.
        // A file takes its answer: a pipe would stay open for as long as the large one lives.
        let answer = home.path().join("answer");
        let mut started = std::process::Command::new(&large);
        started.stdin(std::process::Stdio::null());
        started.stderr(std::process::Stdio::null());
        started.stdout(fs::File::create(&answer).unwrap());
        let mut started = started.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while started.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the large process did not start");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let pid: u32 = fs::read_to_string(&answer).unwrap().parse().unwrap();
        let birth = local_model_broker::process_birth(pid).unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        let gone = tokio::time::timeout(Duration::from_secs(30), until_gone((pid, birth)));
        gone.await.expect("the large process ends");
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0, "it still ends");
    }
}

/// The system may be unable to end an engine. Home then neither waits for ever nor says it is gone.
#[tokio::test]
async fn a_making_that_cannot_be_ended_is_reported() {
    let fixture = fixture(0, "");
    let owner = owner(&fixture, this_mac).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let (making, running) = Making::stuck(offer);
    tokio::time::pause();
    let asked = Instant::now();
    assert!(making.stop().await.unwrap_err().contains("has not ended"));
    assert!(asked.elapsed() < Duration::from_secs(60));
    assert!(!making.has_ended());
    drop(running);
    making.stop().await.unwrap();
    assert!(making.has_ended());
}

fn two_offers(fixture: &mut Fixture) {
    let mut b = fixture.config.extra["offers"][0].clone();
    b["id"] = serde_json::json!("b");
    fixture.config.extra["offers"]
        .as_array_mut()
        .unwrap()
        .push(b);
    fixture.config.extra["runtime_local_sockets"]["b"] = serde_json::json!("slot-b");
    fixture.config.extra["runtime_engine_receipts"]["b"] =
        fixture.config.extra["runtime_engine_receipts"]["a"].clone();
}

/// One held making at a time: the owner takes it from one shared slot.
static HELD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Stuck = (
    EngineOwner,
    Arc<Making>,
    tokio::sync::watch::Sender<()>,
    tokio::sync::MutexGuard<'static, ()>,
);

async fn stuck_making(fixture: &Fixture) -> Stuck {
    let held = HELD_LOCK.lock().await;
    let owner = owner(fixture, this_mac).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let (making, running) = Making::stuck(offer);
    let making = Arc::new(making);
    owner.hold_making_for_test(making.clone()).await;
    (owner, making, running, held)
}

async fn wait_until_asked(making: &Making) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !making.asked_to_end() {
        assert!(
            Instant::now() < deadline,
            "the start did not ask the making to end"
        );
        tokio::task::yield_now().await;
    }
}

async fn start_in_flight(
    owner: &EngineOwner,
    making: &Making,
) -> tokio::task::JoinHandle<Result<(PathBuf, Generation), StartRefusal>> {
    let owner = owner.clone();
    let starting = tokio::spawn(async move { owner.ensure("slot-a").await });
    wait_until_asked(making).await;
    starting
}

async fn ended_owner(
    making: &Making,
    running: tokio::sync::watch::Sender<()>,
    owner: &EngineOwner,
) {
    drop(running);
    making.stop().await.unwrap();
    owner.release(None).await.unwrap();
}

/// The fixture's settings once its models are withdrawn.
fn retired(fixture: &Fixture) -> ProviderConfig {
    let mut config = fixture.config.clone();
    config.extra["offers"] = serde_json::json!([]);
    config.extra["runtime_local_sockets"] = serde_json::json!({});
    config.extra["runtime_engine_receipts"] = serde_json::json!({});
    config
}

async fn says_it_has_not_ended(answer: impl std::future::Future<Output = Result<(), String>>) {
    let asked = Instant::now();
    let ended = answer.await;
    assert!(asked.elapsed() < Duration::from_secs(60));
    let reason = ended.expect_err("it said the making had ended");
    assert!(reason.contains("has not ended"), "{reason}");
}

/// A prompt gets the error, and no engine starts beside a making that cannot end.
#[tokio::test]
async fn a_prompt_starts_no_engine_beside_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making(&fixture).await;
    let starting = start_in_flight(&owner, &making).await;
    // Only the wait for the making is skipped: an engine that did start would need real time.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    let refused = starting.await.unwrap().unwrap_err().refusal;
    assert!(refused.contains("has not ended"), "{refused}");
    assert!(owner.network_isolation().await.is_none());
    assert_eq!(engines(&fixture.config.base_path), (false, false));
    ended_owner(&making, running, &owner).await;
}

/// Neither may a release or a retire say so while no engine starts or runs.
#[tokio::test]
async fn an_idle_release_or_retire_reports_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making(&fixture).await;
    tokio::time::pause();
    says_it_has_not_ended(owner.release(None)).await;
    says_it_has_not_ended(owner.release(Some("slot-a"))).await;
    says_it_has_not_ended(owner.refresh(&mut retired(&fixture))).await;
    tokio::time::resume();
    ended_owner(&making, running, &owner).await;
}

/// Release of everything, while a start waits, must not say the making has ended.
#[tokio::test]
async fn a_release_of_everything_reports_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making(&fixture).await;
    let starting = start_in_flight(&owner, &making).await;
    tokio::time::pause();
    says_it_has_not_ended(owner.release(None)).await;
    let _ = starting.await.unwrap();
    tokio::time::resume();
    ended_owner(&making, running, &owner).await;
}

/// Release of another model, while a start waits, must not say the making has ended.
#[tokio::test]
async fn a_release_of_another_model_reports_a_making_that_has_not_ended() {
    let mut fixture = fixture(0, "");
    two_offers(&mut fixture);
    let (owner, making, running, _held) = stuck_making(&fixture).await;
    let starting = start_in_flight(&owner, &making).await;
    tokio::time::pause();
    says_it_has_not_ended(owner.release(Some("slot-b"))).await;
    let _ = starting.await.unwrap();
    tokio::time::resume();
    ended_owner(&making, running, &owner).await;
}

/// Retiring the model, while a start waits, must not say the making has ended.
#[tokio::test]
async fn a_retired_model_reports_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making(&fixture).await;
    let starting = start_in_flight(&owner, &making).await;
    tokio::time::pause();
    says_it_has_not_ended(owner.refresh(&mut retired(&fixture))).await;
    let _ = starting.await.unwrap();
    tokio::time::resume();
    ended_owner(&making, running, &owner).await;
}

async fn stuck_making_while_engine_runs(fixture: &Fixture) -> Stuck {
    let held = HELD_LOCK.lock().await;
    let owner = owner(fixture, this_mac).await;
    start(&owner).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let (making, running) = Making::stuck(offer);
    let making = Arc::new(making);
    owner.hold_making_for_test(making.clone()).await;
    (owner, making, running, held)
}

/// Release of the running model must not say a making that cannot end has ended.
#[tokio::test]
async fn a_release_while_the_engine_runs_reports_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making_while_engine_runs(&fixture).await;
    says_it_has_not_ended(owner.release(Some("slot-a"))).await;
    ended_owner(&making, running, &owner).await;
}

/// Retiring the running model must not say a making that cannot end has ended.
#[tokio::test]
async fn a_retire_while_the_engine_runs_reports_a_making_that_has_not_ended() {
    let fixture = fixture(0, "");
    let (owner, making, running, _held) = stuck_making_while_engine_runs(&fixture).await;
    says_it_has_not_ended(owner.refresh(&mut retired(&fixture))).await;
    ended_owner(&making, running, &owner).await;
}

/// The engine's own process, also when its watcher hangs, is gone when the stop returns.
#[tokio::test]
async fn an_ended_making_is_gone_even_when_its_watcher_hangs() {
    let _linger = LINGER_LOCK.lock().await;
    LINGER.store(0, std::sync::atomic::Ordering::Relaxed);
    let fixture = fixture(60_000_000, "");
    let owner = owner(&fixture, this_mac).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    for _ in 0..5 {
        let failures = Arc::default();
        let making = Making::start(offer.clone(), authority(), host(this_mac), failures);
        wait_making(&fixture).await;
        let copies = fs::canonicalize(&fixture.config.base_path).unwrap();
        let shown = std::process::Command::new("/bin/ps")
            .args(["-axww", "-o", "pid=,ppid=,command="])
            .test_output()
            .unwrap();
        let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
        let line = shown.lines().find(|line| {
            line.contains(copies.to_str().unwrap()) && line.ends_with(" --list-devices")
        });
        let mut ids = line.unwrap().split_whitespace();
        let mut id = || ids.next().unwrap().parse::<i32>().unwrap();
        let (engine, watcher) = (id(), id());
        assert_eq!(unsafe { libc::kill(watcher, libc::SIGSTOP) }, 0);
        let asked = Instant::now();
        making.stop().await.unwrap();
        assert!(
            asked.elapsed() < Duration::from_secs(10),
            "it waited for the watcher"
        );
        let gone = |pid: i32| unsafe { libc::kill(pid, 0) } != 0;
        assert!(gone(engine), "the engine outlived the stop");
        assert!(gone(watcher));
    }
}

/// Wait longer than a making needs to begin.
async fn wait_past_the_begin() {
    tokio::time::sleep(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn nothing_is_made_after_everything_was_released_or_the_provider_ended() {
    let fixture = fixture(60_000_000, "");
    let base = &fixture.config.base_path;
    for provider_ends in [false, true] {
        // An engine still runs.
        let first = owner(&fixture, this_mac).await;
        start(&first).await;
        if provider_ends {
            first.provider_exited().await;
        }
        first.release(None).await.unwrap();
        wait_past_the_begin().await;
        assert_eq!(engines(base), (false, false));
        // The making runs: it is gone when the release says so.
        let second = owner(&fixture, this_mac).await;
        start(&second).await;
        second.release(Some("slot-a")).await.unwrap();
        wait_making(&fixture).await;
        if provider_ends {
            second.provider_exited().await;
        }
        second.release(None).await.unwrap();
        assert_eq!(engines(base), (false, false));
    }
}

#[tokio::test]
async fn nothing_is_made_for_a_retired_model() {
    let fixture = fixture(60_000_000, "");
    let base = &fixture.config.base_path;
    // It is retired while its engine runs, and then while its graphics code is made.
    let first = owner(&fixture, this_mac).await;
    start(&first).await;
    first.refresh(&mut retired(&fixture)).await.unwrap();
    wait_past_the_begin().await;
    assert_eq!(engines(base), (false, false));
    let second = owner(&fixture, this_mac).await;
    start(&second).await;
    second.release(Some("slot-a")).await.unwrap();
    wait_making(&fixture).await;
    second.refresh(&mut retired(&fixture)).await.unwrap();
    assert_eq!(engines(base), (false, false));
}

#[tokio::test]
async fn a_making_that_is_ended_at_once_is_no_failure() {
    let _linger = LINGER_LOCK.lock().await;
    let fixture = fixture(0, "");
    let owner = owner(&fixture, this_mac).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for _ in 0..3 {
        let host = host(this_mac);
        let making = Making::start(offer.clone(), authority(), host, failures.clone());
        making.stop().await.unwrap();
        assert!(making.has_ended());
    }
    assert_eq!(failures.load(std::sync::atomic::Ordering::Acquire), 0);
    assert_eq!(kept(&fixture, &owner).await, None);
}

#[test]
fn nothing_kept_means_no_folder() {
    let fixture = Fixture::new();
    let base = PathBuf::from(&fixture.config.base_path);
    let offer = &fixture.config.extra["offers"][0];
    let receipt = &fixture.config.extra["runtime_engine_receipts"]["a"];
    let offer = Offer::admit(offer, receipt.as_str().unwrap(), &base, "slot-a".into());
    let none: Option<Folder> = for_start(&offer.unwrap(), host(this_mac));
    assert!(none.is_none());
}

/// macOS's own answer inside the box of an engine: its folder with the one service, none without.
#[test]
fn the_engine_finds_its_folder_only_through_the_one_service() {
    let home = tempfile::tempdir_in("/private/tmp").unwrap();
    let home = fs::canonicalize(home.path()).unwrap();
    let (libs, weight) = (home.join("libs"), home.join("weight"));
    fs::create_dir(&libs).unwrap();
    fs::write(&weight, b"weight").unwrap();
    let (source, ask) = (home.join("ask.c"), libs.join("ask"));
    let text = r#"#include <stdio.h>
#include <unistd.h>
int main(void) { char path[1024] = ""; confstr(_CS_DARWIN_USER_CACHE_DIR, path, sizeof path); fputs(path, stdout); return 0; }
"#;
    fs::write(&source, text).unwrap();
    let mut build = std::process::Command::new("cc");
    let built = build
        .arg(&source)
        .arg("-o")
        .arg(&ask)
        .test_status()
        .unwrap();
    assert!(built.success());
    let folder = Folder::for_test(&this_mac().unwrap().cache).unwrap();
    let plan = folder.plan(false);
    let name = plan.dir.file_name().unwrap().to_owned();
    let inputs = engine_plan::EngineInputs {
        copy: ask.clone(),
        lib_dir: libs,
        weight: weight.clone(),
        bind_dir: home.join("bind"),
        netns: Default::default(),
        graphics: Some(plan.clone()),
    };
    let rules = engine_plan::render_macos(&authority(), &inputs, &weight).unwrap();
    let lookup =
        "(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.membership\"))\n";
    assert_eq!(rules.matches(lookup).count(), 1);
    let answer = |rules: &str| {
        let mut boxed = std::process::Command::new("/usr/bin/sandbox-exec");
        boxed.args(["-p", rules]).arg(&ask).env_clear();
        boxed.env("DIRHELPER_USER_DIR_SUFFIX", &name);
        let shown = boxed.test_output().unwrap();
        assert!(shown.status.success(), "{shown:?}");
        String::from_utf8(shown.stdout).unwrap()
    };
    let found = answer(&rules);
    assert_eq!(fs::canonicalize(found).unwrap(), plan.dir);
    assert_eq!(answer(&rules.replace(lookup, "")), "");
}
