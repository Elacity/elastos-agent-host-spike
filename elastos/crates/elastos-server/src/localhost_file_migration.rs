//! The localhost file-key walker.
//!
//! A migration problem does not stop Home (`api/routes.rs` `health`,
//! `api/server.rs` `ServeDir`). The localhost helper and `/api/localhost`
//! routes stay off with one sentence: the relative path, the cause, and what
//! to do (move the named file out of its folder, then restart). A bare
//! `MyWebSite` or `Public` file stays plaintext. An old device-key envelope
//! on those roots, sealed by a `localhost://` write, is rekeyed. Nothing
//! starts unfenced.
//!
//! `identity/localhost-file-key-v1` is format `1` plus
//! SHA-256(`elastos-localhost-file-key-fingerprint-v1\0` || file key). A
//! different fingerprint leaves files untouched while any of the five roots
//! is present (restored or copied folder, changed device key). Restoring the
//! matching identity/device.key makes that fingerprint match again, and the
//! files stay. Moving AppCapsules, ElastOS, Local, Users, and UsersAI aside,
//! so those roots are absent, makes the next start write a marker for this
//! device key and turn local apps on with an empty store. That decision runs
//! in `prepare_localhost_files` before startup creates the roots: gateway and
//! `home --browser` call it before the auth lock under `ElastOS`, and serve
//! calls it before `ensure_file_backed_roots`. When any of the five is already
//! present, that call does not walk. An empty root that
//! is still present is not moved aside. A matching (done) marker does no walk. A new-format header and a plain file are settled unread.
//! Pass 1 verifies each old file and keeps nothing. A refusal in that pass leaves every old file in place. Pass 2 rewrites; an ordinary start runs one bringup (not three).
//! Home binds first; the check runs in the background ("checking local app files"). When it finds an old file, local apps stay off ("Local app files are moving") until the second pass ends. While files still need moving (the marker is not current) and an update is in progress (`update_can_roll_back`, read on every check tick, never kept), nothing moves, no marker is written, and local apps stay off with `LOCALHOST_FILES_PENDING_UPDATE`; when the update finishes, the next tick moves the files and turns local apps on, with no restart. A damaged or copied receipt, or a request whose controller is gone, is not an update in progress. A Home whose files already moved is never held by update state.
//! The second pass walks again and rekeys one file at a time. A crash in the middle of the move is finished by the next start. A later
//! start opens each file once; a new-format header or a plain file is settled
//! unread, and the done marker skips the walk. The walk logs a count every few
//! seconds. A waiter on `identity/localhost-file-key.lock` logs that. The walk
//! runs from `setup_server_infrastructure`. `elastos serve` binds HTTP first,
//! then the background check finishes in `apply`. `elastos serve` takes
//! `host_lock.rs` `start_host_for_agents` before that (`serve_cmd.rs`
//! `run_serve`) and skips the lock when
//! `ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST=1`. `elastos gateway`, including
//! its public mode, and `elastos home --browser` take that same lock and call
//! `prepare_localhost_files` only after the lock is held, before auth creates
//! `ElastOS` (`gateway_cmd.rs`). A second one of these stops with "another ElastOS
//! host already owns". Gateway and `home --browser` call
//! `setup_gateway_infrastructure` or `setup_control_plane_infrastructure`
//! (`spawn_host_providers` is false). They run this same walk. A foreign, undecryptable, cut-off or damaged old-format file turns local apps off, and the sentence names it and says to move it out of the folder, then restart. They register the refusing provider so
//! System can show the sentence. They do not spawn the localhost helper.
//! Update and the provider host take the same lock and do not run this walk.
//! `elastos run` of a data capsule and `elastos open` call `serve_web_capsule`
//! (`main.rs`), which walks and does not take the host lock. `elastos capsule`
//! attaches to a running runtime and does not walk. `elastos run`, `elastos open`,
//! and a host can therefore overlap.
//! After the migration lock is held, again after pass 1, and again immediately
//! before the done marker, the walk reads `update_can_roll_back`. The walk
//! holds the file-move lock for a rewrite and for the marker write, including
//! a marker write when pass 1 held no old file. The update controller takes
//! that lock before it starts and waits while the walk holds it. A terminal
//! update and the installer take that lock before they prepare a release,
//! and refuse while the walk holds it. Under the
//! lock, pass two reads `update_can_roll_back` again before a
//! file is replaced. An update that began while the walk waited for the
//! migration lock, or while pass 1 read, defers with the pending-update
//! sentence, including when pass 1 held no old file. No file is rewritten and
//! no marker is written. The background check does
//! not keep the device key while it waits. The next tick reads
//! `identity/device.key` again.
//! They cannot mix keys: on Unix the file key is HKDF-SHA256 of the device key
//! (info `elastos-localhost-file-v1`), and the migration lock lets one walk
//! write at a time. On Windows the helper still receives the device key, and
//! this slice does not rewrite files there.
//! `two_homes_on_one_data_folder_finish_on_one_key` runs two processes on one
//! folder and both finish on that same file key. A helper already running in
//! the other process is not stopped. A new inode keeps a mode that is a subset
//! of `0600`, else `0600`, and drops ACLs and extended attributes. Plaintext is
//! zeroized. The inode, the length, and the modification and change times,
//! including nanoseconds, are checked again after the temporary file is synced
//! and before `rename`. After that check returns and before `rename` returns, a
//! same-user swap can still replace the file. This platform has no
//! inode-conditional rename. Every rewrite temp lives in
//! `identity/localhost-file-migration`. The name is a counter. A journal in
//! that directory maps the counter to the original path. Rename stays on the
//! original's filesystem. A different filesystem is refused by name: the
//! sentence names the file and the private directory, says they are on
//! different volumes, and the original stays. Cleanup and crash recovery read
//! and delete only in that directory. A journal that names an absolute path,
//! a parent path, or a symlinked entry refuses, and cleanup deletes nothing.
//! A partial or unreadable temp there is removed, and the next walk migrates
//! the original again. A file in a user root keeps its name and its bytes.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
use anyhow::Context as _;
use elastos_common::localhost::file_backed_prefixes;
use elastos_runtime::provider;

#[cfg(unix)]
const LOCALHOST_FILE_KEY_INFO: &[u8] = b"elastos-localhost-file-v1";
#[cfg(unix)]
const LOCALHOST_MIGRATION_MARKER: &str = "localhost-file-key-v1";
#[cfg(unix)]
const LOCALHOST_MIGRATION_LOCK: &str = "localhost-file-key.lock";
#[cfg(unix)]
const LOCALHOST_MIGRATION_RECORD: &[u8] = b"elastos-localhost-file-v1\n";
#[cfg(all(unix, test))]
const LOCALHOST_REWRITE_SUFFIX: &str = ".elastos-localhost-file-key-v1.tmp";
#[cfg(unix)]
const ENVELOPE_HEADER: usize = 64;
#[cfg(unix)]
const FINGERPRINT_DOMAIN: &[u8] = b"elastos-localhost-file-key-fingerprint-v1\0";
/// Local-app roots whose files are sealed. `identity/` and `did/` are not here.
#[cfg(unix)]
pub(crate) const LOCALHOST_ENCRYPTED_ROOTS: &[&str] =
    &["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"];
/// Bare files stay plaintext. An old device-key envelope was a `localhost://` write.
#[cfg(unix)]
const LOCALHOST_URI_SEALED_ROOTS: &[&str] = &["MyWebSite", "Public"];

#[cfg(all(unix, test))]
type MigrationReplaceHook = Box<dyn Fn(&Path)>;

#[cfg(all(unix, test))]
thread_local! {
    pub(crate) static FAIL_PENDING_MARKER: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static WRITE_BUDGET: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static WRITE_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static CREATE_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static BEFORE_REPLACE: std::cell::RefCell<Option<MigrationReplaceHook>> =
        std::cell::RefCell::new(None);
    static BEFORE_RENAME: std::cell::RefCell<Option<MigrationReplaceHook>> =
        std::cell::RefCell::new(None);
    #[cfg(test)]
    static BEFORE_WALK: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    #[cfg(test)]
    static DURING_WALK: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    static DURING_PASS_TWO: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    static BEFORE_FILE_MOVE_CLAIM: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    static BEFORE_MARKER: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    static PROGRESS_CLOCK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static BYTES_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static OPENS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static FILE_KEY_CONFIGS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static LEGACY_PREPARE_KEY_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static RESERVE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next reserve for an old file's bytes fails, as when memory runs out.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_reserve_failure(fail: bool) {
    RESERVE_FAILS.with(|slot| slot.set(fail));
}

/// Stops the walk after this many migration writes. `None` writes normally.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_write_budget(budget: Option<u32>) {
    WRITE_BUDGET.with(|slot| slot.set(budget));
}

/// The next rewrite reports this raw OS code instead of writing. The test
/// uses it for a full disk. The code stays set until the test clears it.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_write_error(code: Option<i32>) {
    WRITE_ERROR.with(|slot| slot.set(code));
}

/// The next create of `identity/` or of the lock file reports this raw OS
/// code instead of creating the path. The test uses it for a full disk.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_create_error(code: Option<i32>) {
    CREATE_ERROR.with(|slot| slot.set(code));
}

/// Runs once for each file, after the bytes are read and before they are
/// replaced. The test uses this to change the file mid-walk.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_before_replace(hook: Option<MigrationReplaceHook>) {
    BEFORE_REPLACE.with(|slot| *slot.borrow_mut() = hook);
}

/// Runs after the temporary file is synced and before `rename`.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_before_rename(hook: Option<MigrationReplaceHook>) {
    BEFORE_RENAME.with(|slot| *slot.borrow_mut() = hook);
}

#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_before_walk(hook: Option<Box<dyn Fn()>>) {
    BEFORE_WALK.with(|slot| *slot.borrow_mut() = hook);
}

/// Runs while pass 1 is reading a file, after the pre-walk rollback check.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_during_walk(hook: Option<Box<dyn Fn()>>) {
    DURING_WALK.with(|slot| *slot.borrow_mut() = hook);
}

/// Pauses at the start of pass two, after the update-start lock is held.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_during_pass_two(hook: Option<Box<dyn Fn()>>) {
    DURING_PASS_TWO.with(|slot| *slot.borrow_mut() = hook);
}

/// Runs after the unlocked pass-two rollback check and before the file-move claim.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_before_file_move_claim(hook: Option<Box<dyn Fn()>>) {
    BEFORE_FILE_MOVE_CLAIM.with(|slot| *slot.borrow_mut() = hook);
}

/// Runs after the marker's rollback check and before the marker is written.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_before_marker(hook: Option<Box<dyn Fn()>>) {
    BEFORE_MARKER.with(|slot| *slot.borrow_mut() = hook);
}

/// Sets the progress clock. `None` uses the wall clock. A test moves this
/// forward inside the walk, so the progress row does not sleep.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_progress_clock(now: Option<u64>) {
    PROGRESS_CLOCK.with(|slot| slot.set(now));
}

/// Bytes the walk read from file bodies since the last take. A header-only
/// decision stays within the header size.
#[cfg(all(unix, test))]
pub(crate) fn take_localhost_migration_bytes_read() -> u64 {
    BYTES_READ.with(|slot| slot.replace(0))
}

/// File-content opens since the last take. A stat of a settled file is not an open.
#[cfg(all(unix, test))]
pub(crate) fn take_localhost_migration_opens() -> u64 {
    OPENS.with(|slot| slot.replace(0))
}

#[cfg(all(unix, test))]
pub(crate) fn take_legacy_prepare_key_reads() -> u64 {
    LEGACY_PREPARE_KEY_READS.with(|slot| slot.replace(0))
}

#[cfg(all(unix, test))]
fn note_open() {
    OPENS.with(|slot| slot.set(slot.get() + 1));
}

#[cfg(all(unix, not(test)))]
fn note_open() {}

#[cfg(all(unix, test))]
fn note_bytes_read(n: usize) {
    BYTES_READ.with(|slot| slot.set(slot.get() + n as u64));
}

#[cfg(all(unix, not(test)))]
fn note_bytes_read(_n: usize) {}

#[cfg(all(unix, test))]
fn charge_migration_write() -> anyhow::Result<()> {
    WRITE_BUDGET.with(|budget| {
        let Some(left) = budget.get() else {
            return Ok(());
        };
        if left == 0 {
            return Err(anyhow::anyhow!(
                "localhost file migration stopped at a write; local apps stayed off"
            ));
        }
        budget.set(Some(left - 1));
        Ok(())
    })
}

#[cfg(all(unix, not(test)))]
fn charge_migration_write() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(all(unix, test))]
fn injected_write_error() -> Option<std::io::Error> {
    WRITE_ERROR.with(|slot| slot.get().map(std::io::Error::from_raw_os_error))
}

#[cfg(all(unix, test))]
fn injected_create_error() -> Option<std::io::Error> {
    CREATE_ERROR.with(|slot| slot.get().map(std::io::Error::from_raw_os_error))
}

#[cfg(all(unix, not(test)))]
fn injected_create_error() -> Option<std::io::Error> {
    None
}

#[cfg(all(unix, test))]
fn run_before_replace(path: &Path) {
    let hook = BEFORE_REPLACE.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook(path);
        BEFORE_REPLACE.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, not(test)))]
fn run_before_replace(_path: &Path) {}

#[cfg(all(unix, test))]
fn run_before_rename(path: &Path) {
    let hook = BEFORE_RENAME.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook(path);
        BEFORE_RENAME.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, not(test)))]
fn run_before_rename(_path: &Path) {}

#[cfg(all(unix, test))]
fn run_before_walk() {
    let hook = BEFORE_WALK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
        BEFORE_WALK.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, test))]
fn run_during_walk() {
    let hook = DURING_WALK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
        DURING_WALK.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, test))]
fn run_during_pass_two() {
    let hook = DURING_PASS_TWO.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
        DURING_PASS_TWO.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, test))]
fn run_before_file_move_claim() {
    let hook = BEFORE_FILE_MOVE_CLAIM.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
        BEFORE_FILE_MOVE_CLAIM.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, test))]
fn run_before_marker() {
    let hook = BEFORE_MARKER.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
        BEFORE_MARKER.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

#[cfg(all(unix, test))]
fn note_migration_lock_wait() {
    if let Ok(path) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_WAIT_PROBE") {
        let _ = std::fs::write(path, b"waiting");
    }
}

#[cfg(all(unix, test))]
fn kill_checkpoint(point: &str) {
    let Ok(want) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_KILL_AT") else {
        return;
    };
    if want != point {
        return;
    }
    if let Ok(root) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_ROOT") {
        use std::io::Write;

        // The parent sends SIGKILL as soon as the probe appears.
        let mut probe = tempfile::NamedTempFile::new_in(&root).unwrap();
        probe.write_all(point.as_bytes()).unwrap();
        probe.as_file().sync_all().unwrap();
        probe.persist(Path::new(&root).join("kill-probe")).unwrap();
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
}

/// Writes a few bytes, then stops, so a kill leaves a short temp.
#[cfg(all(unix, test))]
fn kill_after_short_write(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let Ok(want) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_KILL_AT") else {
        return Ok(());
    };
    if want != "temp-short" {
        return Ok(());
    }
    let n = bytes.len().min(8);
    file.write_all(&bytes[..n])?;
    file.sync_all()?;
    kill_checkpoint("temp-short");
    Ok(())
}

#[cfg(unix)]
thread_local! {
    static MIGRATION_ROOT: std::cell::RefCell<std::path::PathBuf> =
        const { std::cell::RefCell::new(std::path::PathBuf::new()) };
    static PROGRESS_AT: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    static CANON_ROOT: std::cell::RefCell<std::path::PathBuf> = const { std::cell::RefCell::new(std::path::PathBuf::new()) };
    static HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PASS_TWO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(unix)]
fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(unix)]
fn progress_now() -> u64 {
    #[cfg(test)]
    if let Some(now) = PROGRESS_CLOCK.with(|slot| slot.get()) {
        return now;
    }
    unix_secs()
}

#[cfg(unix)]
fn set_migration_root(root: &Path) {
    MIGRATION_ROOT.with(|slot| *slot.borrow_mut() = root.to_path_buf());
    PROGRESS_AT.with(|slot| slot.set((0, progress_now())));
}

/// Tests plant a rewrite temp with the same relative name the walk hashes.
#[cfg(all(unix, test))]
pub(crate) fn set_localhost_migration_root_for_test(root: &Path) {
    set_migration_root(root);
}

#[cfg(unix)]
fn relative_os_path(path: &Path) -> PathBuf {
    MIGRATION_ROOT.with(|root| {
        let root = root.borrow();
        if path == root.as_path() {
            PathBuf::from(root.file_name().unwrap_or(path.as_os_str()))
        } else {
            path.strip_prefix(root.as_path())
                .unwrap_or(path)
                .to_path_buf()
        }
    })
}

#[cfg(unix)]
fn display_os(os: &std::ffi::OsStr) -> String {
    use std::os::unix::ffi::OsStrExt;
    if let Some(text) = os.to_str() {
        return text.to_string();
    }
    let mut out = String::new();
    for byte in os.as_bytes() {
        if byte.is_ascii_graphic() || *byte == b' ' {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

#[cfg(unix)]
fn relative_path(path: &Path) -> String {
    relative_os_path(path)
        .components()
        .map(|component| display_os(component.as_os_str()))
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(unix)]
fn localhost_refused(path: &Path, why: &str) -> anyhow::Error {
    let rel = relative_path(path);
    if why == "forged" {
        return anyhow::anyhow!("{rel} is not the migration record. Delete {rel}, then restart.");
    }
    if why == "cannot be sealed" {
        return anyhow::anyhow!("{rel} cannot be sealed. Remove it, then restart.");
    }
    if why == "mismatch" {
        return anyhow::anyhow!(
            "{rel} does not match this Home (restored or copied folder, changed device key). Restore the matching identity/device.key, or move AppCapsules, ElastOS, Local, Users, and UsersAI aside to start empty, then restart."
        );
    }
    if why == "escapes" {
        return anyhow::anyhow!(
            "{rel} names a path outside the Home folder. Move the journal out of the folder, then restart."
        );
    }
    let (cause, remedy) = if why.contains("directory link") {
        (
            "a directory link",
            "Replace the link with a directory, then restart.",
        )
    } else if why.contains("changed") {
        ("changed while read", "Leave it unchanged, then restart.")
    } else if why.contains("marker link") {
        ("linked", "Remove the link, then restart.")
    } else if why.contains("decrypt") {
        return anyhow::anyhow!(
            "{rel} does not decrypt. Restore identity/device.key, or move the file out of the folder, then restart."
        );
    } else if why.contains("socket") {
        ("a socket", "Remove the socket, then restart.")
    } else if why.contains("not a directory") {
        (
            "not a directory",
            "Replace it with a directory, then restart.",
        )
    } else if why.contains("pipe") {
        ("a pipe", "Remove the pipe, then restart.")
    } else if why.contains("locked") {
        ("locked", "Stop the other Home, then restart.")
    } else if why.contains("not a file") {
        ("not a file", "Remove the directory, then restart.")
    } else if why.contains("not a regular") {
        (
            "not a regular file",
            "Replace it with a regular file, then restart.",
        )
    } else if why.contains("cut off") {
        (
            "cut off or damaged",
            "Move it out of the folder, then restart.",
        )
    } else if why.contains("another path") {
        ("linked from another path", "Remove the other names for this file, or copy it to a new name and delete it, then restart.")
    } else if why.contains("link") {
        (
            "linked",
            "Replace the link with a regular file, then restart.",
        )
    } else {
        ("not readable", "Make it readable, then restart.")
    };
    anyhow::anyhow!("{rel} is {cause}. {remedy}")
}

#[cfg(unix)]
fn localhost_write_refused(path: &Path, io_text: &str) -> anyhow::Error {
    let rel = relative_path(path);
    anyhow::anyhow!(
        "{rel} could not be written ({io_text}). Free space, or fix the folder's permissions, then restart."
    )
}

#[cfg(unix)]
fn localhost_volume_refused(path: &Path) -> anyhow::Error {
    let rel = relative_path(path);
    anyhow::anyhow!(
        "{rel} could not be written: it and identity/localhost-file-migration are on different volumes, and a rewrite cannot cross volumes. Put both on the Home folder's volume: move the folder or file that is on another volume into a plain folder on the Home folder's volume, then restart."
    )
}

#[cfg(unix)]
fn note_progress() {
    #[cfg(test)]
    run_during_walk();
    PROGRESS_AT.with(|slot| {
        let (count, last) = slot.get();
        let count = count + 1;
        let now = progress_now();
        if now.saturating_sub(last) >= 3 {
            let line = format!("localhost file migration checked {count} files");
            tracing::info!(target: "elastos", "{line}");
            slot.set((count, now));
        } else {
            slot.set((count, last));
        }
    });
}

#[cfg(unix)]
fn file_key_fingerprint(file_key: &[u8; 32]) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(FINGERPRINT_DOMAIN);
    hasher.update(file_key);
    hasher.finalize().into()
}

#[cfg(unix)]
pub(crate) fn localhost_marker_record(file_key: &[u8; 32]) -> Vec<u8> {
    format!(
        "elastos-localhost-file-v1 1 {}\n",
        hex::encode(file_key_fingerprint(file_key))
    )
    .into_bytes()
}

#[cfg(unix)]
fn kept_mode(mode: u32) -> u32 {
    let perm = mode & 0o777;
    if perm & !0o600 == 0 {
        perm
    } else {
        0o600
    }
}

#[cfg(unix)]
pub(crate) fn localhost_file_key(device_key: &[u8; 32]) -> anyhow::Result<[u8; 32]> {
    if *device_key == [0u8; 32] {
        anyhow::bail!(
            "identity/device.key is all zero. Restore a device key that is not all zero, then restart."
        );
    }
    let hk = hkdf::Hkdf::<sha2::Sha256>::new(None, device_key);
    let mut okm = [0u8; 32];
    hk.expand(LOCALHOST_FILE_KEY_INFO, &mut okm)
        .map_err(|_| anyhow::anyhow!("localhost file key expansion failed"))?;
    Ok(okm)
}

#[cfg(unix)]
pub(crate) struct LocalhostMigrationLock {
    _file: std::fs::File,
}

#[cfg(all(unix, test))]
pub(crate) fn hold_localhost_migration_lock(
    data_dir: &Path,
) -> anyhow::Result<LocalhostMigrationLock> {
    acquire_migration_lock(data_dir, None)
}

#[cfg(unix)]
struct OpenedIdentity {
    dev: u64,
    ino: u64,
    nlink: u64,
    len: u64,
    mode: u32,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

#[cfg(unix)]
fn opened_identity(meta: &std::fs::Metadata) -> OpenedIdentity {
    use std::os::unix::fs::MetadataExt;
    OpenedIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        nlink: meta.nlink(),
        len: meta.len(),
        mode: meta.mode(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    }
}

/// The beside-file name this migration used before temps moved. Tests plant a
/// user file there. Production does not read or delete that name.
#[cfg(all(unix, test))]
pub(crate) fn rewrite_temp_path(path: &Path) -> std::io::Result<std::path::PathBuf> {
    use sha2::Digest;
    use std::os::unix::ffi::OsStrExt;

    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("localhost file has no directory"))?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(relative_os_path(path).as_os_str().as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    let mut name = std::ffi::OsString::from(".");
    name.push(hex::encode(digest));
    name.push(LOCALHOST_REWRITE_SUFFIX);
    Ok(parent.join(name))
}

#[cfg(unix)]
fn replace_file_fsync_rename(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    opened: Option<&OpenedIdentity>,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "localhost file has no directory",
        )
    })?;
    let dir = ensure_private_dir()?;
    let id = next_temp_id(&dir)?;
    if let Err(err) = write_migration_journal(&dir, id, path) {
        discard_temp(&dir, &dir.join(id.to_string()));
        return Err(err);
    }
    let tmp = dir.join(id.to_string());
    charge_migration_write().map_err(io_error)?;
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)
    {
        Ok(file) => file,
        Err(err) => {
            discard_temp(&dir, &tmp);
            return Err(err);
        }
    };
    if let Err(err) = file.set_permissions(std::fs::Permissions::from_mode(mode)) {
        discard_temp(&dir, &tmp);
        return Err(err);
    }
    if let Err(err) = (|| {
        charge_migration_write().map_err(io_error)?;
        #[cfg(test)]
        if let Some(err) = injected_write_error() {
            return Err(err);
        }
        #[cfg(test)]
        kill_after_short_write(&mut file, bytes)?;
        file.write_all(bytes)?;
        charge_migration_write().map_err(io_error)?;
        file.sync_all()?;
        Ok(())
    })() {
        discard_temp(&dir, &tmp);
        return Err(err);
    }
    #[cfg(test)]
    kill_checkpoint("temp-created");
    drop(file);
    run_before_rename(path);
    // The check and rename are not one operation. After this check returns
    // and before rename returns, a same-user swap can still replace the file.
    // This platform has no inode-conditional rename.
    if let Some(opened) = opened {
        if let Err(err) = opened_file_still_matches(path, opened) {
            discard_temp(&dir, &tmp);
            return Err(refusal_io(err));
        }
    }
    let same = match same_device(&tmp, path) {
        Ok(same) => same,
        Err(err) => {
            discard_temp(&dir, &tmp);
            return Err(err);
        }
    };
    if !same {
        discard_temp(&dir, &tmp);
        return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
    }
    charge_migration_write().map_err(io_error)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        discard_temp(&dir, &tmp);
        return Err(err);
    }
    #[cfg(test)]
    kill_checkpoint("renamed");
    clear_journal(&dir)?;
    charge_migration_write().map_err(io_error)?;
    let parent_file = std::fs::File::open(parent)?;
    parent_file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn io_error(err: anyhow::Error) -> std::io::Error {
    std::io::Error::other(err)
}

#[cfg(unix)]
fn refusal_io(err: anyhow::Error) -> std::io::Error {
    std::io::Error::other(format!("localhost-refusal\n{err}"))
}

#[cfg(unix)]
fn migration_io(path: &Path, why: &str, err: std::io::Error) -> anyhow::Error {
    let text = err.to_string();
    if text.contains("local apps stayed off") {
        return anyhow::anyhow!(text);
    }
    if let Some(sentence) = text.strip_prefix("localhost-refusal\n") {
        return anyhow::anyhow!("{sentence}");
    }
    if why == "cannot be replaced" && err.raw_os_error() == Some(libc::EXDEV) {
        return localhost_volume_refused(path);
    }
    if why == "cannot be replaced" {
        return localhost_write_refused(path, &text);
    }
    localhost_refused(path, why)
}

#[cfg(unix)]
fn read_nofollow(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    #[cfg(test)]
    if path.ends_with(LOCALHOST_MIGRATION_MARKER) && FAIL_PENDING_MARKER.get() == Some(0) {
        let root = path.parent().unwrap().parent().unwrap();
        if elastos_server::local_apps::local_apps_refusal(root).as_deref()
            == Some(LOCALHOST_FILES_PENDING_UPDATE)
        {
            FAIL_PENDING_MARKER.set(Some(std::process::id()));
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    let mut bytes = Vec::new();
    file.by_ref().take(257).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(unix)]
enum MigratedFile {
    Settled,
    OverHard,
    Held,
    Written,
}

#[cfg(unix)]
fn short_middle(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let max = max.max(5);
    let tail = (max - 3) / 2;
    let head = (0..=max - 3 - tail)
        .rev()
        .find(|&n| name.is_char_boundary(n))
        .unwrap_or(0);
    let from = name.len() - tail;
    let tail_at = (from..=name.len())
        .find(|&n| name.is_char_boundary(n))
        .unwrap_or(name.len());
    format!("{}...{}", &name[..head], &name[tail_at..])
}

#[cfg(unix)]
fn over_hard_sentence(names: &[String]) -> String {
    let mut text = String::new();
    let more = " more files are larger than this process can read. Move them out of the folder, then restart.";
    let hold_for = |after: usize| {
        let rest = names.len().saturating_sub(after);
        if rest == 0 {
            0
        } else {
            format!(" {rest}{more}").len()
        }
    };
    let mut put = |line: String, hold: usize| -> bool {
        let extra = usize::from(!text.is_empty());
        if text.len() + extra + line.len() + hold > 512 {
            return false;
        }
        if extra == 1 {
            text.push(' ');
        }
        text.push_str(&line);
        true
    };
    let mut named = 0;
    for name in names.iter().take(4) {
        let line = format!(
            "{name} is larger than this process can read. Move it out of the folder, then restart."
        );
        let hold = hold_for(named + 1);
        if !put(line, hold) {
            if named == 0 {
                let fixed = " is larger than this process can read. Move it out of the folder, then restart.";
                let short = short_middle(name, 512usize.saturating_sub(fixed.len() + hold));
                if put(format!("{short}{fixed}"), hold) {
                    named = 1;
                }
            }
            break;
        }
        named += 1;
    }
    let rest = names.len().saturating_sub(named);
    if rest > 0 {
        let (noun, verb, whom) = if rest == 1 {
            ("file", "is", "it")
        } else {
            ("files", "are", "them")
        };
        let more = format!(
            "{rest} more {noun} {verb} larger than this process can read. Move {whom} out of the folder, then restart."
        );
        let _ = put(more, 0);
    }
    text
}

#[cfg(unix)]
fn opened_file_still_matches(path: &Path, opened: &OpenedIdentity) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let path_meta = std::fs::symlink_metadata(path)
        .with_context(|| localhost_refused(path, "cannot be read"))?;
    if path_meta.file_type().is_symlink() {
        return Err(localhost_refused(path, "is a link"));
    }
    let same = path_meta.is_file()
        && path_meta.nlink() == 1
        && opened.nlink == 1
        && path_meta.dev() == opened.dev
        && path_meta.ino() == opened.ino
        && path_meta.len() == opened.len
        && path_meta.mtime() == opened.mtime
        && path_meta.mtime_nsec() == opened.mtime_nsec
        && path_meta.ctime() == opened.ctime
        && path_meta.ctime_nsec() == opened.ctime_nsec;
    if !same {
        return Err(localhost_refused(path, "changed while it was being read"));
    }
    Ok(())
}

#[cfg(unix)]
fn migrate_localhost_envelope(
    path: &Path,
    device_key: &[u8; 32],
    file_key: &[u8; 32],
) -> anyhow::Result<MigratedFile> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    note_progress();
    note_open();
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                localhost_refused(path, "is a link")
            } else {
                localhost_refused(path, "cannot be read")
            }
        })?;
    let opened = opened_identity(
        &file
            .metadata()
            .with_context(|| localhost_refused(path, "cannot be read"))?,
    );
    if opened.nlink > 1 {
        return Err(localhost_refused(path, "is linked from another path"));
    }
    let mut header = [0u8; ENVELOPE_HEADER];
    let read = file
        .read(&mut header)
        .with_context(|| localhost_refused(path, "cannot be read"))?;
    note_bytes_read(read);
    let head = &header[..read];
    let (version, extra) = localhost_provider::envelope_version(
        head,
        opened.len.max(localhost_provider::ENVELOPE_BYTE_LIMIT + 1),
        &mut file,
    )
    .with_context(|| localhost_refused(path, "cannot be read"))?;
    note_bytes_read(extra as usize);
    if version.is_none()
        && localhost_provider::header_looks_like_device_key_envelope_at(head, opened.len)
    {
        return Err(localhost_refused(path, "is cut off"));
    }
    // A file-key envelope, in any key order or spacing, stays unread at start.
    if version.is_none_or(|version| version == 2) {
        return Ok(MigratedFile::Settled);
    }
    if extra > 0 {
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(read as u64))
            .map_err(|_| localhost_refused(path, "cannot be read"))?;
    }
    if opened.len > localhost_provider::SEALED_READ_HARD_LIMIT {
        return Ok(MigratedFile::OverHard);
    }
    let n = opened.len as usize;
    #[cfg(test)]
    let n = if RESERVE_FAILS.with(|slot| slot.get()) {
        usize::MAX
    } else {
        n
    };
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(n).is_err() {
        return Ok(MigratedFile::OverHard);
    }
    bytes.resize(n, 0);
    let keep = read.min(n);
    bytes[..keep].copy_from_slice(&header[..keep]);
    file.read_exact(&mut bytes[keep..]).map_err(|err| {
        localhost_refused(
            path,
            if err.kind() == std::io::ErrorKind::UnexpectedEof {
                "changed while it was being read"
            } else {
                "cannot be read"
            },
        )
    })?;
    note_bytes_read(n - keep);
    run_before_replace(path);
    opened_file_still_matches(path, &opened)?;
    match localhost_provider::rekey_device_envelope(
        device_key,
        file_key,
        bytes,
        PASS_TWO.with(|slot| slot.get()),
    ) {
        Ok(localhost_provider::RekeyOutcome::NotEnvelope) => {
            Err(localhost_refused(path, "is cut off"))
        }
        Ok(localhost_provider::RekeyOutcome::AlreadyFileKey) => Ok(MigratedFile::Settled),
        Ok(localhost_provider::RekeyOutcome::Rewritten(sealed)) => {
            replace_file_fsync_rename(path, &sealed, kept_mode(opened.mode), Some(&opened))
                .map_err(|err| migration_io(path, "cannot be replaced", err))?;
            Ok(MigratedFile::Written)
        }
        Ok(localhost_provider::RekeyOutcome::Opens) => {
            opened_file_still_matches(path, &opened)?;
            if !HELD.with(|slot| slot.replace(true)) {
                say_files_are_moving();
            }
            Ok(MigratedFile::Held)
        }
        Err(err) if err.to_string().contains("does not decrypt") => {
            Err(localhost_refused(path, "does not decrypt"))
        }
        Err(err) => Err(err).with_context(|| localhost_refused(path, "cannot be sealed")),
    }
}

/// The first old file turns a waiting caller's "checking" into "moving"; a long move never times out.
#[cfg(unix)]
fn say_files_are_moving() {
    MIGRATION_ROOT.with(|root| {
        let root = root.borrow();
        if elastos_server::local_apps::local_apps_refusal(&root).as_deref()
            == Some(LOCALHOST_FILES_CHECKING)
        {
            tracing::info!(target: "elastos", "{LOCALHOST_FILES_MOVING}");
            elastos_server::local_apps::set_local_apps_refusal(
                &root,
                Some(LOCALHOST_FILES_MOVING.into()),
            );
        }
    });
}

#[cfg(unix)]
fn directory_names(dir: &Path) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| localhost_refused(dir, "cannot be read"))? {
        let entry = entry.with_context(|| localhost_refused(dir, "cannot be read"))?;
        names.push(entry.file_name());
    }
    names.sort();
    Ok(names)
}

#[cfg(unix)]
fn migration_private_dir() -> std::io::Result<PathBuf> {
    let root = MIGRATION_ROOT.with(|slot| slot.borrow().clone());
    if root.as_os_str().is_empty() {
        return Err(std::io::Error::other("localhost migration has no home"));
    }
    Ok(root.join("identity").join("localhost-file-migration"))
}

#[cfg(unix)]
fn ensure_private_dir() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    let dir = migration_private_dir()?;
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::other(
            "localhost migration directory is a link",
        )),
        Ok(meta) if meta.is_dir() => Ok(dir),
        Ok(_) => Err(std::io::Error::other(
            "localhost migration directory is not a directory",
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            charge_migration_write().map_err(io_error)?;
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => Ok(dir),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = std::fs::symlink_metadata(&dir)?;
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        Ok(dir)
                    } else {
                        Err(std::io::Error::other(
                            "localhost migration directory is not a directory",
                        ))
                    }
                }
                Err(err) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn temp_id(name: &std::ffi::OsStr) -> Option<u64> {
    let text = name.to_str()?;
    if text.is_empty() || text.starts_with('0') {
        return None;
    }
    text.parse::<u64>().ok()
}

#[cfg(unix)]
fn next_temp_id(dir: &Path) -> std::io::Result<u64> {
    let mut max = 0u64;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if let Some(id) = temp_id(&entry.file_name()) {
            max = max.max(id);
        }
    }
    Ok(max.saturating_add(1))
}

#[cfg(unix)]
fn path_stays_inside(path: &Path) -> bool {
    !path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
}

#[cfg(unix)]
fn path_bytes_stay_inside(raw: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path_stays_inside(Path::new(std::ffi::OsStr::from_bytes(raw)))
}

#[cfg(unix)]
fn parse_journal(bytes: &[u8]) -> Option<(u64, Vec<u8>)> {
    if bytes.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.split('\n');
    let magic = lines.next()?;
    let id_line = lines.next()?;
    let hex_line = lines.next()?;
    let rest = lines.next()?;
    if magic != "elastos-localhost-file-migration-v1" || !rest.is_empty() || lines.next().is_some()
    {
        return None;
    }
    if id_line.is_empty() || id_line.starts_with('0') {
        return None;
    }
    let id = id_line.parse::<u64>().ok()?;
    let raw = hex::decode(hex_line).ok()?;
    if raw.is_empty() {
        return None;
    }
    Some((id, raw))
}

#[cfg(unix)]
fn read_journal_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 4096 {
        return Err(std::io::Error::other(
            "localhost migration journal is unreadable",
        ));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(unix)]
fn symlink_in_journal_path(journal: &Path, raw: &[u8]) -> anyhow::Result<Option<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;

    let rel = Path::new(std::ffi::OsStr::from_bytes(raw));
    if !path_stays_inside(rel) {
        return Ok(None);
    }
    let mut cursor = MIGRATION_ROOT.with(|slot| slot.borrow().clone());
    if cursor.as_os_str().is_empty() {
        return Err(localhost_refused(journal, "cannot be read"));
    }
    for component in rel.components() {
        match component {
            std::path::Component::Normal(name) => cursor.push(name),
            std::path::Component::CurDir => continue,
            _ => return Ok(None),
        }
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => return Ok(Some(cursor)),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(localhost_refused(journal, "cannot be read")),
        }
    }
    Ok(None)
}

#[cfg(unix)]
fn load_journal(dir: &Path) -> anyhow::Result<Option<(u64, Vec<u8>)>> {
    let path = dir.join("journal");
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(localhost_refused(&path, "cannot be read")),
    };
    if meta.file_type().is_symlink() {
        return Err(localhost_refused(&path, "is a link"));
    }
    if !meta.is_file() || meta.len() > 4096 {
        return Ok(None);
    }
    let bytes = match read_journal_file(&path) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(None),
    };
    let Some((id, raw)) = parse_journal(&bytes) else {
        return Ok(None);
    };
    if !path_bytes_stay_inside(&raw) {
        return Err(localhost_refused(&path, "escapes"));
    }
    if let Some(link) = symlink_in_journal_path(&path, &raw)? {
        let why = if std::fs::metadata(&link).is_ok_and(|meta| meta.is_dir()) {
            "is a directory link"
        } else {
            "is a link"
        };
        return Err(localhost_refused(&link, why));
    }
    Ok(Some((id, raw)))
}

#[cfg(unix)]
fn write_journal_bytes(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let path = dir.join("journal");
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(std::io::Error::other(
                "localhost migration journal is not a file",
            ));
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn write_migration_journal(dir: &Path, id: u64, original: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let rel = relative_os_path(original);
    if !path_stays_inside(&rel) {
        return Err(std::io::Error::other(
            "localhost migration journal path escapes",
        ));
    }
    charge_migration_write().map_err(io_error)?;
    let mut body = Vec::new();
    body.extend_from_slice(b"elastos-localhost-file-migration-v1\n");
    body.extend_from_slice(id.to_string().as_bytes());
    body.push(b'\n');
    body.extend_from_slice(hex::encode(rel.as_os_str().as_bytes()).as_bytes());
    body.push(b'\n');
    write_journal_bytes(dir, &body)?;
    sync_dir(dir)
}

#[cfg(unix)]
fn clear_journal(dir: &Path) -> std::io::Result<()> {
    charge_migration_write().map_err(io_error)?;
    write_journal_bytes(dir, b"")?;
    sync_dir(dir)
}

#[cfg(unix)]
fn discard_temp(dir: &Path, tmp: &Path) {
    let _ = std::fs::remove_file(tmp);
    let _ = clear_journal(dir);
}

#[cfg(unix)]
fn same_device(temp: &Path, dest: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let temp_dev = std::fs::symlink_metadata(temp)?.dev();
    let dest_dev = match std::fs::symlink_metadata(dest) {
        Ok(meta) => meta.dev(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = dest.parent().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "localhost file has no directory",
                )
            })?;
            std::fs::symlink_metadata(parent)?.dev()
        }
        Err(err) => return Err(err),
    };
    Ok(temp_dev == dest_dev)
}

/// Delete every file in the migration directory. A partial temp is removed and
/// the walk migrates its original again. Nothing outside this directory is
/// opened for deletion. A journal that names an absolute path, a parent path,
/// or a symlinked entry refuses, and this deletes nothing.
#[cfg(unix)]
fn recover_private_temps(identity: &Path) -> anyhow::Result<()> {
    let dir = identity.join("localhost-file-migration");
    let meta = match std::fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(localhost_refused(&dir, "cannot be read")),
    };
    if meta.file_type().is_symlink() {
        return Err(localhost_refused(&dir, "is a directory link"));
    }
    if !meta.is_dir() {
        return Err(localhost_refused(&dir, "is not a directory"));
    }
    if let Some((id, _)) = load_journal(&dir)? {
        remove_private_entry(&dir.join(id.to_string()))?;
    }
    for name in directory_names(&dir)? {
        remove_private_entry(&dir.join(&name))?;
    }
    Ok(())
}

#[cfg(unix)]
fn remove_private_entry(path: &Path) -> anyhow::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(localhost_refused(path, "cannot be read")),
    };
    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(path)
            .map_err(|err| localhost_write_refused(path, &err.to_string()))?;
        return Ok(());
    }
    if meta.is_dir() {
        return Err(localhost_refused(path, "is not a file"));
    }
    refuse_special(path, &meta, "is a link")
}

#[cfg(unix)]
fn keep_migrated(
    path: &Path,
    rel: PathBuf,
    outcome: MigratedFile,
    done: &mut std::collections::HashSet<PathBuf>,
    over_hard: &mut Vec<String>,
) {
    match outcome {
        MigratedFile::Settled | MigratedFile::Written => {
            done.insert(rel);
        }
        MigratedFile::Held => {}
        MigratedFile::OverHard => {
            over_hard.push(relative_path(path));
            done.insert(rel);
        }
    }
}

#[cfg(unix)]
fn old_device_envelope(path: &Path) -> anyhow::Result<bool> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                localhost_refused(path, "is a link")
            } else {
                localhost_refused(path, "cannot be read")
            }
        })?;
    let len = file
        .metadata()
        .with_context(|| localhost_refused(path, "cannot be read"))?
        .len();
    let mut header = [0u8; ENVELOPE_HEADER];
    let read = file
        .read(&mut header)
        .with_context(|| localhost_refused(path, "cannot be read"))?;
    // Same parser the file walk uses. A compact header is its fast path.
    // Spacing and key order still parse as version 1. The forced length also
    // makes a cut-off compact header report version 1 before the scanner runs.
    // That header is not an envelope the old reader accepts, so it stays.
    let forced = len.max(localhost_provider::ENVELOPE_BYTE_LIMIT + 1);
    let (version, _) = localhost_provider::envelope_version(&header[..read], forced, &mut file)
        .with_context(|| localhost_refused(path, "cannot be read"))?;
    let cutoff =
        localhost_provider::header_looks_like_device_key_envelope_at(&header[..read], forced);
    Ok(version == Some(1) && !cutoff)
}

#[cfg(unix)]
fn migrate_uri_sealed_tree(
    dir: &Path,
    device_key: &[u8; 32],
    file_key: &[u8; 32],
    done: &mut std::collections::HashSet<PathBuf>,
    over_hard: &mut Vec<String>,
) -> anyhow::Result<()> {
    use std::os::unix::fs::FileTypeExt;

    for name in directory_names(dir)? {
        let path = dir.join(&name);
        let meta = std::fs::symlink_metadata(&path)
            .with_context(|| localhost_refused(&path, "cannot be read"))?;
        let file_type = meta.file_type();
        if file_type.is_symlink() || file_type.is_fifo() || file_type.is_socket() {
            continue;
        }
        if file_type.is_dir() {
            migrate_uri_sealed_tree(&path, device_key, file_key, done, over_hard)?;
            continue;
        }
        if !file_type.is_file() || !old_device_envelope(&path)? {
            continue;
        }
        let rel = relative_os_path(&path);
        if PASS_TWO.with(|slot| slot.get()) && done.contains(&rel) {
            continue;
        }
        let outcome = migrate_localhost_envelope(&path, device_key, file_key)?;
        keep_migrated(&path, rel, outcome, done, over_hard);
    }
    Ok(())
}

#[cfg(unix)]
fn migrate_uri_sealed_roots(
    data_dir: &Path,
    device_key: &[u8; 32],
    file_key: &[u8; 32],
    done: &mut std::collections::HashSet<PathBuf>,
    over_hard: &mut Vec<String>,
) -> anyhow::Result<()> {
    for root in LOCALHOST_URI_SEALED_ROOTS {
        let path = data_dir.join(root);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| localhost_refused(&path, "cannot be read"));
            }
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        migrate_uri_sealed_tree(&path, device_key, file_key, done, over_hard)?;
    }
    Ok(())
}

#[cfg(unix)]
fn migrate_localhost_tree(
    dir: &Path,
    device_key: &[u8; 32],
    file_key: &[u8; 32],
    done: &mut std::collections::HashSet<PathBuf>,
    over_hard: &mut Vec<String>,
) -> anyhow::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let mut spins = 0u32;
    loop {
        let names = directory_names(dir)?;
        for name in &names {
            let path = dir.join(name);
            let meta = std::fs::symlink_metadata(&path)
                .with_context(|| localhost_refused(&path, "cannot be read"))?;
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                let why = if std::fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                    "is a directory link"
                } else {
                    "is a link"
                };
                let inside = std::fs::canonicalize(&path)
                    .ok()
                    .is_some_and(|t| CANON_ROOT.with(|s| t.starts_with(s.borrow().as_path())));
                if !inside {
                    return Err(localhost_refused(&path, why));
                }
                continue;
            }
            if file_type.is_fifo() || file_type.is_socket() {
                let why = ["is a pipe", "is a socket"][usize::from(file_type.is_socket())];
                return Err(localhost_refused(&path, why));
            }
            if file_type.is_dir() {
                migrate_localhost_tree(&path, device_key, file_key, done, over_hard)?;
                continue;
            }
            if !file_type.is_file() {
                return Err(localhost_refused(&path, "is not a regular file"));
            }
            if meta.nlink() > 1 {
                return Err(localhost_refused(&path, "is linked from another path"));
            }
            let rel = relative_os_path(&path);
            if PASS_TWO.with(|slot| slot.get()) && done.contains(&rel) {
                continue;
            }
            let outcome = migrate_localhost_envelope(&path, device_key, file_key)?;
            keep_migrated(&path, rel, outcome, done, over_hard);
        }
        if names == directory_names(dir)? {
            return Ok(());
        }
        spins = spins.saturating_add(1);
        if spins >= 16 {
            return Err(localhost_refused(dir, "changed while it was being read"));
        }
    }
}

#[cfg(unix)]
pub(crate) enum MarkerPlan {
    Write,
    Keep,
    Mismatch,
}

#[cfg(unix)]
fn read_marker_plan(marker: &Path, file_key: &[u8; 32]) -> anyhow::Result<MarkerPlan> {
    let meta = match std::fs::symlink_metadata(marker) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(MarkerPlan::Write),
        Err(_) => return Err(localhost_refused(marker, "cannot be read")),
    };
    refuse_special(marker, &meta, "is a marker link")?;
    if meta.len() > 256 {
        return Err(localhost_refused(marker, "forged"));
    }
    let bytes = read_nofollow(marker).map_err(|_| localhost_refused(marker, "cannot be read"))?;
    if bytes == LOCALHOST_MIGRATION_RECORD {
        return Ok(MarkerPlan::Write);
    }
    let text = std::str::from_utf8(&bytes).unwrap_or("");
    let Some(rest) = text
        .strip_prefix("elastos-localhost-file-v1 ")
        .and_then(|rest| rest.strip_suffix('\n'))
    else {
        return Err(localhost_refused(marker, "forged"));
    };
    let Some(("1", hex_fingerprint)) = rest.split_once(' ') else {
        return Err(localhost_refused(marker, "forged"));
    };
    let Ok(found) = hex::decode(hex_fingerprint) else {
        return Err(localhost_refused(marker, "forged"));
    };
    if found.len() != 32 {
        return Err(localhost_refused(marker, "forged"));
    }
    if found.as_slice() == file_key_fingerprint(file_key) {
        Ok(MarkerPlan::Keep)
    } else {
        Ok(MarkerPlan::Mismatch)
    }
}

#[cfg(unix)]
fn encrypted_roots_absent(data_dir: &Path) -> anyhow::Result<bool> {
    for root in LOCALHOST_ENCRYPTED_ROOTS {
        let path = data_dir.join(root);
        match std::fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                let named = path.parent().filter(|p| *p == data_dir).unwrap_or(&path);
                return Err(err).with_context(|| localhost_refused(named, "cannot be read"));
            }
            Ok(_) => return Ok(false),
        }
    }
    Ok(true)
}

/// A mismatched marker with any root still present refuses before a write.
/// Keep the mismatch distinct until the locked walk can replace it.
#[cfg(unix)]
fn plan_for_this_home(
    data_dir: &Path,
    marker: &Path,
    file_key: &[u8; 32],
) -> anyhow::Result<MarkerPlan> {
    let plan = read_marker_plan(marker, file_key)?;
    if matches!(plan, MarkerPlan::Mismatch) && !encrypted_roots_absent(data_dir)? {
        return Err(localhost_refused(marker, "mismatch"));
    }
    Ok(plan)
}

/// True when `identity/localhost-file-key-v1` names a different file key.
///
/// A missing marker, a matching marker, and a marker that is not a v1 record
/// are false. A pending update must not recreate the five roots while this is
/// true: the next start rewrites the marker only when those roots are absent.
#[cfg(unix)]
pub(crate) fn localhost_marker_mismatches(data_dir: &Path) -> bool {
    use zeroize::Zeroize;
    let device_key = match elastos_identity::load_or_create_device_key(data_dir) {
        Ok(key) => key,
        Err(_) => return false,
    };
    let mut file_key = match localhost_file_key(&device_key) {
        Ok(key) => key,
        Err(_) => return false,
    };
    let marker = data_dir.join("identity").join(LOCALHOST_MIGRATION_MARKER);
    let mismatched = matches!(
        read_marker_plan(&marker, &file_key),
        Ok(MarkerPlan::Mismatch)
    );
    file_key.zeroize();
    mismatched
}

#[cfg(not(unix))]
pub(crate) fn localhost_marker_mismatches(data_dir: &Path) -> bool {
    let _ = data_dir;
    false
}

#[cfg(unix)]
fn identity_is_directory_or_absent(identity: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(identity) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(localhost_refused(identity, "is a directory link"))
        }
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(localhost_refused(identity, "is not a directory")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(localhost_refused(identity, "cannot be read")),
    }
}

#[cfg(unix)]
fn ensure_identity_dir(identity: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    match std::fs::symlink_metadata(identity) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(localhost_refused(identity, "is a directory link"))
        }
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(localhost_refused(identity, "is not a directory")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            charge_migration_write()?;
            if let Some(err) = injected_create_error() {
                return Err(localhost_write_refused(identity, &err.to_string()));
            }
            match std::fs::DirBuilder::new().mode(0o700).create(identity) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    match std::fs::symlink_metadata(identity) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            Err(localhost_refused(identity, "is a directory link"))
                        }
                        Ok(meta) if meta.is_dir() => Ok(()),
                        Ok(_) => Err(localhost_refused(identity, "is not a directory")),
                        Err(err) => {
                            Err(err).with_context(|| localhost_refused(identity, "cannot be read"))
                        }
                    }
                }
                Err(err) => Err(localhost_write_refused(identity, &err.to_string())),
            }
        }
        Err(err) => Err(err).with_context(|| localhost_refused(identity, "cannot be read")),
    }
}

#[cfg(unix)]
fn acquire_migration_lock(
    data_dir: &Path,
    limit: Option<std::time::Duration>,
) -> anyhow::Result<LocalhostMigrationLock> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let identity = data_dir.join("identity");
    ensure_identity_dir(&identity)?;
    let lock_path = identity.join(LOCALHOST_MIGRATION_LOCK);
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
        refuse_special(&lock_path, &meta, "is a link")?;
    }
    charge_migration_write()?;
    if let Some(err) = injected_create_error() {
        return Err(localhost_write_refused(&lock_path, &err.to_string()));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .map_err(|err| localhost_write_refused(&lock_path, &err.to_string()))?;
    let meta = file
        .metadata()
        .with_context(|| localhost_refused(&lock_path, "cannot be locked"))?;
    if !meta.is_file() || meta.nlink() > 1 {
        return Err(localhost_refused(&lock_path, "is linked from another path"));
    }
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            tracing::info!(target: "elastos", "localhost file migration is waiting");
            #[cfg(test)]
            note_migration_lock_wait();
            match limit {
                None => file.lock(),
                Some(limit) => lock_within(&file, limit),
            }
            .with_context(|| localhost_refused(&lock_path, "cannot be locked"))?;
        }
        Err(err) => {
            return Err(err).with_context(|| localhost_refused(&lock_path, "cannot be locked"));
        }
    }
    Ok(LocalhostMigrationLock { _file: file })
}

/// Runtime holds the host lock while it waits here, so it must give up before
/// Home does. Otherwise it would block the next start as well.
#[cfg(unix)]
pub(crate) const MANAGED_LOCK_WAIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 2 } else { 100 });

#[cfg(unix)]
fn lock_within(file: &std::fs::File, limit: std::time::Duration) -> std::io::Result<()> {
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() >= limit => {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

#[cfg(unix)]
fn sweep_identity_temps(identity: &Path) -> anyhow::Result<()> {
    let home = std::fs::symlink_metadata(identity)
        .map_err(|_| localhost_refused(identity, "cannot be read"))?;
    if home.file_type().is_symlink() || !home.is_dir() {
        return Ok(());
    }
    recover_private_temps(identity)
}

#[cfg(unix)]
fn write_localhost_marker(marker: &Path, record: &[u8]) -> anyhow::Result<()> {
    let identity = marker.parent().ok_or_else(|| {
        anyhow::anyhow!(
            "identity/localhost-file-key-v1 is not readable. Make it readable, then restart."
        )
    })?;
    ensure_identity_dir(identity)?;
    replace_file_fsync_rename(marker, record, 0o600, None)
        .map_err(|err| migration_io(marker, "cannot be replaced", err))?;
    Ok(())
}

#[cfg(unix)]
struct ClearHeld;
#[cfg(unix)]
impl Drop for ClearHeld {
    fn drop(&mut self) {
        HELD.with(|s| s.set(false));
        PASS_TWO.with(|s| s.set(false));
    }
}

#[cfg(unix)]
enum ManagedRoots<'a> {
    Startup(&'a dyn Fn() -> anyhow::Result<()>),
    Retry(&'a dyn Fn() -> anyhow::Result<()>),
}

#[cfg(unix)]
fn migrate_localhost_files_to_file_key(
    data_dir: &Path,
    device_key: &[u8; 32],
    managed_roots: Option<ManagedRoots<'_>>,
) -> anyhow::Result<MarkerPlan> {
    set_migration_root(data_dir);
    let _clear_held = ClearHeld;
    let identity = data_dir.join("identity");
    identity_is_directory_or_absent(&identity)?;
    let file_key = zeroize::Zeroizing::new(localhost_file_key(device_key)?);
    let marker = identity.join(LOCALHOST_MIGRATION_MARKER);
    let first = plan_for_this_home(data_dir, &marker, &file_key)?;
    if !matches!(first, MarkerPlan::Keep)
        && elastos_server::update_controller::update_can_roll_back(data_dir)
    {
        return Err(anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE));
    }
    let _lock = acquire_migration_lock(
        data_dir,
        managed_roots.is_some().then_some(MANAGED_LOCK_WAIT),
    )?;
    let plan = plan_for_this_home(data_dir, &marker, &file_key)?;
    sweep_identity_temps(&identity)?;
    if matches!(plan, MarkerPlan::Keep) {
        return Ok(plan);
    }
    // The lock is held. Recheck after pass 1, before any rewrite, and again
    // immediately before the marker. An update that starts in those gaps
    // defers, including when pass 1 held no old file.
    #[cfg(test)]
    run_before_walk();
    if elastos_server::update_controller::update_can_roll_back(data_dir) {
        return Err(anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE));
    }
    let mut done = std::collections::HashSet::new();
    let mut over_hard = Vec::new();
    let mut walk = || -> anyhow::Result<()> {
        for root in LOCALHOST_ENCRYPTED_ROOTS {
            let path = data_dir.join(root);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(localhost_refused(&path, "is a directory link"));
                }
                Ok(meta) if meta.is_dir() => {
                    let canon = std::fs::canonicalize(&path)
                        .map_err(|_| localhost_refused(&path, "cannot be read"))?;
                    CANON_ROOT.with(|slot| *slot.borrow_mut() = canon);
                    migrate_localhost_tree(
                        &path,
                        device_key,
                        &file_key,
                        &mut done,
                        &mut over_hard,
                    )?;
                }
                Ok(_) => return Err(localhost_refused(&path, "is not a directory")),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(err).with_context(|| localhost_refused(&path, "cannot be read"));
                }
            }
        }
        migrate_uri_sealed_roots(data_dir, device_key, &file_key, &mut done, &mut over_hard)?;
        if !over_hard.is_empty() {
            return Err(anyhow::anyhow!(over_hard_sentence(&over_hard)));
        }
        Ok(())
    };
    walk()?;
    if elastos_server::update_controller::update_can_roll_back(data_dir) {
        return Err(anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE));
    }
    #[cfg(test)]
    run_before_file_move_claim();
    let rewriting = HELD.with(|slot| slot.get());
    // The claim covers a rewrite and a marker write, including a home with no old file.
    let move_lock = identity.join("localhost-file-move.lock");
    let _move_guard = elastos_server::update_controller::try_claim_file_move(data_dir)
        .map_err(|err| localhost_write_refused(&move_lock, &err.to_string()))?
        .ok_or_else(|| anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE))?;
    if rewriting && elastos_server::update_controller::update_can_roll_back(data_dir) {
        return Err(anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE));
    }
    if rewriting {
        PASS_TWO.with(|slot| slot.set(true));
        #[cfg(test)]
        run_during_pass_two();
        walk()?;
    }
    if elastos_server::update_controller::update_can_roll_back(data_dir) {
        return Err(anyhow::anyhow!(LOCALHOST_FILES_PENDING_UPDATE));
    }
    #[cfg(test)]
    run_before_marker();
    if let Some(roots) = managed_roots {
        // Host -> migration lock -> file-move claim. Keep the claim
        // through folder creation and the final rename. Auth runs later.
        if matches!(roots, ManagedRoots::Startup(_)) && !encrypted_roots_absent(data_dir)? {
            anyhow::bail!("Local app folders changed during startup. Restart Home.");
        }
        let current = read_marker_plan(&marker, &file_key)?;
        if matches!(current, MarkerPlan::Keep) {
            return Err(localhost_refused(&marker, "changed"));
        }
        match roots {
            ManagedRoots::Startup(create_roots) => {
                // Keep a retryable record if initial setup stops partway.
                if matches!(current, MarkerPlan::Mismatch) {
                    write_localhost_marker(&marker, LOCALHOST_MIGRATION_RECORD)?;
                }
                create_roots()?;
            }
            ManagedRoots::Retry(prepare) => {
                // A retry can already have roots. Retire a foreign marker
                // only while the empty store is still provable.
                if matches!(current, MarkerPlan::Mismatch) {
                    if !encrypted_roots_absent(data_dir)? {
                        return Err(localhost_refused(&marker, "mismatch"));
                    }
                    std::fs::remove_file(&marker)
                        .and_then(|_| sync_dir(&identity))
                        .map_err(|err| migration_io(&marker, "cannot be replaced", err))?;
                }
                prepare()?;
            }
        }
        sync_dir(data_dir)
            .context("Runtime cannot save local app folders. Check permissions and restart.")?;
    }
    write_localhost_marker(&marker, &localhost_marker_record(&file_key))?;
    Ok(MarkerPlan::Write)
}

/// Localhost-provider init config.
///
/// On Unix, files under the five encrypted roots, and an old device-key
/// envelope under MyWebSite or Public, are rewritten onto the HKDF file key
/// before this returns. The encryption field is that file key.
/// On Windows, files are not rewritten, the field is the device key, and `extra.file_key` is false.
/// The "never the device key" claim is the Unix field only.
///
/// The local below is the authority-census needle for the row
/// `elastos-server/src/localhost_file_migration.rs` /
/// `localhost_provider_bridge_config` / `encryption_key: device_key_hex`
/// in `home_held_authority`. On Unix the value is the file key, not the raw
/// device key.
pub(crate) fn localhost_provider_bridge_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> anyhow::Result<provider::BridgeProviderConfig> {
    #[cfg(unix)]
    let config = {
        migrate_localhost_files_to_file_key(data_dir, device_key, None)?;
        file_key_config(data_dir, device_key)?
    };
    #[cfg(not(unix))]
    let config = LocalhostBringup::localhost_provider_bridge_config(
        data_dir,
        hex::encode(device_key),
        false,
    );
    Ok(config)
}

#[cfg(unix)]
fn file_key_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> anyhow::Result<provider::BridgeProviderConfig> {
    let key = zeroize::Zeroizing::new(localhost_file_key(device_key)?);
    #[cfg(test)]
    FILE_KEY_CONFIGS.set(FILE_KEY_CONFIGS.get() + 1);
    let file_key = hex::encode(&key[..]);
    Ok(LocalhostBringup::localhost_provider_bridge_config(
        data_dir, file_key, true,
    ))
}

/// A managed tick without permission to prepare roots can only confirm
/// the existing marker. Decide under the lock before starting any walk.
#[cfg(unix)]
pub(crate) fn migrated_localhost_config(
    data_dir: &Path,
    device_key: &[u8; 32],
    prepare_roots: Option<&dyn Fn() -> anyhow::Result<()>>,
    needs_helper: bool,
) -> anyhow::Result<(MarkerPlan, Option<provider::BridgeProviderConfig>)> {
    let plan = match prepare_roots {
        None => confirm_completed_marker(data_dir, device_key)?,
        Some(prepare) => migrate_localhost_files_to_file_key(
            data_dir,
            device_key,
            Some(ManagedRoots::Retry(prepare)),
        )?,
    };
    let config = needs_helper
        .then(|| file_key_config(data_dir, device_key))
        .transpose()?;
    Ok((plan, config))
}

#[cfg(all(test, unix))]
#[test]
fn no_helper_tick_skips_file_key_config() {
    use zeroize::Zeroize;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let key = [7; 32];
    let prepare = || {
        elastos_common::localhost::ensure_file_backed_roots(root)
            .map(|_| ())
            .map_err(Into::into)
    };
    FILE_KEY_CONFIGS.set(0);
    let (_, config) = migrated_localhost_config(root, &key, Some(&prepare), false).unwrap();
    assert_eq!(FILE_KEY_CONFIGS.get(), 0, "NoHelper built a bridge key");
    assert!(config.is_none());
    let (_, config) = migrated_localhost_config(root, &key, None, true).unwrap();
    config.unwrap().encryption_key.zeroize();
    assert_eq!(FILE_KEY_CONFIGS.get(), 1);
}

impl LocalhostBringup {
    fn localhost_provider_bridge_config(
        data_dir: &Path,
        device_key_hex: String,
        given_file_key: bool,
    ) -> provider::BridgeProviderConfig {
        provider::BridgeProviderConfig {
            base_path: data_dir.to_string_lossy().to_string(),
            allowed_paths: file_backed_prefixes(),
            read_only: false,
            encryption_key: device_key_hex.into(),
            extra: serde_json::json!({ "file_key": given_file_key }),
        }
    }
}

pub(crate) enum LocalhostBringup {
    Start(provider::BridgeProviderConfig),
    Refuse(String),
}

/// Local apps stay off with this sentence while the second pass rewrites old files.
pub(crate) const LOCALHOST_FILES_MOVING: &str = "Local app files are moving to the new key.";
pub(crate) const LOCALHOST_FILES_CHECKING: &str = elastos_server::local_apps::LOCAL_APPS_CHECKING;
/// While files still need moving and an update can roll back, nothing moves and no marker is written.
pub(crate) const LOCALHOST_FILES_PENDING_UPDATE: &str =
    "Local apps come back on when the update finishes.";

pub(crate) fn localhost_bringup(data_dir: &Path, device_key: &[u8; 32]) -> LocalhostBringup {
    match localhost_provider_bridge_config(data_dir, device_key) {
        Ok(config) => LocalhostBringup::Start(config),
        Err(err) => refused(data_dir, err.to_string()),
    }
}

/// The first refusal stays, except the checking, moving and pending-update sentences, which a later walk replaces.
fn refused(data_dir: &Path, fresh: String) -> LocalhostBringup {
    let kept = elastos_server::local_apps::local_apps_refusal(data_dir).filter(|kept| {
        ![
            LOCALHOST_FILES_MOVING,
            LOCALHOST_FILES_CHECKING,
            LOCALHOST_FILES_PENDING_UPDATE,
        ]
        .contains(&kept.as_str())
    });
    if kept.is_none() {
        elastos_server::local_apps::set_local_apps_refusal(data_dir, Some(fresh.clone()));
    }
    LocalhostBringup::Refuse(kept.unwrap_or(fresh))
}

/// A completed write belongs to this startup. A deferred migration still
/// needs a separate read of the original marker for the startup decision.
#[cfg(unix)]
pub(crate) enum StartupMarker {
    Published,
    Checked(MarkerPlan),
    Deferred(MarkerPlan),
}

#[cfg(unix)]
impl StartupMarker {
    pub(crate) fn completed(&self) -> bool {
        matches!(self, Self::Published | Self::Checked(MarkerPlan::Keep))
    }

    pub(crate) fn after_migration(plan: MarkerPlan) -> Self {
        match plan {
            MarkerPlan::Write => Self::Published,
            other => Self::Checked(other),
        }
    }
}

#[cfg(unix)]
fn startup_marker(data_dir: &Path, device_key: &[u8; 32]) -> anyhow::Result<MarkerPlan> {
    let plan = read_startup_marker(data_dir, device_key)?;
    // Confirm a matching marker under the lock without starting a file walk.
    if matches!(plan, MarkerPlan::Keep) {
        let _lock = acquire_migration_lock(data_dir, Some(MANAGED_LOCK_WAIT))?;
        if !matches!(read_startup_marker(data_dir, device_key)?, MarkerPlan::Keep) {
            let marker = data_dir.join("identity").join(LOCALHOST_MIGRATION_MARKER);
            return Err(localhost_refused(&marker, "changed"));
        }
    }
    Ok(plan)
}

#[cfg(unix)]
fn read_startup_marker(data_dir: &Path, device_key: &[u8; 32]) -> anyhow::Result<MarkerPlan> {
    let identity = data_dir.join("identity");
    identity_is_directory_or_absent(&identity)?;
    let marker = identity.join(LOCALHOST_MIGRATION_MARKER);
    let file_key = zeroize::Zeroizing::new(localhost_file_key(device_key)?);
    plan_for_this_home(data_dir, &marker, &file_key)
}

#[cfg(unix)]
fn confirm_completed_marker(data_dir: &Path, device_key: &[u8; 32]) -> anyhow::Result<MarkerPlan> {
    set_migration_root(data_dir);
    let _lock = acquire_migration_lock(data_dir, Some(MANAGED_LOCK_WAIT))?;
    let plan = read_startup_marker(data_dir, device_key)?;
    anyhow::ensure!(
        matches!(plan, MarkerPlan::Keep),
        "Local app files changed during startup. Restart Home."
    );
    Ok(plan)
}

/// Runtime already verified the installed identity. Run only the migration,
/// without building a provider configuration or exporting the file key.
#[cfg(unix)]
pub(crate) fn prepare_managed_localhost_files(
    data_dir: &Path,
    device_key: &[u8; 32],
    first: Option<&StartupMarker>,
    prepare_roots: impl Fn() -> anyhow::Result<()>,
) -> anyhow::Result<StartupMarker> {
    if first.is_some_and(StartupMarker::completed) {
        return confirm_completed_marker(data_dir, device_key).map(StartupMarker::Checked);
    }

    set_migration_root(data_dir);
    // Existing roots leave the walk to bringup. A deferred walk publishes
    // only the pending refusal. A root alone cannot confirm a marker.
    let result = encrypted_roots_absent(data_dir).and_then(|absent| {
        if absent {
            return migrate_localhost_files_to_file_key(
                data_dir,
                device_key,
                Some(ManagedRoots::Startup(&prepare_roots)),
            )
            .map(Some);
        }

        let plan = startup_marker(data_dir, device_key)?;
        Ok(matches!(plan, MarkerPlan::Keep).then_some(plan))
    });
    match result {
        Ok(None) => startup_marker(data_dir, device_key).map(StartupMarker::Checked),
        Ok(Some(plan)) => {
            elastos_server::local_apps::set_local_apps_refusal(data_dir, None);
            Ok(StartupMarker::after_migration(plan))
        }
        Err(err) => {
            let sentence = err.to_string();
            let pending = sentence == LOCALHOST_FILES_PENDING_UPDATE;
            refused(data_dir, sentence);
            if pending {
                return startup_marker(data_dir, device_key).map(StartupMarker::Deferred);
            }
            Err(err)
        }
    }
}

/// Decide a mismatched marker before startup creates the five roots.
///
/// When any of AppCapsules, ElastOS, Local, Users, or UsersAI is already
/// present, this returns without a walk. The later bringup walks once.
/// When all five are absent, this rewrites the marker for this device key
/// before gateway creates `ElastOS/System/Auth` or serve creates the roots.
/// An empty root the person left in place is still present. A refusal is
/// kept and this returns Ok, so Home starts and the roots stay absent.
pub(crate) fn prepare_localhost_files(data_dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        set_migration_root(data_dir);
        if let Err(err) = (|| -> anyhow::Result<()> {
            if !encrypted_roots_absent(data_dir)? {
                return Ok(());
            }
            #[cfg(test)]
            LEGACY_PREPARE_KEY_READS.with(|slot| slot.set(slot.get() + 1));
            let device_key = elastos_identity::load_or_create_device_key(data_dir).map_err(|_| anyhow::anyhow!("identity/device.key cannot be read. Make it readable, or restore it with the identity/credentials.json it belongs to, then restart."))?;
            if let LocalhostBringup::Refuse(sentence) = localhost_bringup(data_dir, &device_key) {
                return Err(anyhow::anyhow!(sentence));
            }
            Ok(())
        })() {
            if elastos_server::local_apps::local_apps_refusal(data_dir).is_none() {
                elastos_server::local_apps::set_local_apps_refusal(data_dir, Some(err.to_string()));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
    }
    Ok(())
}

#[cfg(unix)]
fn refuse_special(path: &Path, meta: &std::fs::Metadata, link: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    let kind = meta.file_type();
    let why = if kind.is_symlink() {
        link
    } else if kind.is_fifo() || kind.is_socket() {
        ["is a pipe", "is a socket"][usize::from(kind.is_socket())]
    } else if kind.is_dir() {
        "is not a file"
    } else if kind.is_file() {
        return Ok(());
    } else {
        "is not a regular file"
    };
    Err(localhost_refused(path, why))
}

#[cfg(all(test, not(unix)))]
mod windows_header {
    use super::localhost_provider_bridge_config;

    #[test]
    fn a_home_without_a_file_key_asks_for_the_old_header() {
        let dir = tempfile::tempdir().unwrap();
        let device_key = [0x5au8; 32];
        let config = localhost_provider_bridge_config(dir.path(), &device_key).unwrap();
        assert_eq!(config.encryption_key.as_str(), hex::encode(device_key));
        assert_eq!(config.extra["file_key"], serde_json::json!(false));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        localhost_provider_bridge_config, relative_os_path, relative_path, set_migration_root,
        take_localhost_migration_bytes_read, take_localhost_migration_opens,
    };

    #[test]
    fn managed_retry_preserves_a_marker_completed_before_publication() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let key = [3; 32];
        let marker = root
            .join("identity")
            .join(super::LOCALHOST_MIGRATION_MARKER);
        std::fs::create_dir(root.join("identity")).unwrap();
        std::fs::write(&marker, super::localhost_marker_record(&[7; 32])).unwrap();
        let matching = super::localhost_marker_record(&super::localhost_file_key(&key).unwrap());
        let replacement = matching.clone();
        let path = marker.clone();
        super::set_localhost_migration_before_marker(Some(Box::new(move || {
            std::fs::write(&path, &replacement).unwrap();
        })));
        let result =
            super::migrated_localhost_config(root, &key, Some(&|| panic!("created roots")), true);
        super::set_localhost_migration_before_marker(None);
        assert_eq!(
            result.err().unwrap().to_string(),
            "identity/localhost-file-key-v1 is changed while read. Leave it unchanged, then restart."
        );
        assert_eq!(std::fs::read(marker).unwrap(), matching);
        assert!(super::encrypted_roots_absent(root).unwrap());
    }

    #[test]
    fn two_invalid_utf8_names_stay_distinct_os_paths() {
        use std::os::unix::ffi::OsStrExt;
        let root = std::env::temp_dir();
        set_migration_root(&root);
        let left = root.join(std::ffi::OsStr::from_bytes(b"Users/note-\x80.bin"));
        let right = root.join(std::ffi::OsStr::from_bytes(b"Users/note-\x81.bin"));
        assert_ne!(relative_os_path(&left), relative_os_path(&right));
        assert_ne!(relative_path(&left), relative_path(&right));
        let mut done = std::collections::HashSet::new();
        done.insert(relative_os_path(&left));
        assert!(!done.contains(&relative_os_path(&right)));
    }

    fn peak_resident_bytes() -> i64 {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let raw: i64 = usage.ru_maxrss;
        if cfg!(target_os = "linux") {
            raw * 1024
        } else {
            raw
        }
    }

    /// Start cost on a big old Home. Run by hand, one process per step:
    /// `SL_R23_ROOT=<dir> SL_R23_BUILD=1` plants 2,000 files (3 old files of
    /// 50 MiB, 1,900 small old files, 90 small and 7 20 MiB plain JSON files).
    /// Without `SL_R23_BUILD` it starts that Home twice and prints time, peak
    /// memory, opens and bytes read.
    #[test]
    #[ignore = "measurement, needs SL_R23_ROOT"]
    fn start_cost_on_a_big_old_home() {
        let root = std::path::PathBuf::from(std::env::var("SL_R23_ROOT").unwrap());
        let device_key = [0x23u8; 32];
        if std::env::var("SL_R23_BUILD").is_ok() {
            let users = root.join("Users");
            std::fs::create_dir_all(&users).unwrap();
            for i in 0..3 {
                let sealed =
                    localhost_provider::encrypt_bytes(&device_key, &vec![i; 50 << 20]).unwrap();
                std::fs::write(users.join(format!("big-{i}.bin")), sealed).unwrap();
            }
            for i in 0..1900 {
                let sealed =
                    localhost_provider::encrypt_bytes(&device_key, &[i as u8; 2048]).unwrap();
                std::fs::write(users.join(format!("old-{i}.bin")), sealed).unwrap();
            }
            for i in 0..90 {
                std::fs::write(
                    users.join(format!("plain-{i}.json")),
                    format!("{{\"n\":{i}}}"),
                )
                .unwrap();
            }
            for i in 0..7 {
                let mut body = b"{\"records\":[".to_vec();
                body.resize(20 << 20, b'0');
                std::fs::write(users.join(format!("plain-big-{i}.json")), body).unwrap();
            }
            return;
        }
        for run in ["first start", "second start"] {
            let _ = take_localhost_migration_opens();
            let _ = take_localhost_migration_bytes_read();
            let started = std::time::Instant::now();
            localhost_provider_bridge_config(&root, &device_key).unwrap();
            eprintln!(
                "SL_R23 {run}: {:?}, peak {} bytes, opens {}, bytes read {}",
                started.elapsed(),
                peak_resident_bytes(),
                take_localhost_migration_opens(),
                take_localhost_migration_bytes_read()
            );
        }
    }
}
