//! Build a Bus v2 capsule as a clean bundle or write the legacy component in place.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use elastos_common::{
    CapsuleExecution, CapsuleManifest, CapsuleRuntimeAbi, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_server::build_list;
use sha2::{Digest, Sha256};

mod encode;

const WIT_FILE: &str = "wit/elastos-bus-v2.wit";
const BUS_V2_WIT: &[u8] = include_bytes!("../../../wit-bus-v2/elastos-bus-v2.wit");
const TARGET: &str = "wasm32-unknown-unknown";

#[derive(Default)]
pub struct BuildOptions {
    pub dir: PathBuf,
    pub out: Option<PathBuf>,
    pub json: bool,
    pub replace: bool,
}

pub fn run(dir: PathBuf) -> anyhow::Result<()> {
    let dir = dir.canonicalize()?;
    let (manifest, _) = checked_entry(&dir)?;
    let entry = Path::new(&manifest.entrypoint);
    contained_output(&dir, entry)?;
    let component = build_component(&dir)?;
    let out = write_component(&dir, entry, &component)?;
    println!(
        "{}  {}",
        hex::encode(Sha256::digest(&component)),
        out.display()
    );
    Ok(())
}

/// Put the finished bundle in place and write its list, which describes the
/// private work folder. With `replace`, a folder that has the name moves aside
/// first. It is deleted only at the end, and only when it is exactly what an
/// earlier build and signature of this app made.
///
/// A build locks nothing. Whoever puts a folder at the bundle's name between the
/// check here and the move may find it under its kept name; it is never deleted.
fn publish(
    staging: tempfile::TempDir,
    dir: &Path,
    dest: &Path,
    app: &str,
    replace: bool,
) -> anyhow::Result<()> {
    let list = build_list::BuildList::of(app, staging.path())?.prepare(dest)?;
    // The rule from before the build, asked again for what is there now.
    bundle_place(dir, dest, app, replace)?;
    let earlier = build_list::read(dest);
    let aside = match std::fs::symlink_metadata(dest) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        found => found.map(|_| free_name(dest))?.map(Some)?,
    };
    swap(staging, list, dest, aside.as_deref())?;
    let Some(aside) = aside else {
        return Ok(());
    };
    if earlier.is_some_and(|earlier| earlier.matches(app, &aside)) {
        std::fs::remove_dir_all(&aside)?;
    } else {
        eprintln!(
            "{} was not exactly what the last build made, so nothing in it was deleted. \
             It is now {}",
            dest.display(),
            aside.display()
        );
    }
    Ok(())
}

/// Move the earlier folder aside, and give the new one and its list their names.
/// If any step fails, the earlier folder and its list are as they were.
fn swap(
    staging: tempfile::TempDir,
    list: build_list::Prepared,
    dest: &Path,
    aside: Option<&Path>,
) -> anyhow::Result<()> {
    if let Some(aside) = aside {
        std::fs::rename(dest, aside)?;
    }
    // A folder that is not empty is never replaced by a rename, so a build that
    // got the name a moment ago stays.
    let placed = std::fs::rename(staging.path(), dest).and_then(|()| {
        list.place().inspect_err(|_| {
            let _ = std::fs::rename(dest, staging.path());
        })
    });
    let new = staging.keep();
    placed.map_err(|error| put_back(&new, aside, dest, error))
}

/// `<name>.kept-1` beside `dest`, or the next number that is free.
fn free_name(dest: &Path) -> anyhow::Result<PathBuf> {
    let name = dest
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("expected a bundle directory name"))?;
    for number in 1..1000 {
        let mut kept = name.to_os_string();
        kept.push(format!(".kept-{number}"));
        let kept = dest.with_file_name(kept);
        if std::fs::symlink_metadata(&kept).is_err() {
            return Ok(kept);
        }
    }
    anyhow::bail!("too many kept folders beside {}", dest.display())
}

/// Give the earlier folder its name again. Both stay on disk, and the message
/// says where.
fn put_back(new: &Path, aside: Option<&Path>, dest: &Path, error: std::io::Error) -> anyhow::Error {
    let earlier = match aside {
        Some(aside) if std::fs::rename(aside, dest).is_err() => aside,
        _ => dest,
    };
    let mut said = format!("cannot put the new build at {}: {error}.", dest.display());
    for (what, place) in [("earlier", earlier), ("new", new)] {
        if place.exists() {
            said += &format!(" The {what} one is at {}.", place.display());
        }
    }
    anyhow::anyhow!(said)
}

pub fn run_with_options(options: BuildOptions) -> anyhow::Result<()> {
    let dir = options.dir.canonicalize()?;
    let out = options.out.unwrap_or_else(|| dir.join("dist/bundle"));
    if options.json && out.to_str().is_none() {
        anyhow::bail!("JSON output requires a UTF-8 bundle path");
    }
    let (manifest, bytes) = checked_entry(&dir)?;
    // Check before Cargo and again at assembly in case the path changed.
    bundle_place(&dir, &out, &manifest.name, options.replace)?;
    // The entrypoint is relative to the fresh bundle, not the source tree.
    entry_parts(Path::new(&manifest.entrypoint))?;
    let component = build_component(&dir)?;
    let cid = assemble_clean_bundle(&dir, &manifest, &bytes, &component, &out, options.replace)?;
    if options.json {
        let receipt = serde_json::json!({
            "bundle_cid": cid,
            "bundle_dir": out,
            "component_sha256": hex::encode(Sha256::digest(&component)),
        });
        println!("{receipt}");
    } else {
        println!("bundle_cid: {cid}\nbundle_dir: {}", out.display());
    }
    Ok(())
}

fn build_component(dir: &Path) -> anyhow::Result<Vec<u8>> {
    // One byte past the embedded contract is enough to tell a longer file
    // from a match, and the read stops there.
    // A missing file is a contract mismatch. Permission errors and other I/O
    // failures stay visible; masking them would hide a file the build could
    // not read.
    match read_wit(&dir.join(WIT_FILE)) {
        Ok(bytes) if bytes.as_slice() == BUS_V2_WIT => {}
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        Ok(_) | Err(_) => {
            anyhow::bail!("{WIT_FILE} does not match the embedded Bus v2 WIT");
        }
    }
    let cdylib = one_cdylib(dir)?;
    let scratch = tempfile::tempdir()?;
    let target_dir = scratch.path().canonicalize()?;
    if target_dir.starts_with(dir) {
        anyhow::bail!("the build directory must stay outside the capsule");
    }
    let remaps = remap_rustflags(dir, &target_dir, home_folder)?;
    let built = cargo(dir)
        .args([
            "build",
            "--locked",
            "--lib",
            "--target",
            TARGET,
            "--release",
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_ENCODED_RUSTFLAGS", remaps.encoded)
        .env("CARGO_BUILD_BUILD_DIR", &target_dir)
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()?;
    if !built.status.success() {
        return Err(cargo_failed("build", &built));
    }
    let core_path = target_dir
        .join(TARGET)
        .join("release")
        .join(format!("{cdylib}.wasm"));
    let core = std::fs::read(&core_path)
        .map_err(|_| anyhow::anyhow!("missing built core module {}", core_path.display()))?;
    let component = encode::componentize_core(&core, Some(ELASTOS_BUS_V2_CONTRACT))?;
    scan_forbidden_host_paths(&component, &remaps.forbidden_paths)?;
    Ok(component)
}

fn scan_forbidden_host_paths(component: &[u8], forbidden_paths: &[String]) -> anyhow::Result<()> {
    for path in forbidden_paths {
        if memchr::memmem::find(component, path.as_bytes()).is_some() {
            anyhow::bail!("emitted component contains an unremapped host path");
        }
    }
    Ok(())
}

/// Open each relative directory through its parent's handle. A source icon
/// and a staged file both stay under their respective roots.
#[cfg(unix)]
fn bundle_file(root: &Path, path: &Path, create: bool) -> anyhow::Result<std::fs::File> {
    use nix::fcntl::{open, openat, OFlag};
    use nix::sys::stat::{mkdirat, Mode};

    let mut parts = entry_parts(path)?;
    let leaf = parts.pop().expect("entry_parts requires a file name");
    let flags = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
    let directory = flags | OFlag::O_DIRECTORY | OFlag::O_RDONLY;
    let mut parent = open(root, directory, Mode::empty())?;
    for part in parts {
        if create {
            match mkdirat(&parent, part.as_os_str(), Mode::S_IRWXU) {
                Ok(()) | Err(nix::errno::Errno::EEXIST) => {}
                Err(err) => return Err(err.into()),
            }
        }
        parent = openat(&parent, part.as_os_str(), directory, Mode::empty())?;
    }
    let access = if create {
        OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY
    } else {
        OFlag::O_RDONLY
    };
    Ok(openat(
        &parent,
        leaf.as_os_str(),
        flags | access,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )?
    .into())
}

#[cfg(not(unix))]
fn bundle_file(root: &Path, path: &Path, create: bool) -> anyhow::Result<std::fs::File> {
    if create {
        let file = contained_output(root, path)?;
        create_missing_parents(root, path, "bundle file")?;
        return Ok(open_created(&file)?);
    }

    #[cfg(windows)]
    {
        use elastos_bundle_identity::{entry_kind, EntryKind};
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_SHARE_READ: u32 = 1;

        // Keep directories open without write/delete sharing until the icon is open.
        // Inspect each handle itself, including any reparse point at the leaf.
        let mut parts = entry_parts(path)?;
        let leaf = parts.pop().expect("entry_parts requires a file name");
        let mut cursor = root.to_owned();
        let mut parents = Vec::new();
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        for part in parts {
            cursor.push(part);
            let parent = options.open(&cursor)?;
            anyhow::ensure!(
                entry_kind(&parent.metadata()?) == EntryKind::Directory,
                "invalid icon directory {}",
                cursor.display()
            );
            parents.push(parent);
        }
        let icon = options.open(cursor.join(leaf))?;
        anyhow::ensure!(
            entry_kind(&icon.metadata()?) == EntryKind::RegularFile,
            "{} is not a regular file",
            path.display()
        );
        Ok(icon)
    }
    #[cfg(not(windows))]
    anyhow::bail!("this platform cannot open icons without following links")
}

/// Check the original traversal before resolving aliases or creating parents.
/// Only the dedicated distribution directory may be inside the source tree.
fn checked_bundle_path(dir: &Path, out: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
    anyhow::ensure!(
        out.file_name().is_some(),
        "expected a bundle directory name"
    );
    let path: PathBuf = std::env::current_dir()?.join(out).components().collect();
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if is_symlink(ancestor)? {
            // macOS routes /tmp and /var (including $TMPDIR) through /private.
            #[cfg(target_os = "macos")]
            if matches!(ancestor.to_str(), Some("/tmp" | "/var"))
                && ancestor.canonicalize()?
                    == Path::new("/private").join(ancestor.file_name().unwrap())
            {
                continue;
            }
            anyhow::bail!("bundle path {} contains a symlink", out.display());
        }
    }
    let mut base = path.parent().unwrap();
    while !base.try_exists()? {
        base = base
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing bundle parent"))?;
    }
    let relative = path.strip_prefix(base)?;
    entry_parts(relative).map_err(|_| anyhow::anyhow!("invalid bundle path {}", out.display()))?;
    let root = base.canonicalize()?;
    let dest = root.join(relative);
    if dest.starts_with(dir) && dest != dir.join("dist/bundle") {
        anyhow::bail!("choose a bundle directory outside the capsule or use dist/bundle");
    }
    Ok((root, relative.to_owned()))
}

/// The checked place for the bundle. It is free, or `replace` may use it: the
/// project's own `dist/bundle`, or a folder that is exactly an earlier build.
fn bundle_place(
    dir: &Path,
    out: &Path,
    app: &str,
    replace: bool,
) -> anyhow::Result<(PathBuf, PathBuf)> {
    let (root, relative) = checked_bundle_path(dir, out)?;
    let dest = root.join(&relative);
    anyhow::ensure!(
        build_list::may_write(&dest)?,
        "{} is not a list that a build wrote; the build needs that name",
        build_list::list_path(&dest)?.display()
    );
    let meta = match std::fs::symlink_metadata(&dest) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((root, relative)),
        meta => meta?,
    };
    if !replace {
        anyhow::bail!(
            "bundle directory {} already exists; add --replace to build this app again",
            out.display()
        );
    }
    let built = || build_list::read(&dest).is_some_and(|list| list.matches(app, &dest));
    anyhow::ensure!(
        meta.is_dir() && (dest == dir.join("dist/bundle") || built()),
        "{} is not what a build of this app made there, so --replace leaves it as it is",
        out.display()
    );
    Ok((root, relative))
}

fn bundle_destination(dir: &Path, out: &Path, app: &str, replace: bool) -> anyhow::Result<PathBuf> {
    let (root, relative) = bundle_place(dir, out, app, replace)?;
    create_missing_parents(&root, &relative, "bundle destination")?;
    Ok(root.join(relative))
}

fn assemble_clean_bundle(
    dir: &Path,
    manifest: &CapsuleManifest,
    manifest_bytes: &[u8],
    component_bytes: &[u8],
    out_dir: &Path,
    replace: bool,
) -> anyhow::Result<String> {
    use anyhow::Context;
    use elastos_server::bundle_admission::BUNDLE_WALK_BUDGET;
    use std::io::{Read, Write};

    let dest = bundle_destination(dir, out_dir, &manifest.name, replace)?;
    let staging = tempfile::tempdir_in(dest.parent().unwrap())?;
    let mut left = BUNDLE_WALK_BUDGET.max_total_bytes;
    for (path, bytes) in [
        ("capsule.json", manifest_bytes),
        (&manifest.entrypoint, component_bytes),
    ] {
        left = left
            .checked_sub(bytes.len() as u64)
            .context("bundle exceeds byte budget")?;
        bundle_file(staging.path(), Path::new(path), true)?.write_all(bytes)?;
    }
    if let Some(icon) = &manifest.icon {
        for size in [32, 64, 128, 256] {
            let path = Path::new(icon.trim()).join(format!("icon-{size}.png"));
            let file = bundle_file(dir, &path, false)
                .with_context(|| format!("cannot open icon {}", path.display()))?;
            let meta = file.metadata()?;
            anyhow::ensure!(meta.is_file(), "{} is not a regular file", path.display());
            left = left
                .checked_sub(meta.len())
                .context("bundle exceeds byte budget")?;
            let mut output = bundle_file(staging.path(), &path, true)?;
            let copied = std::io::copy(&mut file.take(meta.len() + 1), &mut output)?;
            anyhow::ensure!(copied == meta.len(), "icon size changed during build");
        }
    }
    let cid = elastos_server::stage_cmd::bundle_cid(staging.path())?;
    publish(staging, dir, &dest, &manifest.name, replace)?;
    Ok(cid)
}

/// Reads at most one byte past the embedded Bus v2 WIT.
///
/// The open matches `capsule_manifest_file::read`: stat the path without
/// following a link, then open with `O_NONBLOCK | O_NOFOLLOW`, then require a
/// regular file. A FIFO must not block the build, and a symlink must not
/// supply the contract bytes.
fn read_wit(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;

    let path_metadata = std::fs::symlink_metadata(path)?;
    if !path_metadata.file_type().is_file() {
        return Err(wit_not_file());
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(wit_not_file());
    }

    let mut bytes = Vec::new();
    file.take((BUS_V2_WIT.len() + 1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn wit_not_file() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{WIT_FILE} is not a regular file"),
    )
}

fn checked_entry(dir: &Path) -> anyhow::Result<(CapsuleManifest, Vec<u8>)> {
    let bytes = elastos_common::capsule_manifest_file::read(&dir.join("capsule.json"))?;
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes)?;
    if manifest.runtime_abi != Some(CapsuleRuntimeAbi::ElastosComponentV1) {
        anyhow::bail!("manifest runtime_abi must be elastos.component/v1");
    }
    if manifest.execution != Some(CapsuleExecution::Component) {
        anyhow::bail!("manifest execution must be component");
    }
    if manifest.bus_contract.as_deref() != Some(ELASTOS_BUS_V2_CONTRACT) {
        anyhow::bail!("manifest bus_contract must be {ELASTOS_BUS_V2_CONTRACT}");
    }
    let entry = Path::new(&manifest.entrypoint);
    let outside = !manifest.entrypoint.ends_with(".component.wasm")
        || entry.is_absolute()
        || entry
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir));
    if outside {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            manifest.entrypoint
        );
    }
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok((manifest, bytes))
}

/// The entrypoint resolved under `dir`. A symlink on that path can point
/// outside the capsule, so this refuses one before any byte is written.
fn contained_output(dir: &Path, entry: &Path) -> anyhow::Result<PathBuf> {
    let dir = dir.canonicalize()?;
    let parts = entry_parts(entry)?;
    let mut cursor = dir.clone();
    for (index, name) in parts.iter().enumerate() {
        cursor.push(name);
        let last = index + 1 == parts.len();
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "entrypoint {} is a symlink; refusing to write outside the capsule directory",
                    entry.display()
                );
            }
            Ok(meta) if meta.is_dir() => {
                if last {
                    anyhow::bail!(
                        "entrypoint {} must stay within the capsule directory",
                        entry.display()
                    );
                }
            }
            Ok(meta) if meta.is_file() => {
                if !last {
                    anyhow::bail!(
                        "entrypoint {} must stay within the capsule directory",
                        entry.display()
                    );
                }
            }
            Ok(_) => anyhow::bail!(
                "entrypoint {} must stay within the capsule directory",
                entry.display()
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let out = if last {
                    cursor.clone()
                } else {
                    dir.join(entry)
                };
                return parent_stays_inside(&dir, entry, &out);
            }
            Err(err) => return Err(err.into()),
        }
    }
    parent_stays_inside(&dir, entry, &cursor)
}

fn entry_parts(entry: &Path) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut parts = Vec::new();
    for part in entry.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_os_string()),
            _ => anyhow::bail!(
                "entrypoint {} must stay within the capsule directory",
                entry.display()
            ),
        }
    }
    if parts.is_empty() {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    }
    Ok(parts)
}

fn parent_stays_inside(dir: &Path, entry: &Path, out: &Path) -> anyhow::Result<PathBuf> {
    if !out.starts_with(dir) {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    }
    let Some(parent) = out.parent() else {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    };
    match std::fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            entry.display()
        ),
        Ok(meta) if meta.is_dir() => {
            let canonical_parent = parent.canonicalize()?;
            if canonical_parent != *dir && !canonical_parent.starts_with(dir) {
                anyhow::bail!(
                    "entrypoint {} must stay within the capsule directory",
                    entry.display()
                );
            }
        }
        Ok(_) => anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(out.to_path_buf())
}

fn create_missing_parents(dir: &Path, entry: &Path, label: &str) -> anyhow::Result<()> {
    let parts = entry_parts(entry)?;
    let mut cursor = dir.to_path_buf();
    for name in parts.iter().take(parts.len().saturating_sub(1)) {
        cursor.push(name);
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                anyhow::bail!(
                    "{label} {} has a symlink or non-directory parent {}",
                    dir.join(entry).display(),
                    cursor.display()
                );
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(create_err) = std::fs::create_dir(&cursor) {
                    match std::fs::symlink_metadata(&cursor) {
                        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
                        _ => {
                            return Err(anyhow::Error::new(create_err).context(format!(
                                "cannot create parent {} for {label} {}",
                                cursor.display(),
                                dir.join(entry).display()
                            )));
                        }
                    }
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn write_component(dir: &Path, entry: &Path, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    contained_output(dir, entry)?;
    create_missing_parents(dir, entry, "entrypoint")?;
    let out = contained_output(dir, entry)?;
    write_without_following(&out, bytes)?;
    Ok(out)
}

fn write_without_following(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if is_symlink(path)? {
        anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            path.display()
        );
    }
    let parent = path.parent().ok_or_else(|| {
        anyhow::anyhow!(
            "entrypoint {} must stay within the capsule directory",
            path.display()
        )
    })?;
    let tmp_path = entry_temp_path(parent);
    let mut remove_tmp = RemoveFile {
        path: &tmp_path,
        keep: false,
    };
    {
        use std::io::Write;
        let mut file = open_created(&tmp_path)?;
        file.write_all(bytes)?;
    }
    if is_symlink(path)? {
        anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            path.display()
        );
    }
    std::fs::rename(&tmp_path, path)?;
    remove_tmp.keep = true;
    Ok(())
}

fn is_symlink(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_symlink()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn entry_temp_path(parent: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TICK: AtomicU64 = AtomicU64::new(0);
    let tick = TICK.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".capsule-entrypoint-{}-{tick}.tmp",
        std::process::id()
    ))
}

fn open_created(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    }
}

struct RemoveFile<'a> {
    path: &'a Path,
    keep: bool,
}

impl Drop for RemoveFile<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

fn one_cdylib(dir: &Path) -> anyhow::Result<String> {
    let manifest = dir.join("Cargo.toml").canonicalize()?;
    let output = cargo(dir)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()?;
    if !output.status.success() {
        return Err(cargo_failed("metadata", &output));
    }
    let meta: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let package = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|package| {
            package["manifest_path"].as_str().is_some_and(|path| {
                let recorded = Path::new(path);
                recorded == manifest || recorded.canonicalize().ok().as_deref() == Some(&manifest)
            })
        })
        .ok_or_else(|| anyhow::anyhow!("component Cargo package not found in metadata"))?;
    let mut names = package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| {
            target["crate_types"]
                .as_array()
                .is_some_and(|types| types.iter().any(|kind| kind == "cdylib"))
        });
    let Some(name) = names.next().and_then(|target| target["name"].as_str()) else {
        anyhow::bail!("component crate must expose exactly one cdylib target");
    };
    if names.next().is_some() {
        anyhow::bail!("component crate must expose exactly one cdylib target");
    }
    Ok(name.replace('-', "_"))
}

fn cargo(dir: &Path) -> Command {
    let mut command = Command::new("cargo");
    command.current_dir(dir).stdin(Stdio::null()).env_clear();
    for key in [
        "PATH",
        "HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "TMPDIR",
        "CARGO_NET_OFFLINE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    for key in ["SYSTEMROOT", "USERPROFILE", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.envs([
        ("RUSTUP_AUTO_INSTALL", "0"),
        ("RUSTC_WRAPPER", ""),
        ("RUSTC_WORKSPACE_WRAPPER", ""),
        ("CARGO_INCREMENTAL", "0"),
        ("SOURCE_DATE_EPOCH", "0"),
        ("TZ", "UTC"),
        ("LC_ALL", "C"),
        ("LANG", "C"),
        ("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s"),
        ("CARGO_PROFILE_RELEASE_LTO", "true"),
        ("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1"),
        ("CARGO_PROFILE_RELEASE_PANIC", "abort"),
        ("CARGO_PROFILE_RELEASE_STRIP", "true"),
        ("CARGO_PROFILE_RELEASE_DEBUG", "0"),
    ]);
    command
}

#[derive(Debug)]
struct Remaps {
    encoded: String,
    forbidden_paths: Vec<String>,
}

fn path_text(path: &Path) -> anyhow::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("cannot remap a non-UTF-8 build path"))
}

fn remap_rustflags(
    dir: &Path,
    target_dir: &Path,
    resolve_home: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<Remaps> {
    let home = PathBuf::from(resolve_home()?);
    let host_dir = |key, default| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(default)
    };
    // rustc uses the last matching prefix. Put the specific build paths last.
    let mut flags = Vec::new();
    // Even a partially remapped path such as /scratch/.tmpXYZ retains this name.
    let scratch_name = target_dir
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("missing scratch directory name"))?;
    let mut forbidden_paths = vec![path_text(Path::new(scratch_name))?];
    for (path, to) in [
        (home.clone(), "/home/builder"),
        (host_dir("TMPDIR", std::env::temp_dir()), "/scratch"),
        (host_dir("RUSTUP_HOME", home.join(".rustup")), "/rustup"),
        (host_dir("CARGO_HOME", home.join(".cargo")), "/cargo"),
        (PathBuf::from(source_root()?), "/src/elastos-runtime"),
        (PathBuf::from(rustc_sysroot(dir)?), "/rust"),
        (dir.to_owned(), "/workspace"),
        // Cargo also puts dependency OUT_DIRs under this directory.
        (target_dir.to_owned(), "/target"),
    ] {
        // A lexical prefix can still be embedded when the directory is absent.
        let canonical = dir.join(&path).canonicalize().ok();
        for alias in std::iter::once(&path).chain(canonical.as_ref()) {
            let text = path_text(alias)?;
            let from = text.trim_end_matches(std::path::is_separator);
            let flag = remap_prefix(from, to)?;
            if flags.last() != Some(&flag) {
                flags.push(flag);
                forbidden_paths.push(from.to_owned());
            }
        }
    }
    flags.extend(["-Cdebuginfo=0".into(), "-Cstrip=symbols".into()]);
    Ok(Remaps {
        encoded: flags.join("\u{1f}"),
        forbidden_paths,
    })
}

/// Folder the path remap starts from.
///
/// `HOME` is that folder when a caller set it. The account home is only the
/// fallback, and it is the same fallback the build test uses.
fn home_folder() -> anyhow::Result<String> {
    let home = match std::env::var("HOME") {
        Ok(value) => Some(value).filter(|value| !value.is_empty()),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            anyhow::bail!(
                "HOME is not UTF-8; refusing to build a capsule that could embed a home path"
            )
        }
    };
    home_folder_with(home, account_home)
}

fn home_folder_with(
    env_home: Option<String>,
    fallback: impl FnOnce() -> Option<String>,
) -> anyhow::Result<String> {
    env_home.or_else(fallback).ok_or_else(|| {
        anyhow::anyhow!("HOME is unset; refusing to build a capsule that could embed a home path")
    })
}

fn account_home() -> Option<String> {
    // Unix falls back to passwd when HOME is unset/empty; Windows uses the profile folder.
    let path = dirs::home_dir()?;
    let text = path.into_os_string().into_string().ok()?;
    (!text.is_empty()).then_some(text)
}

fn remap_prefix(from: &str, to: &str) -> anyhow::Result<String> {
    if from.is_empty()
        || to.is_empty()
        || from.contains(['=', '\u{1f}'])
        || to.contains(['=', '\u{1f}'])
    {
        anyhow::bail!("remap path for {to} cannot be encoded");
    }
    Ok(format!("--remap-path-prefix={from}={to}"))
}

/// Lexical repository root of this binary. The path does not have to exist:
/// `build-capsule` remaps it as a string prefix, the same way the shell
/// builder remaps its checkout.
fn source_root() -> anyhow::Result<String> {
    let root = lexical_normal(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    if !root.is_absolute() {
        anyhow::bail!("runtime source root cannot be remapped");
    }
    root.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("runtime source root cannot be remapped"))
}

fn lexical_normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The compiler sysroot at capsule-build time.
fn rustc_sysroot(dir: &Path) -> anyhow::Result<String> {
    let output = std::process::Command::new("rustc")
        .current_dir(dir)
        .args(["--print", "sysroot"])
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| anyhow::anyhow!("rustc --print sysroot failed to start: {err}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        anyhow::bail!("rustc --print sysroot failed: {detail}");
    }
    let sysroot = String::from_utf8(output.stdout)
        .map_err(|_| anyhow::anyhow!("rustc sysroot is not utf-8"))?;
    let sysroot = sysroot.trim();
    if sysroot.is_empty() || sysroot.contains(['\n', '\r']) {
        anyhow::bail!("rustc sysroot cannot be remapped");
    }
    Ok(sysroot.to_string())
}

fn cargo_failed(verb: &str, output: &std::process::Output) -> anyhow::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        stderr.trim().to_string()
    };
    anyhow::anyhow!("cargo {verb} failed: {detail}")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{run, WIT_FILE};

    struct RestoreCwd(PathBuf);

    impl Drop for RestoreCwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    fn build_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn generated() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let restore = RestoreCwd(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path()).unwrap();
        elastos_server::init::init_bus2_capsule("hello").unwrap();
        drop(restore);
        let project = dir.path().join("hello");
        (dir, project)
    }

    fn refuses(edit: impl FnOnce(&Path), needles: &[&str]) {
        let _guard = build_lock();
        let (_dir, project) = generated();
        edit(&project);
        let err = run(project).unwrap_err().to_string();
        assert!(needles.iter().all(|needle| err.contains(needle)), "{err}");
    }

    #[test]
    fn build_capsule_cli_parses_a_directory() {
        use clap::Parser;
        let cli =
            crate::Cli::try_parse_from(["elastos", "build-capsule", "capsules/hello"]).unwrap();
        match cli.command {
            Some(crate::Commands::BuildCapsule { dir }) => {
                assert_eq!(dir, PathBuf::from("capsules/hello"));
            }
            _ => panic!("build-capsule did not parse the directory"),
        }
        assert!(crate::Cli::try_parse_from(["elastos", "build-capsule"]).is_err());
    }

    #[test]
    fn wit_read_stops_one_byte_past_the_embedded_contract() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("elastos-bus-v2.wit");
        let mut bytes = super::BUS_V2_WIT.to_vec();
        bytes.extend_from_slice(&[b'x'; 64]);
        std::fs::write(&path, &bytes).unwrap();
        let read = super::read_wit(&path).unwrap();
        assert_eq!(read.len(), super::BUS_V2_WIT.len() + 1);
        assert_eq!(&read[..super::BUS_V2_WIT.len()], super::BUS_V2_WIT);
        assert_eq!(read.last().copied(), Some(b'x'));
    }

    #[test]
    fn build_capsule_refuses_an_edited_wit_by_name() {
        refuses(
            |project| {
                let wit = project.join(WIT_FILE);
                let mut bytes = std::fs::read(&wit).unwrap();
                bytes.push(b'x');
                std::fs::write(wit, bytes).unwrap();
            },
            &["elastos-bus-v2.wit"],
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_wit_by_name() {
        refuses(
            |project| {
                let wit = project.join(WIT_FILE);
                let real = project.join("wit/real.wit");
                std::fs::rename(&wit, &real).unwrap();
                std::os::unix::fs::symlink(&real, &wit).unwrap();
            },
            &["elastos-bus-v2.wit", "not a regular file"],
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_fifo_wit_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::sync::mpsc;
        use std::time::Duration;

        let _guard = build_lock();
        let (_dir, project) = generated();
        let wit = project.join(WIT_FILE);
        std::fs::remove_file(&wit).unwrap();
        let c_path = CString::new(wit.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated path this test owns, and mkfifo
        // only creates a FIFO there.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(run(project));
        });
        let result = receiver.recv_timeout(Duration::from_secs(2));
        let err = result
            .expect("wit fifo read blocked")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("elastos-bus-v2.wit") && err.contains("not a regular file"),
            "{err}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_reports_a_wit_permission_error() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = build_lock();
        let (_dir, project) = generated();
        let wit_dir = project.join("wit");
        let mode = std::fs::symlink_metadata(&wit_dir)
            .unwrap()
            .permissions()
            .mode();
        let _restore = RestoreMode {
            path: wit_dir.clone(),
            mode,
        };
        let mut permissions = std::fs::symlink_metadata(&wit_dir).unwrap().permissions();
        permissions.set_mode(0o0);
        std::fs::set_permissions(&wit_dir, permissions).unwrap();
        let err = run(project).unwrap_err().to_string();
        assert!(
            err.contains("Permission denied") || err.contains("os error 13"),
            "{err}"
        );
        assert!(
            !err.contains("does not match"),
            "permission error was masked: {err}"
        );
    }

    #[test]
    fn build_capsule_refuses_an_entrypoint_that_escapes_the_folder() {
        refuses(
            |project| {
                let manifest_path = project.join("capsule.json");
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap())
                        .unwrap();
                manifest["entrypoint"] = "../hello.component.wasm".into();
                std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap())
                    .unwrap();
            },
            &[
                "must stay within the capsule directory",
                "../hello.component.wasm",
            ],
        );
    }

    #[test]
    fn build_capsule_refuses_a_failing_cargo_build() {
        refuses(
            |project| {
                std::fs::remove_file(project.join("Cargo.lock")).unwrap();
            },
            &["cargo build failed", "Cargo.lock"],
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn capsule_build_cli_prints_the_selected_bundle_receipt() {
        use clap::Parser;
        use sha2::{Digest, Sha256};

        const CHILD: &str = "ELASTOS_TEST_BUNDLE_CLI_ARGS";
        if let Ok(args) = std::env::var(CHILD) {
            let args: Vec<String> = serde_json::from_str(&args).unwrap();
            println!(); // Separate the receipt from the test harness prefix.
            crate::run_cli(crate::Cli::try_parse_from(args).unwrap())
                .await
                .unwrap();
            return;
        }

        for (custom, json) in [(false, false), (true, false), (false, true), (true, true)] {
            with_fake_cargo(&bus_v2_core(), |project| {
                let dir = project.canonicalize().unwrap();
                let stray = dir.join("hello.component.wasm");
                std::os::unix::fs::symlink("capsule.json", &stray).unwrap();
                let mut args = vec!["elastos", "capsule", "build", dir.to_str().unwrap()];
                let out = if custom {
                    dir.with_file_name("out")
                } else {
                    dir.join("dist/bundle")
                };
                if custom {
                    args.extend(["--out", out.to_str().unwrap()]);
                }
                if json {
                    args.push("--json");
                }
                let result = Command::new(std::env::current_exe().unwrap())
                    .arg("build_cmd::tests::capsule_build_cli_prints_the_selected_bundle_receipt")
                    .args(["--exact", "--nocapture"])
                    .env(CHILD, serde_json::to_string(&args).unwrap())
                    .output()
                    .unwrap();
                assert!(result.status.success(), "{args:?}: {result:?}");
                assert!(stray.is_symlink());
                let cid = elastos_server::stage_cmd::bundle_cid(&out).unwrap();
                let stdout = String::from_utf8(result.stdout).unwrap();
                if json {
                    let receipt: serde_json::Value = stdout
                        .lines()
                        .find_map(|line| serde_json::from_str(line).ok())
                        .expect("JSON receipt");
                    assert_eq!(receipt["bundle_cid"], cid);
                    assert_eq!(receipt["bundle_dir"], out.to_str().unwrap());
                    let component = std::fs::read(out.join("hello.component.wasm")).unwrap();
                    assert_eq!(
                        receipt["component_sha256"],
                        hex::encode(Sha256::digest(component))
                    );
                } else {
                    assert!(
                        stdout.contains(&format!(
                            "bundle_cid: {cid}\nbundle_dir: {}\n",
                            out.display()
                        )),
                        "{stdout}"
                    );
                }
            });
        }
    }

    #[cfg(unix)]
    #[test]
    fn host_remaps_and_scan_cover_links_and_their_targets() {
        with_set_home(
            "ELASTOS_TEST_HOST_ALIASES_CHILD",
            "build_cmd::tests::host_remaps_and_scan_cover_links_and_their_targets",
            || {
                use std::fs;
                use std::os::unix::fs::{symlink, PermissionsExt};
                let root = tempfile::tempdir().unwrap();
                let dir = root.path().canonicalize().unwrap();
                let mut paths = Vec::new();
                for (key, to) in [
                    ("HOME", "/home/builder"),
                    ("CARGO_HOME", "/cargo"),
                    ("RUSTUP_HOME", "/rustup"),
                    ("TMPDIR", "/scratch"),
                    ("SYSROOT", "/rust"),
                ] {
                    let link = dir.join(key);
                    let real = dir.join(format!("real-{key}"));
                    fs::create_dir(&real).unwrap();
                    symlink(&real, &link).unwrap();
                    std::env::set_var(key, link.join(""));
                    paths.extend([(link, to), (real, to)]);
                }
                let rustc = dir.join("rustc");
                fs::write(&rustc, "#!/bin/sh\necho \"$SYSROOT\"\n").unwrap();
                fs::set_permissions(&rustc, fs::Permissions::from_mode(0o755)).unwrap();
                std::env::set_var("PATH", &dir);
                fs::create_dir(dir.join("project")).unwrap();
                let target = dir.join("real-TMPDIR/.tmpUnique");
                let maps =
                    super::remap_rustflags(&dir.join("project"), &target, super::home_folder)
                        .unwrap();
                assert!(super::scan_forbidden_host_paths(
                    b"/scratch/.tmpUnique/release/build/generated/out/origin.rs",
                    &maps.forbidden_paths,
                )
                .is_err());
                paths.push((target, "/target"));
                for (path, to) in paths {
                    let flag = format!("--remap-path-prefix={}={to}", path.display());
                    assert!(
                        maps.encoded.split('\u{1f}').any(|arg| arg == flag),
                        "{flag}"
                    );
                    let bytes = path.as_os_str().as_encoded_bytes();
                    assert!(
                        super::scan_forbidden_host_paths(bytes, &maps.forbidden_paths).is_err(),
                        "{path:?}"
                    );
                }
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn real_cargo_repeats_component_bytes_and_bundle_cid() {
        with_set_home(
            "ELASTOS_TEST_REAL_CARGO_CHILD",
            "build_cmd::tests::real_cargo_repeats_component_bytes_and_bundle_cid",
            || {
                use std::fs;
                let (_root, project) = generated();
                // Reuse the WIT metadata so the only dependency is local.
                let core = bus_v2_core();
                let world = wasmparser::Parser::new(0)
                    .parse_all(&core)
                    .find_map(|item| match item.unwrap() {
                        wasmparser::Payload::CustomSection(s)
                            if s.name().starts_with("component-type:") =>
                        {
                            Some(s.data())
                        }
                        _ => None,
                    })
                    .unwrap();
                fs::write(project.join("src/world"), world).unwrap();
                fs::write(
                    project.join("Cargo.toml"),
                    r#"[package]
name = "hello"
version = "0.1.0"
edition = "2021"
[lib]
crate-type = ["cdylib"]
[dependencies]
generated = { path = "generated" }
"#,
                )
                .unwrap();
                let dep = project.join("generated");
                fs::create_dir_all(dep.join("src")).unwrap();
                fs::write(
                    dep.join("Cargo.toml"),
                    "[package]\nname = \"generated\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                )
                .unwrap();
                fs::write(
                    dep.join("build.rs"),
                    r#"fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("origin.rs"), "pub const ORIGIN: &str = file!();").unwrap();
}
"#,
                )
                .unwrap();
                fs::write(
                    dep.join("src/lib.rs"),
                    r#"include!(concat!(env!("OUT_DIR"), "/origin.rs"));
"#,
                )
                .unwrap();
                fs::write(
                    project.join("src/lib.rs"),
                    r#"
#[used]
#[link_section = "component-type:hello"]
static WORLD: [u8; include_bytes!("world").len()] = *include_bytes!("world");
#[export_name = "[async-lift]elastos:bus/lifecycle@2.0.0#run"]
pub fn run(_: i32) -> i32 {
    use std::{any::TypeId, hash::{DefaultHasher, Hash, Hasher}};
    struct Local;
    let mut h = DefaultHasher::new();
    (TypeId::of::<()>(), TypeId::of::<Local>()).hash(&mut h);
    std::hint::black_box(generated::ORIGIN).hash(&mut h);
    h.finish() as i32
}
#[export_name = "[callback][async-lift]elastos:bus/lifecycle@2.0.0#run"]
pub fn callback(_: i32, _: i32, _: i32) -> i32 { 0 }
#[no_mangle]
pub fn cabi_realloc(_: i32, _: i32, _: i32, _: i32) -> i32 { 0 }
"#,
                )
                .unwrap();
                assert!(Command::new("cargo")
                    .current_dir(&project)
                    .args(["generate-lockfile", "--offline"])
                    .status()
                    .unwrap()
                    .success());
                let build = |dir: &Path, base: &Path| {
                    let temp = tempfile::tempdir_in(base).unwrap();
                    let out = base.join(temp.path().file_name().unwrap()).join("bundle");
                    super::run_with_options(super::BuildOptions {
                        dir: dir.to_owned(),
                        out: Some(out.clone()),
                        json: true,
                        ..Default::default()
                    })
                    .unwrap();
                    (
                        fs::read(out.join("hello.component.wasm")).unwrap(),
                        elastos_server::stage_cmd::bundle_cid(&out).unwrap(),
                    )
                };
                let first = build(&project, Path::new("/tmp"));
                assert!(memchr::memmem::find(&first.0, b"/out/origin.rs").is_some());
                assert_eq!(first, build(&project, &std::env::temp_dir()));
                assert!(
                    memchr::memmem::find(&first.0, b"/target/wasm32-unknown-unknown/").is_some()
                );
                let moved = project.with_file_name("different length");
                fs::rename(&project, &moved).unwrap();
                assert_eq!(first, build(&moved, &std::env::temp_dir()));
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn build_scrubs_ambient_wrapper_and_profile_env_and_remaps_capsule_dir() {
        with_set_home(
            "ELASTOS_TEST_BUILD_ENV_CHILD",
            "build_cmd::tests::build_scrubs_ambient_wrapper_and_profile_env_and_remaps_capsule_dir",
            || {
                std::env::set_var("RUSTC_WRAPPER", "sccache");
                std::env::set_var("RUSTFLAGS", "ambient");
                std::env::set_var("CARGO_PROFILE_RELEASE_LTO", "false");
                std::env::set_var("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "16");
                std::env::set_var("RUSTC_WORKSPACE_WRAPPER", "other-wrapper");
                with_fake_cargo(&bus_v2_core(), |project| {
                    let dir = project.canonicalize().unwrap();
                    let fake = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                        .next()
                        .unwrap();
                    // Record before validation, even with the original four-remap stand-in.
                    let recorder = r#"#!/usr/bin/env python3
import os, sys, json
keys = ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTFLAGS", "CARGO_PROFILE_RELEASE_LTO",
        "CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "CARGO_NET_OFFLINE", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR")
with open("metadata.json" if sys.argv[1] == "metadata" else "build.json", "w") as f:
    json.dump({k: os.getenv(k) for k in keys}, f)
"#;
                    std::fs::write(fake.join("cargo"), format!("{recorder}{FAKE_CARGO}")).unwrap();
                    let result = run(dir.clone());
                    for step in ["metadata", "build"] {
                        let env: serde_json::Value = serde_json::from_slice(
                            &std::fs::read(dir.join(format!("{step}.json"))).unwrap(),
                        )
                        .unwrap();
                        assert_eq!(env["RUSTC_WRAPPER"], "", "{step}: {env}");
                        assert_eq!(env["RUSTC_WORKSPACE_WRAPPER"], "");
                        assert!(env["RUSTFLAGS"].is_null(), "{step}: {env}");
                        assert_eq!(env["CARGO_PROFILE_RELEASE_LTO"], "true");
                        assert_eq!(env["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"], "1");
                        assert_eq!(env["CARGO_NET_OFFLINE"], "true");
                        if step == "build" {
                            let remap = format!("--remap-path-prefix={}=/workspace", dir.display());
                            let target = env["CARGO_TARGET_DIR"].as_str().unwrap();
                            let flags = env["CARGO_ENCODED_RUSTFLAGS"].as_str().unwrap();
                            let target_flag = format!("--remap-path-prefix={target}=/target");
                            assert_eq!(
                                flags
                                    .split('\u{1f}')
                                    .filter(|f| f.contains(target))
                                    .collect::<Vec<_>>(),
                                [target_flag.as_str()]
                            );
                            assert!(
                                flags.split('\u{1f}').any(|flag| flag == remap),
                                "missing workspace remap: {env}"
                            );
                        }
                    }
                    result.unwrap();
                });
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn build_refuses_component_containing_unremapped_host_path() {
        with_set_home(
            "ELASTOS_TEST_HOST_PATH_CHILD",
            "build_cmd::tests::build_refuses_component_containing_unremapped_host_path",
            || {
                with_fake_cargo(&bus_v2_core(), |project| {
                    use wasm_encoder::Section;
                    let fake = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                        .next()
                        .unwrap();
                    let dir = project.canonicalize().unwrap();
                    let out = dir.with_file_name("out");
                    let core = fake.join("core.wasm");
                    let mut bytes = std::fs::read(&core).unwrap();
                    wasm_encoder::CustomSection {
                        name: "host-path".into(),
                        data: dir.as_os_str().as_encoded_bytes().into(),
                    }
                    .append_to(&mut bytes);
                    std::fs::write(core, bytes).unwrap();
                    let result = super::run_with_options(super::BuildOptions {
                        dir,
                        out: Some(out.clone()),
                        json: true,
                        ..Default::default()
                    });
                    assert!(
                        matches!(&result, Err(e) if e.to_string().contains("unremapped host path")),
                        "{result:?}"
                    );
                    assert!(!out.exists());
                })
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn capsule_build_assembles_clean_bundle_and_prints_stage_bundle_cid() {
        with_set_home(
            "ELASTOS_TEST_BUNDLE_RECEIPT_CHILD",
            "build_cmd::tests::capsule_build_assembles_clean_bundle_and_prints_stage_bundle_cid",
            check_bundle_receipt,
        );
    }

    #[cfg(unix)]
    fn check_bundle_receipt() {
        use sha2::{Digest, Sha256};

        const CHILD: &str = "ELASTOS_TEST_BUNDLE_PROJECT";
        if let Some(project) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(project);
            println!(); // End the test harness prefix in single-threaded runs.
            super::run_with_options(super::BuildOptions {
                out: Some(dir.with_file_name("out")),
                dir,
                json: true,
                ..Default::default()
            })
            .unwrap();
            return;
        }
        with_fake_cargo_files(&bus_v2_core(), |project, fake| {
            std::fs::write(fake.join("plant"), r#"{"kind":"manifest"}"#).unwrap();
            let project = project.canonicalize().unwrap();
            let out = project.with_file_name("out");
            std::fs::write(project.join(".DS_Store"), b"stray").unwrap();
            std::fs::write(project.join("src/extra.txt"), b"extra").unwrap();
            let manifest = std::fs::read(project.join("capsule.json")).unwrap();
            let result = Command::new(std::env::current_exe().unwrap())
                .arg("build_cmd::tests::capsule_build_assembles_clean_bundle_and_prints_stage_bundle_cid")
                .args(["--exact", "--nocapture"])
                .env(CHILD, &project)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(
                out.join("capsule.json").is_file(),
                "missing bundle manifest"
            );
            assert_eq!(std::fs::read(out.join("capsule.json")).unwrap(), manifest);
            assert_ne!(
                std::fs::read(project.join("capsule.json")).unwrap(),
                manifest
            );
            let component = std::fs::read(out.join("hello.component.wasm")).unwrap();
            assert_eq!(std::fs::read_dir(&out).unwrap().count(), 2);
            assert!(!project.join("hello.component.wasm").exists());
            let stdout = String::from_utf8(result.stdout).unwrap();
            let receipt: serde_json::Value = stdout
                .lines()
                .find_map(|line| serde_json::from_str(line).ok())
                .expect("JSON receipt");
            assert_eq!(
                receipt["bundle_cid"],
                elastos_server::stage_cmd::bundle_cid(&out).unwrap()
            );
            assert_eq!(receipt["bundle_dir"], out.to_str().unwrap());
            assert_eq!(
                receipt["component_sha256"],
                hex::encode(Sha256::digest(component))
            );
        });
    }

    #[test]
    #[cfg(unix)]
    fn default_bundle_keeps_only_declared_icons_and_nested_component() {
        with_set_home(
            "ELASTOS_TEST_DEFAULT_BUNDLE_CHILD",
            "build_cmd::tests::default_bundle_keeps_only_declared_icons_and_nested_component",
            check_default_bundle,
        );
    }

    #[cfg(unix)]
    fn check_default_bundle() {
        use std::fs;
        with_fake_cargo(&bus_v2_core(), |dir| {
            let path = dir.join("capsule.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            manifest["entrypoint"] = "nested/hello.component.wasm".into();
            manifest["icon"] = "nested/icons".into();
            fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            let icons = dir.join("nested/icons");
            fs::create_dir_all(&icons).unwrap();
            fs::write(icons.join("other.png"), b"extra").unwrap();
            let build = || {
                super::run_with_options(super::BuildOptions {
                    dir: dir.to_owned(),
                    out: None,
                    json: false,
                    ..Default::default()
                })
            };
            let out = dir.join("dist/bundle");
            let first = icons.join("icon-32.png");
            for size in [64, 128, 256] {
                fs::write(icons.join(format!("icon-{size}.png")), size.to_string()).unwrap();
            }
            std::os::unix::fs::symlink("other.png", &first).unwrap();
            let err = build().unwrap_err().to_string();
            assert!(err.contains("icon-32.png"), "{err}");
            assert!(!out.exists());
            fs::remove_file(&first).unwrap();
            fs::File::create(&first)
                .unwrap()
                .set_len(elastos_server::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes)
                .unwrap();
            assert!(build().unwrap_err().to_string().contains("byte budget"));
            assert!(!out.exists());
            fs::write(first, b"32").unwrap();
            let stray = dir.join("nested/hello.component.wasm");
            fs::create_dir(&stray).unwrap();
            build().unwrap();
            assert!(stray.is_dir());
            assert!(out.join("nested/hello.component.wasm").is_file());
            let copied = out.join("nested/icons");
            assert_eq!(fs::read_dir(&copied).unwrap().count(), 4);
            for size in [32, 64, 128, 256] {
                let file = copied.join(format!("icon-{size}.png"));
                assert_eq!(fs::read_to_string(file).unwrap(), size.to_string());
            }
            // A repeat build must refuse the existing bundle before Cargo metadata.
            fs::remove_file(dir.join("Cargo.toml")).unwrap();
            assert!(build().unwrap_err().to_string().contains("already exists"));
        });
    }

    #[cfg(unix)]
    #[test]
    fn replace_deletes_only_what_the_last_build_made() {
        use std::fs;
        with_fake_cargo(&bus_v2_core(), |project| {
            let dir = project.canonicalize().unwrap();
            let build_at = |out: Option<&Path>, replace| {
                super::run_with_options(super::BuildOptions {
                    dir: dir.clone(),
                    out: out.map(Path::to_owned),
                    replace,
                    ..Default::default()
                })
            };
            let build = |replace| build_at(None, replace);
            let dist = dir.join("dist");
            let out = dist.join("bundle");
            let kept = |number: u32| dist.join(format!("bundle.kept-{number}"));
            build(true).unwrap();
            assert!(build(false).unwrap_err().to_string().contains("--replace"));
            build(true).unwrap();
            assert!(!kept(1).exists());

            // One more file, one changed file, one missing file: nothing is deleted.
            fs::create_dir(out.join("modules")).unwrap();
            fs::write(out.join("modules/part.wasm"), "mine").unwrap();
            build(true).unwrap();
            let part = kept(1).join("modules/part.wasm");
            assert_eq!(fs::read_to_string(part).unwrap(), "mine");
            assert!(!out.join("modules").exists());
            fs::write(out.join("capsule.json"), "mine").unwrap();
            build(true).unwrap();
            assert_eq!(
                fs::read_to_string(kept(2).join("capsule.json")).unwrap(),
                "mine"
            );
            let list = dist.join("bundle.built.json");
            fs::write(&list, "my notes").unwrap();
            build(true).unwrap_err();
            assert_eq!(fs::read_to_string(&list).unwrap(), "my notes");
            fs::remove_file(&list).unwrap();
            build(true).unwrap();
            assert!(kept(3).join("capsule.json").is_file());

            // Outside dist/bundle, a folder that no build made stays where it is.
            let other = dir.with_file_name("other");
            fs::create_dir(&other).unwrap();
            for name in ["capsule.json", "Cargo.toml"] {
                fs::copy(dir.join(name), other.join(name)).unwrap();
            }
            for source in [&dir, &other] {
                build_at(Some(source), true).unwrap_err();
                assert!(source.join("Cargo.toml").is_file());
            }
            let elsewhere = dir.with_file_name("elsewhere");
            build_at(Some(&elsewhere), false).unwrap();
            build_at(Some(&elsewhere), true).unwrap();
            fs::write(elsewhere.join("notes.txt"), "mine").unwrap();
            build_at(Some(&elsewhere), true).unwrap_err();
            assert!(elsewhere.join("notes.txt").is_file());

            // A failed build leaves the earlier one as it was.
            fs::rename(dir.join("Cargo.toml"), dir.join("Cargo.away")).unwrap();
            build(true).unwrap_err();
            assert!(out.join("capsule.json").is_file());
            assert!(!kept(4).exists());
        });
    }

    /// Every state of the bundle's name and of its list's name, with and without
    /// `--replace`: whatever a build cannot prove to be its own stays on disk.
    #[test]
    fn a_build_takes_away_only_what_a_build_of_this_app_made() {
        use super::build_list::{list_path, BuildList};
        use std::fs;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Found {
            Nothing,
            Mine,
            MineChanged,
            AnotherApps,
            /// It appears after the checks and before the last step.
            SecondBuild,
            Link,
            NoList,
            NotesInsteadOfList,
        }
        use Found::*;
        // The bytes a person would miss, at `root` or in any folder below it.
        fn holds(root: &Path, text: &str) -> bool {
            fs::read_dir(root).unwrap().any(|entry| {
                let path = entry.unwrap().path();
                match path.is_dir() && !path.is_symlink() {
                    true => holds(&path, text),
                    false => fs::read_to_string(&path).is_ok_and(|now| now == text),
                }
            })
        }
        for (found, plain, replaced, kept) in [
            // What was there; does a build work without and with --replace; and
            // does the old folder stay as bundle.kept-1 then.
            (Nothing, true, true, false),
            (Mine, false, true, false),
            (MineChanged, false, true, true),
            (AnotherApps, false, true, true),
            (SecondBuild, false, false, false),
            (Link, false, false, false),
            (NoList, false, true, true),
            (NotesInsteadOfList, false, false, false),
        ] {
            for own_place in [true, false] {
                for replace in [false, true] {
                    let case = format!("{found:?} own place {own_place} replace {replace}");
                    let temp = tempfile::tempdir().unwrap();
                    let root = temp.path().canonicalize().unwrap();
                    let dir = root.join("project");
                    let dist = if own_place {
                        dir.join("dist")
                    } else {
                        root.join("elsewhere")
                    };
                    let dest = dist.join("bundle");
                    fs::create_dir_all(&dir).unwrap();
                    fs::create_dir_all(&dist).unwrap();
                    let put = |text: &str| {
                        fs::create_dir(&dest).unwrap();
                        fs::write(dest.join("app"), text).unwrap();
                    };
                    let list = |app| BuildList::of(app, &dest).unwrap().save(&dest).unwrap();
                    match found {
                        Nothing | SecondBuild => {}
                        Link => {
                            fs::create_dir(root.join("target")).unwrap();
                            fs::write(root.join("target/app"), "earlier").unwrap();
                            #[cfg(unix)]
                            std::os::unix::fs::symlink(root.join("target"), &dest).unwrap();
                            #[cfg(not(unix))]
                            continue;
                        }
                        _ => put("earlier"),
                    }
                    match found {
                        Mine => list("demo"),
                        MineChanged => {
                            list("demo");
                            fs::write(dest.join("mine"), "added").unwrap();
                        }
                        AnotherApps => list("other"),
                        NotesInsteadOfList => {
                            fs::write(list_path(&dest).unwrap(), "my notes").unwrap()
                        }
                        _ => {}
                    }
                    let staging = tempfile::tempdir_in(&dist).unwrap();
                    fs::write(staging.path().join("app"), "new").unwrap();
                    let built = super::bundle_place(&dir, &dest, "demo", replace).and_then(|_| {
                        if found == SecondBuild {
                            put("second");
                        }
                        super::publish(staging, &dir, &dest, "demo", replace)
                    });
                    // Outside the project only an unchanged build of this app may go.
                    let works = match (replace, own_place) {
                        (false, _) => plain,
                        (true, true) => replaced || found == SecondBuild,
                        (true, false) => matches!(found, Nothing | Mine),
                    };
                    assert_eq!(built.is_ok(), works, "{case}: {built:?}");
                    if works {
                        assert_eq!(
                            fs::read_to_string(dest.join("app")).unwrap(),
                            "new",
                            "{case}"
                        );
                        let list = super::build_list::read(&dest).unwrap();
                        assert!(list.matches("demo", &dest), "{case}");
                    }
                    let aside = dist.join("bundle.kept-1").exists();
                    let expected = works && replace && (kept || found == SecondBuild);
                    assert_eq!(aside, expected, "{case}");
                    if !matches!(found, Nothing | SecondBuild) {
                        // Only a proven build of this app is gone, and only after it worked.
                        let gone = found == Mine && works;
                        assert_eq!(holds(&root, "earlier"), !gone, "{case}");
                    }
                    for (state, text) in [
                        (MineChanged, "added"),
                        (SecondBuild, "second"),
                        (NotesInsteadOfList, "my notes"),
                    ] {
                        assert!(found != state || holds(&root, text), "{case}: lost {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_list_that_cannot_get_its_name_brings_the_earlier_build_back() {
        use std::fs;
        for earlier in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dest = temp.path().join("bundle");
            let staging = tempfile::tempdir_in(temp.path()).unwrap();
            fs::write(staging.path().join("app"), "new").unwrap();
            let list = super::build_list::BuildList::of("demo", staging.path()).unwrap();
            let list = list.prepare(&dest).unwrap();
            let notes = super::build_list::list_path(&dest).unwrap();
            fs::write(&notes, "my notes").unwrap();
            let aside = earlier.then(|| super::free_name(&dest).unwrap());
            if earlier {
                fs::create_dir(&dest).unwrap();
                fs::write(dest.join("app"), "earlier").unwrap();
            }
            let new = staging.path().to_owned();
            let said = super::swap(staging, list, &dest, aside.as_deref()).unwrap_err();
            assert!(
                said.to_string().contains(&new.display().to_string()),
                "{said}"
            );
            assert_eq!(said.to_string().contains("earlier"), earlier, "{said}");
            assert_eq!(fs::read_to_string(new.join("app")).unwrap(), "new");
            assert_eq!(fs::read_to_string(&notes).unwrap(), "my notes");
            let now = fs::read_to_string(dest.join("app")).ok();
            assert_eq!(now.as_deref(), earlier.then_some("earlier"));
        }
    }

    #[test]
    fn a_failed_swap_keeps_both_builds_and_says_where() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let (dest, new) = (temp.path().join("bundle"), temp.path().join("new"));
        fs::create_dir(&new).unwrap();
        for taken in [false, true] {
            let aside = super::free_name(&dest).unwrap();
            fs::create_dir(&aside).unwrap();
            fs::write(aside.join("app"), "earlier").unwrap();
            if taken {
                fs::write(dest.join("app"), "another build").unwrap();
            }
            let error = std::io::Error::other("no room");
            let said = super::put_back(&new, Some(&aside), &dest, error).to_string();
            let place = if taken { &aside } else { &dest };
            assert!(said.contains(&format!("earlier one is at {}", place.display())));
            assert!(said.contains(&new.display().to_string()), "{said}");
            assert_eq!(fs::read_to_string(place.join("app")).unwrap(), "earlier");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_destination_accepts_mac_temp_paths_outside_the_source() {
        for base in [PathBuf::from("/tmp"), std::env::temp_dir()] {
            let temp = tempfile::tempdir_in(&base).unwrap();
            let root = base.join(temp.path().file_name().unwrap());
            let source = root.join("source");
            std::fs::create_dir(&source).unwrap();
            let dir = source.canonicalize().unwrap();
            assert_eq!(
                super::bundle_destination(&dir, &root.join("out"), "app", false).unwrap(),
                root.canonicalize().unwrap().join("out")
            );
            assert!(super::bundle_destination(&dir, &source.join("out"), "app", false).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn bundle_parent_replaced_after_validation_names_the_destination() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let out = root.join("new/bundle");
        let (base, relative) = super::checked_bundle_path(&root.join("source"), &out).unwrap();
        std::os::unix::fs::symlink(&root, root.join("new")).unwrap();
        let err = super::create_missing_parents(&base, &relative, "bundle destination")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("bundle destination {}", out.display())),
            "{err}"
        );
        assert!(!err.contains("entrypoint"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn bundle_destination_refuses_source_paths_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = root.join("source");
        std::fs::create_dir(&dir).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        for out in [&dir, &dir.join("src/out"), &link, &link.join("missing/out")] {
            assert!(super::bundle_destination(&dir, out, "app", false).is_err());
        }
        assert!(!dir.join("src").exists());
        assert!(!root.join("missing").exists());
    }

    #[test]
    fn componentize_core_on_bus_v2_core_matches_pinned_sha256() {
        use sha2::{Digest, Sha256};
        let bytes =
            super::encode::componentize_core(&bus_v2_core(), Some(super::ELASTOS_BUS_V2_CONTRACT))
                .unwrap();
        assert_eq!(
            hex::encode(Sha256::digest(bytes)),
            "13dacf32292b1b6fc5409cc7ebb30e2fe0615ca2d59cb105f0c80e7a2530402c"
        );
    }

    fn bus_v2_core() -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v2/bus-v2-core.wasm");
        std::fs::read(&path)
            .unwrap_or_else(|err| panic!("checked-in Bus v2 core {}: {err}", path.display()))
    }

    /// `build-capsule` runs `cargo` from `PATH`. These tests put a stand-in
    /// first so the contract check and the entrypoint write run without
    /// crates.io or a wasm32 toolchain. The stand-in copies a checked-in core
    /// module into the scratch target directory `run` chooses. It refuses a
    /// cargo invocation that drops an argument, the temporary target
    /// directory, or the path-remap flags. When asked, it plants a symlink
    /// during `build`, after the pre-build path check has already passed.
    #[cfg(unix)]
    fn with_fake_cargo(core: &[u8], body: impl FnOnce(&Path)) {
        with_fake_cargo_files(core, |dir, _| body(dir));
    }

    #[cfg(unix)]
    fn with_fake_cargo_files(core: &[u8], body: impl FnOnce(&Path, &Path)) {
        let _guard = build_lock();
        let cargo = install_fake_cargo(core);
        let (_dir, project) = generated();
        body(&project, cargo.dir.path());
    }

    #[cfg(unix)]
    fn install_fake_cargo(core: &[u8]) -> FakeCargo {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("cargo");
        std::fs::write(&script, FAKE_CARGO).unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        let core_path = dir.path().join("core.wasm");
        std::fs::write(&core_path, core).unwrap();
        let mut path = std::ffi::OsString::from(dir.path());
        path.push(":");
        if let Some(current) = std::env::var_os("PATH") {
            path.push(current);
        }
        if let Ok(home) = std::env::var("ELASTOS_TEST_REMAP_HOME") {
            std::fs::write(dir.path().join("home"), home).unwrap();
        }
        FakeCargo {
            _path: RestoreEnv::set("PATH", path),
            dir,
        }
    }

    #[cfg(unix)]
    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let Ok(meta) = std::fs::symlink_metadata(&self.path) else {
                return;
            };
            let mut permissions = meta.permissions();
            permissions.set_mode(self.mode);
            let _ = std::fs::set_permissions(&self.path, permissions);
        }
    }

    #[cfg(unix)]
    struct RestoreEnv {
        key: &'static str,
        value: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl RestoreEnv {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let previous = std::env::var_os(key);
            std::env::set_var(key, value);
            Self {
                key,
                value: previous,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.value.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[cfg(unix)]
    struct FakeCargo {
        _path: RestoreEnv,
        dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    const FAKE_CARGO: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path

fixture = Path(__file__).parent

def fail(message):
    sys.exit(message)

def split_remap(flag):
    prefix = "--remap-path-prefix="
    if not flag.startswith(prefix):
        fail("not a remap flag: %r" % (flag,))
    body = flag[len(prefix) :]
    destinations = ("/home/builder", "/cargo", "/src/elastos-runtime", "/rust", "/workspace", "/scratch", "/rustup", "/target")
    for dest in destinations:
        suffix = "=" + dest
        if body.endswith(suffix):
            return body[: -len(suffix)], dest
    fail("remap destination is not one of the builder flags: %r" % (flag,))

def home_folder():
    home = os.environ.get("HOME") or ""
    if home:
        return home
    import pwd

    try:
        account = pwd.getpwuid(os.getuid()).pw_dir or ""
    except KeyError:
        account = ""
    if not account:
        fail("HOME is unset and the account home is unknown")
    return account

def require_build_rustflags():
    raw = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
    if raw is None:
        fail("CARGO_ENCODED_RUSTFLAGS missing")
    if "must-not-reach-cargo" in raw:
        fail("ambient CARGO_ENCODED_RUSTFLAGS reached cargo: %r" % (raw,))
    if raw.startswith("\x1f") or raw.endswith("\x1f") or "\x1f\x1f" in raw:
        fail("remap flags have an empty entry: %r" % (raw,))
    parts = raw.split("\x1f")
    if legacy_scan:
        if [split_remap(p)[1] for p in parts] != ["/home/builder", "/cargo", "/src/elastos-runtime", "/rust"]:
            fail("unexpected legacy remaps")
        return
    if len(parts) < 10 or parts[-2:] != ["-Cdebuginfo=0", "-Cstrip=symbols"]:
        fail("want all remap flags and two codegen flags, got %r" % (parts,))
    parsed = [split_remap(part) for part in parts[:-2]]
    home = home_folder()
    set_home = (fixture / "home").read_text() if (fixture / "home").exists() else ""
    if set_home and home != set_home:
        fail(
            "home folder %r is not the directory the test set %r" % (home, set_home)
        )
    if set_home:
        home = set_home
    cargo_home = os.environ.get("CARGO_HOME") or os.path.join(home, ".cargo")
    sysroot = subprocess.check_output(
        ["rustc", "--print", "sysroot"], text=True
    ).strip()
    root = next(src for src, dst in parsed if dst == "/src/elastos-runtime")
    expected = []
    for src, dst in [
        (home, "/home/builder"),
        (temporary, "/scratch"),
        (os.getenv("RUSTUP_HOME") or os.path.join(home, ".rustup"), "/rustup"),
        (cargo_home, "/cargo"),
        (root, "/src/elastos-runtime"),
        (sysroot, "/rust"),
        (str(capsule), "/workspace"),
        (str(target_dir), "/target"),
    ]:
        src = src.rstrip("/")
        expected.append((src, dst))
        if os.path.exists(src) and os.path.realpath(src) != src:
            expected.append((os.path.realpath(src), dst))
    if parsed != expected:
        fail("remaps %r want %r" % (parsed, expected))
    if not os.path.isabs(root) or ".." in Path(root).parts:
        fail("repo root remap is not a normalized absolute path: %r" % (root,))
    marker = os.path.join(root, "scripts", "build-component-capsule.sh")
    if not os.path.isfile(marker):
        fail("repo root %s is not the runtime checkout" % (root,))

def plant_during_build(capsule):
    if not (fixture / "plant").exists():
        return
    settings = json.loads((fixture / "plant").read_text())
    plant = settings["kind"]
    if plant == "manifest":
        (capsule / "capsule.json").write_bytes(b"{}")
        return
    entry = settings.get("entry", "")
    entry_path = Path(entry)
    if not entry or entry_path.is_absolute() or ".." in entry_path.parts:
        fail("refusing to plant an unsafe entry: %r" % (entry,))
    if plant == "entrypoint":
        victim = settings.get("victim", "")
        if not victim:
            fail("victim missing")
        link = capsule / entry_path
        link.parent.mkdir(parents=True, exist_ok=True)
        os.symlink(victim, link)
        return
    if plant == "parent":
        outside = settings.get("outside", "")
        if not outside:
            fail("outside missing")
        parent_rel = entry_path.parent
        if parent_rel in (Path("."), Path("")):
            fail("refusing to replace the capsule directory")
        os.symlink(outside, capsule / parent_rel)
        return
    fail("unknown test plant %r" % (plant,))

args = sys.argv[1:]
if not args:
    fail("missing cargo command")

def require(key, value):
    got = os.environ.get(key)
    if got != value:
        fail("%s=%r want %r" % (key, got, value))

def manifest_arg(argv):
    if argv.count("--manifest-path") != 1:
        fail("cargo args need one --manifest-path: %r" % (argv,))
    index = argv.index("--manifest-path")
    if index + 1 >= len(argv):
        fail("missing --manifest-path value")
    return argv[index + 1]

def args_match(actual, expected):
    if len(actual) != len(expected):
        return False
    for index, (got, want) in enumerate(zip(actual, expected)):
        if got == want:
            continue
        previous = actual[index - 1] if index else ""
        if previous == "--manifest-path" and Path(got).resolve() == Path(want).resolve():
            continue
        return False
    return True

require("RUSTUP_AUTO_INSTALL", "0")
# Only the pre-scan builder inherits the scan test's child marker.
legacy_scan = os.getenv("ELASTOS_TEST_HOST_PATH_CHILD") == "1"
if not legacy_scan:
    require("TZ", "UTC")
    require("LC_ALL", "C")
    require("LANG", "C")
    require("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s")
    require("CARGO_PROFILE_RELEASE_PANIC", "abort")
    require("CARGO_PROFILE_RELEASE_STRIP", "true")
    require("CARGO_PROFILE_RELEASE_DEBUG", "0")
ambient_flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
if ambient_flags is not None and "must-not-reach-cargo" in ambient_flags:
    fail("ambient CARGO_ENCODED_RUSTFLAGS reached cargo: %r" % (ambient_flags,))

manifest = manifest_arg(args)
capsule = Path(manifest).resolve().parent
if Path.cwd().resolve() != capsule:
    fail("cwd %s is not the capsule %s" % (Path.cwd(), capsule))

resolved_manifest = str(Path(manifest).resolve())
command = args[0]
if command == "metadata":
    expected = [
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        resolved_manifest,
    ]
    if not args_match(args, expected):
        fail("cargo metadata args %r want %r" % (args, expected))
    name = "hello"
    json.dump(
        {
            "packages": [
                {
                    "manifest_path": resolved_manifest,
                    "targets": [{"name": name, "crate_types": ["cdylib"]}],
                }
            ]
        },
        sys.stdout,
    )
    sys.exit(0)

if command == "build":
    target = os.environ.get("CARGO_TARGET_DIR")
    expected = [
        "build",
        "--locked",
        "--lib",
        "--target",
        "wasm32-unknown-unknown",
        "--release",
        "--manifest-path",
        resolved_manifest,
    ]
    if not args_match(args, expected):
        fail("cargo build args %r want %r" % (args, expected))
    require("CARGO_INCREMENTAL", "0")
    require("SOURCE_DATE_EPOCH", "0")
    if not legacy_scan:
        require("CARGO_BUILD_BUILD_DIR", target)
    if not target:
        fail("CARGO_TARGET_DIR missing")
    target_dir = Path(target).resolve()
    if not target_dir.is_dir():
        fail("CARGO_TARGET_DIR is not a directory: %s" % target)
    if target_dir == capsule or capsule in target_dir.parents:
        fail("build directory is inside the capsule")
    temporary = os.environ.get("TMPDIR") or "/tmp"
    temporary_root = Path(temporary).resolve()
    if temporary_root not in target_dir.parents:
        fail(
            "CARGO_TARGET_DIR %s is not under the temporary directory %s"
            % (target_dir, temporary_root)
        )
    require_build_rustflags()
    name = "hello"
    artifact = name.replace("-", "_") + ".wasm"
    dest = target_dir / "wasm32-unknown-unknown" / "release" / artifact
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes((fixture / "core.wasm").read_bytes())
    plant_during_build(capsule)
    sys.exit(0)

fail("unexpected cargo command " + command)
"#;

    #[cfg(unix)]
    fn set_entrypoint(project: &Path, entrypoint: &str) {
        let manifest_path = project.join("capsule.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["entrypoint"] = entrypoint.into();
        std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_entrypoint_outside_the_folder() {
        with_set_home(
            "ELASTOS_TEST_SYMLINK_ENTRY_CHILD",
            "build_cmd::tests::build_capsule_refuses_a_symlinked_entrypoint_outside_the_folder",
            check_symlinked_entry,
        );
    }

    #[cfg(unix)]
    fn check_symlinked_entry() {
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.wasm");
        std::fs::write(&victim, b"keep these exact bytes").unwrap();
        with_fake_cargo(&bus_v2_core(), |project| {
            std::os::unix::fs::symlink(&victim, project.join("hello.component.wasm")).unwrap();
            let err = run(project.to_path_buf()).unwrap_err().to_string();
            assert!(
                err.contains("symlink") && err.contains("hello.component.wasm"),
                "{err}"
            );
        });
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_parent_outside_the_folder() {
        with_set_home(
            "ELASTOS_TEST_SYMLINK_PARENT_CHILD",
            "build_cmd::tests::build_capsule_refuses_a_symlinked_parent_outside_the_folder",
            check_symlinked_parent,
        );
    }

    #[cfg(unix)]
    fn check_symlinked_parent() {
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("app.component.wasm");
        std::fs::write(&victim, b"keep these exact bytes").unwrap();
        with_fake_cargo(&bus_v2_core(), |project| {
            std::os::unix::fs::symlink(outside.path(), project.join("out")).unwrap();
            set_entrypoint(project, "out/app.component.wasm");
            let err = run(project.to_path_buf()).unwrap_err().to_string();
            assert!(
                err.contains("symlink") && err.contains("out/app.component.wasm"),
                "{err}"
            );
        });
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
    }

    /// Isolate HOME changes from the other tests in this executable.
    fn with_home_env(test_name: &str, home: Option<&std::ffi::OsStr>, body: impl FnOnce()) {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_HOME_CHILD";
        if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new(test_name)) {
            assert_eq!(std::env::var_os("HOME").as_deref(), home);
            assert!(std::env::var_os("ELASTOS_TEST_REMAP_HOME").is_none());
            body();
            return;
        }
        let _guard = build_lock();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([test_name, "--exact", "--nocapture"])
            .env(CHILD, test_name)
            .env_remove("HOME")
            .env_remove("ELASTOS_TEST_REMAP_HOME")
            .env("CARGO_NET_OFFLINE", "true");
        if let Some(home) = home {
            command.env("HOME", home);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "child selected no test: {stdout}"
        );
    }

    fn assert_account_home_remap() {
        let expected = dirs::home_dir().expect("account home");
        assert!(expected.is_absolute(), "{expected:?}");
        let home = super::home_folder().expect("home folder");
        assert!(!home.is_empty());
        assert_eq!(Path::new(&home), expected);
        let flags = super::remap_rustflags(Path::new("."), Path::new("target"), super::home_folder)
            .expect("account home remap");
        assert_eq!(
            flags.encoded.split('\u{1f}').next().unwrap(),
            format!("--remap-path-prefix={home}=/home/builder")
        );
        #[cfg(unix)]
        with_fake_cargo(&bus_v2_core(), |project| {
            run(project.to_path_buf()).unwrap()
        });
    }

    #[test]
    fn home_folder_and_remap_use_account_home_when_home_is_unset() {
        with_home_env(
            "build_cmd::tests::home_folder_and_remap_use_account_home_when_home_is_unset",
            None,
            assert_account_home_remap,
        );
    }

    #[test]
    #[cfg(unix)]
    fn home_folder_uses_account_home_when_home_is_empty() {
        with_home_env(
            "build_cmd::tests::home_folder_uses_account_home_when_home_is_empty",
            Some(std::ffi::OsStr::new("")),
            assert_account_home_remap,
        );
    }

    #[test]
    fn home_folder_prefers_set_home_without_calling_fallback() {
        assert_eq!(
            super::home_folder_with(Some("/set".into()), || panic!("unexpected fallback")).unwrap(),
            "/set"
        );
    }

    #[test]
    fn remap_rustflags_refuses_by_name_when_home_and_account_home_are_missing() {
        let err = super::remap_rustflags(Path::new("."), Path::new("target"), || {
            super::home_folder_with(None, || None)
        })
        .unwrap_err()
        .to_string();
        assert_eq!(
            err,
            "HOME is unset; refusing to build a capsule that could embed a home path"
        );
    }

    #[test]
    #[cfg(unix)]
    fn home_folder_refuses_non_utf8_home() {
        use std::os::unix::ffi::OsStrExt;
        with_home_env(
            "build_cmd::tests::home_folder_refuses_non_utf8_home",
            Some(std::ffi::OsStr::from_bytes(b"/home/invalid-\xff")),
            || {
                let err =
                    super::remap_rustflags(Path::new("."), Path::new("target"), super::home_folder)
                        .unwrap_err()
                        .to_string();
                assert!(err.contains("HOME is not UTF-8"), "{err}");
                assert!(err.contains("refusing to build a capsule"), "{err}");
            },
        );
    }

    /// Runs `body` in a child whose `HOME` is a directory this test created.
    ///
    /// Other tests in the full suite replace `HOME` in this process. The child
    /// keeps the directory set here, and both the build and the stand-in cargo
    /// read that directory.
    #[cfg(unix)]
    fn with_set_home(child_key: &str, test_name: &str, body: impl FnOnce()) {
        if std::env::var_os(child_key).is_some() {
            let set = std::env::var("HOME").expect("HOME");
            let resolved = super::home_folder().expect("home folder");
            assert_eq!(
                resolved, set,
                "build home {resolved} is not the folder this test set {set}"
            );
            let pinned = std::env::var("ELASTOS_TEST_REMAP_HOME").expect("set home");
            assert_eq!(pinned, set);
            body();
            return;
        }
        let _guard = build_lock();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let home = home.into_os_string().into_string().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([test_name, "--exact", "--nocapture"])
            .env(child_key, "1")
            .env("HOME", &home)
            .env("ELASTOS_TEST_REMAP_HOME", &home)
            .env("CARGO_NET_OFFLINE", "true")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "HOME {home} was the remap folder\n{stdout}{stderr}"
        );
        assert!(
            stdout.contains("1 passed"),
            "child selected no test: {stdout}"
        );
    }

    /// The symlink appears while `cargo build` is running, after the pre-build
    /// path check. Each of these tests fails if the post-build checks in
    /// `write_component` and `write_without_following` are removed.
    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlink_planted_at_the_entrypoint_during_build() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_PLANT_ENTRY_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_a_symlink_planted_at_the_entrypoint_during_build"
            ),
            || {
                let outside = tempfile::tempdir().unwrap();
                let victim = outside.path().join("victim.wasm");
                std::fs::write(&victim, b"keep these exact bytes").unwrap();
                with_fake_cargo_files(&bus_v2_core(), |project, fake| {
                    let plant = serde_json::json!({
                        "kind": "entrypoint", "entry": "hello.component.wasm", "victim": victim
                    });
                    std::fs::write(fake.join("plant"), plant.to_string()).unwrap();
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(
                        err.contains("symlink")
                            && err.contains("hello.component.wasm")
                            && err.contains("refusing to write outside the capsule directory"),
                        "{err}"
                    );
                    let link = project.join("hello.component.wasm");
                    assert!(
                        std::fs::symlink_metadata(&link)
                            .unwrap()
                            .file_type()
                            .is_symlink(),
                        "entrypoint symlink was replaced"
                    );
                });
                assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlink_planted_at_the_parent_during_build() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_PLANT_PARENT_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_a_symlink_planted_at_the_parent_during_build"
            ),
            || {
                let outside = tempfile::tempdir().unwrap();
                let victim = outside.path().join("app.component.wasm");
                std::fs::write(&victim, b"keep these exact bytes").unwrap();
                with_fake_cargo_files(&bus_v2_core(), |project, fake| {
                    set_entrypoint(project, "out/app.component.wasm");
                    let plant = serde_json::json!({
                        "kind": "parent", "entry": "out/app.component.wasm", "outside": outside.path()
                    });
                    std::fs::write(fake.join("plant"), plant.to_string()).unwrap();
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(
                        err.contains("symlink")
                            && err.contains("out/app.component.wasm")
                            && err.contains("refusing to write outside the capsule directory"),
                        "{err}"
                    );
                    assert!(
                        std::fs::symlink_metadata(project.join("out"))
                            .unwrap()
                            .file_type()
                            .is_symlink(),
                        "parent symlink was replaced"
                    );
                });
                assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_writes_an_entrypoint_in_a_missing_subfolder() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_SUBFOLDER_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_writes_an_entrypoint_in_a_missing_subfolder"
            ),
            || {
                with_fake_cargo(&bus_v2_core(), |project| {
                    assert!(!project.join("nested").exists());
                    set_entrypoint(project, "nested/app.component.wasm");
                    run(project.to_path_buf()).unwrap();
                    let output = project.join("nested/app.component.wasm");
                    let meta = std::fs::symlink_metadata(&output).unwrap();
                    assert!(meta.is_file());
                    assert!(!meta.file_type().is_symlink());
                    let bytes = std::fs::read(&output).unwrap();
                    assert_eq!(&bytes[..8], b"\0asm\x0d\x00\x01\x00");
                    let parent = std::fs::symlink_metadata(output.parent().unwrap()).unwrap();
                    assert!(parent.is_dir());
                    assert!(!parent.file_type().is_symlink());
                });
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_invalid_component_exports_by_name() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_EXPORTS_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_invalid_component_exports_by_name"
            ),
            || {
                with_fake_cargo(b"\0asm\x01\0\0\0", |project| {
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(err.contains("elastos:bus/lifecycle@2.0.0"), "{err}");
                    assert!(!project.join("hello.component.wasm").is_file());
                });
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_on_a_generated_fixture_succeeds_without_elastos_source() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let set = std::env::var("ELASTOS_TEST_REMAP_HOME").expect("set home");
            assert_eq!(super::home_folder().expect("home folder"), set);
            assert!(std::env::var_os("ELASTOS_SOURCE").is_none());
            // Ambient values that `run` must replace. Dropping an override
            // leaves one of these and the stand-in cargo fails. The encoded
            // rustflags must contain the builder’s remaps and codegen flags.
            std::env::set_var("RUSTUP_AUTO_INSTALL", "1");
            std::env::set_var("CARGO_ENCODED_RUSTFLAGS", "must-not-reach-cargo");
            std::env::set_var("CARGO_INCREMENTAL", "1");
            std::env::set_var("SOURCE_DATE_EPOCH", "1");
            std::env::set_var("CARGO_TARGET_DIR", "not-a-temporary-target");
            let _cargo = install_fake_cargo(&bus_v2_core());
            elastos_server::init::init_bus2_capsule("hello").unwrap();
            run(PathBuf::from("hello")).unwrap();
            let wasm = std::fs::read("hello/hello.component.wasm").unwrap();
            assert_eq!(&wasm[..8], b"\0asm\x0d\x00\x01\x00");
            assert!(!Path::new("hello/target").exists());
            return;
        }
        let _guard = build_lock();
        let dir = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let home = home_root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let home = home.into_os_string().into_string().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                concat!(
                    "build_cmd::tests::",
                    "build_capsule_on_a_generated_fixture_succeeds_without_elastos_source"
                ),
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", &home)
            .env("ELASTOS_TEST_REMAP_HOME", &home)
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("ELASTOS_SOURCE")
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        let wasm = std::fs::read(dir.path().join("hello/hello.component.wasm")).unwrap();
        assert_eq!(&wasm[..8], b"\0asm\x0d\x00\x01\x00");
        use sha2::Digest;
        let digest = hex::encode(sha2::Sha256::digest(&wasm));
        assert!(stdout.contains(&digest), "{stdout}");
        assert!(!dir.path().join("hello/target").exists());
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_tmpdir_inside_the_capsule() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_TMPDIR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let _cargo = install_fake_cargo(&bus_v2_core());
            elastos_server::init::init_bus2_capsule("hello").unwrap();
            let project = std::fs::canonicalize("hello").unwrap();
            let scratch = project.join("scratch");
            std::fs::create_dir(&scratch).unwrap();
            std::env::set_var("TMPDIR", &scratch);
            let err = run(project).unwrap_err().to_string();
            assert!(
                err.contains("the build directory must stay outside the capsule"),
                "{err}"
            );
            assert!(!Path::new("hello/hello.component.wasm").is_file());
            return;
        }
        let _guard = build_lock();
        let dir = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                concat!(
                    "build_cmd::tests::",
                    "build_capsule_refuses_a_tmpdir_inside_the_capsule"
                ),
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("CARGO_NET_OFFLINE", "true")
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(!dir.path().join("hello/hello.component.wasm").exists());
    }
}
