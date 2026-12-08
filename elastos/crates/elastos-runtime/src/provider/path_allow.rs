//! File allow-list for localhost and object.
//!
//! A single `STORAGE_ROOT` of the data directory would include
//! `identity/device.key`. Each helper gets its own child directories instead.
//! Each of those directories must already exist, be owned by the current user,
//! and must not be a symlink. `spawn_path_allow` starts localhost, object,
//! and chain. Chain's resolver files are read-only and are not a storage
//! root. The single-root `spawn_confined` does not start these helpers.

use super::rights::AdmittedRights;
use super::rights_table::RuntimeProviderId;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One rendered helper confinement. `landlock` is the path-beneath plan.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct HelperConfinement {
    pub seatbelt: String,
    pub landlock_abi: u32,
    pub landlock_handled: u64,
    pub landlock: Vec<super::landlock_plan::PathRule>,
    /// Data directory, its ancestors, and for object the `ElastOS` directory
    /// itself. Seatbelt `file-read-metadata` literals only. They are not
    /// Landlock rules: a path-beneath rule here would include
    /// `identity/device.key`.
    pub metadata: Vec<PathBuf>,
}

/// Object file roots. The seatbelt parameter is the first name. The directory
/// is the second. The third is write access. Seatbelt parameter names cannot
/// contain `/`, so `ElastOS_System` is the parameter for `ElastOS/System` and
/// `LibraryIndex` is the parameter for `ElastOS/SystemServices/Library`.
///
/// `Users` and `UsersAI` hold caller-chosen object names and stay writable.
/// `ElastOS/System` is read-only, including `ElastOS/System/Auth`: the helper
/// reads auth state and the recovery key and does not write them. The
/// published-CID index under `ElastOS/SystemServices/Library` is the one
/// SystemServices directory this helper may write. Home creates it before
/// the helper starts and leaves it owner-only.
///
/// Linux Landlock cannot exclude a child of a granted directory. Localhost
/// still grants `ElastOS`, so `ElastOS/SystemServices/Wallet` stays inside
/// that grant on Linux. macOS adds a Seatbelt deny for that wallet directory
/// after the `ElastOS` allow. The object helper does not grant `ElastOS`.
const OBJECT_ROOTS: &[(&str, &str, bool)] = &[
    ("ElastOS_System", "ElastOS/System", false),
    ("Users", "Users", true),
    ("UsersAI", "UsersAI", true),
    ("LibraryIndex", "ElastOS/SystemServices/Library", true),
];

/// macOS localhost deny. Not a Landlock rule: Linux cannot exclude this child.
/// Seatbelt rejects a `subpath` whose directory does not exist, so the macOS
/// launch creates this directory before `sandbox-exec` when it is missing.
const LOCALHOST_WALLET_DENY: &str =
    "(deny file-read* file-write* (subpath (param \"ELASTOS_WALLET\")))\n";
#[cfg(test)]
const LOCALHOST_WALLET_PARAM: &str = "ELASTOS_WALLET";
#[cfg(target_os = "macos")]
const LOCALHOST_WALLET_RELATIVE: &str = "ElastOS/SystemServices/Wallet";

/// `node_lifecycle_state_path` joins this directory under the data directory.
const CHAIN_ROOTS: &[&str] = &["chain-provider"];

/// Localhost serves a caller-chosen path under any file-backed root, so it
/// needs all seven: AppCapsules, ElastOS, Local, MyWebSite, Public, Users,
/// and UsersAI.
/// `(seatbelt parameter, directory under the data directory, write)`.
fn root_specs(provider: RuntimeProviderId) -> Vec<(&'static str, &'static str, bool)> {
    match provider {
        RuntimeProviderId::Localhost => elastos_common::localhost::FILE_BACKED_ROOTS
            .iter()
            .map(|name| (*name, *name, true))
            .collect(),
        RuntimeProviderId::Object => OBJECT_ROOTS.to_vec(),
        RuntimeProviderId::Chain => CHAIN_ROOTS
            .iter()
            .map(|name| (*name, *name, true))
            .collect(),
        RuntimeProviderId::Did
        | RuntimeProviderId::BundleProvider
        | RuntimeProviderId::Wallet
        | RuntimeProviderId::Model
        | RuntimeProviderId::Media => Vec::new(),
    }
}

/// The wallet directory localhost's macOS profile denies. Linux does not use
/// this path as an exclusion. The macOS launch creates it when it is missing.
#[cfg(target_os = "macos")]
pub(super) fn localhost_wallet_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(LOCALHOST_WALLET_RELATIVE)
}

/// Create `ElastOS/SystemServices/Wallet` when it is missing, at mode 0700.
/// Seatbelt will not install a `subpath` deny for a path that does not exist,
/// and that abort would stop localhost. An existing directory is left as it
/// is. A symlink or a non-directory on the path is refused.
#[cfg(target_os = "macos")]
pub(super) fn ensure_localhost_wallet_dir(data_dir: &Path) -> Result<PathBuf, String> {
    ensure_nested_directory(data_dir, LOCALHOST_WALLET_RELATIVE)?;
    Ok(localhost_wallet_dir(data_dir))
}

/// The data directory and every ancestor except `/`, for both the path the
/// caller passed and its canonical path. `/` already has `file-read*`.
fn metadata_literals(data_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let canonical = std::fs::canonicalize(data_dir).map_err(|_| {
        "provider start is refused: the data directory could not be resolved".to_string()
    })?;
    let mut paths = Vec::new();
    for start in [data_dir, canonical.as_path()] {
        let mut current = Some(start);
        while let Some(path) = current {
            if path == Path::new("/") {
                break;
            }
            if !paths.iter().any(|seen| seen == path) {
                paths.push(path.to_path_buf());
            }
            current = path.parent();
        }
    }
    if paths.is_empty() {
        return Err(
            "provider start is refused: the data directory has no metadata path".to_string(),
        );
    }
    Ok(paths)
}

/// `granted` is a path-beneath rule. `/` and any ancestor of `identity/` or
/// `identity/device.key` reaches the device key.
fn reaches_device_key(data_dir: &Path, granted: &Path) -> bool {
    if !granted.is_absolute() || granted == Path::new("/") {
        return true;
    }
    let identity = data_dir.join("identity");
    let key = identity.join("device.key");
    identity.starts_with(granted) || key.starts_with(granted)
}

/// The effective user is the current user. The single-root storage check uses
/// the same id.
fn current_user() -> u32 {
    unsafe { libc::geteuid() as u32 }
}

/// Where a root may resolve. `Child` and `Nested` stay inside the data
/// directory. A `Declared` root may sit elsewhere, such as a site root, but
/// never in `identity/`. The device-key check already refuses the data
/// directory and every directory above it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Child,
    Nested,
    Declared,
}

/// `path` is one allow-list root. It must be a real directory this user owns,
/// its resolved path must not reach `identity/` or `identity/device.key`, and
/// it must resolve where `placement` allows. Returns the identity checked, the
/// held directory, and the resolved path.
fn require_real_root(
    data_dir: &Path,
    name: &str,
    path: &Path,
    placement: Placement,
) -> Result<(u64, u64, std::os::fd::OwnedFd, PathBuf), String> {
    // A declared root names its own path; a fixed root lives in the data directory.
    let at = match placement {
        Placement::Declared => format!("at {}", path.display()),
        _ => "in the data directory".to_string(),
    };
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| format!("provider start is refused: {name} is missing. Create a directory named {name} that you own {at}, then start Home again."))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("provider start is refused: {name} is a symlink"));
    }
    if !metadata.is_dir() {
        return Err(format!("provider start is refused: {name} is not a directory. Replace it with a directory you own {at}, then start Home again."));
    }
    if metadata.uid() != current_user() {
        return Err(format!("provider start is refused: {name} is not owned by the current user. Give {name} to this user ({at}), or replace it with a directory this user owns, then start Home again."));
    }
    let resolved = std::fs::canonicalize(path)
        .map_err(|_| format!("provider start is refused: {name} could not be resolved"))?;
    let data_resolved = std::fs::canonicalize(data_dir).map_err(|_| {
        "provider start is refused: the data directory could not be resolved".to_string()
    })?;
    if reaches_device_key(&data_resolved, &resolved) {
        return Err(format!(
            "provider start is refused: {name} reaches identity/device.key"
        ));
    }
    let inside = match placement {
        Placement::Child => resolved.parent() == Some(data_resolved.as_path()),
        Placement::Nested => resolved.starts_with(&data_resolved) && resolved != data_resolved,
        Placement::Declared => !resolved.starts_with(data_resolved.join("identity")),
    };
    if !inside {
        let place = match placement {
            Placement::Declared => "is in identity",
            _ => "resolves outside the data directory",
        };
        return Err(format!("provider start is refused: {name} {place}"));
    }
    // Open the directory now and hold it until the rule is added. A later
    // name at this path is a different inode. The opened identity has to be
    // the identity just checked.
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("provider start is refused: {name} contains NUL"))?;
    let held = super::root_pin::hold_directory(&c_path).map_err(|errno| {
        format!("provider start is refused: {name} could not be held open (errno {errno})")
    })?;
    let opened = std::fs::File::from(held);
    let opened_meta = opened.metadata().map_err(|error| {
        format!("provider start is refused: {name} could not be stated: {error}")
    })?;
    if opened_meta.dev() != metadata.dev() || opened_meta.ino() != metadata.ino() {
        return Err(format!(
            "provider start is refused: {name} changed while it was checked"
        ));
    }
    Ok((
        metadata.dev(),
        metadata.ino(),
        std::os::fd::OwnedFd::from(opened),
        resolved,
    ))
}

/// The provider's fixed roots, then its declared roots. Each is checked, held
/// open, and bound to its device and inode before any rule names it. The
/// Seatbelt renderer refuses a parameter name a launch parameter already uses.
fn resolve_roots(
    provider: RuntimeProviderId,
    data_dir: &Path,
    declared: &[DeclaredRoot],
) -> Result<Vec<super::landlock_plan::AllowRoot>, String> {
    if !data_dir.is_absolute() {
        return Err(
            "provider start is refused: the data directory path is not absolute".to_string(),
        );
    }
    let mut wanted = Vec::new();
    for (param, relative, write) in root_specs(provider) {
        let placement = [Placement::Child, Placement::Nested][usize::from(relative.contains('/'))];
        wanted.push((param, relative, data_dir.join(relative), write, placement));
    }
    for root in declared {
        if wanted.iter().any(|taken| taken.0 == root.param) {
            let name = root.param;
            return Err(format!(
                "provider start is refused: {name} names a root twice"
            ));
        }
        if !root.path.is_absolute() {
            let name = root.param;
            return Err(format!(
                "provider start is refused: {name} is not an absolute path"
            ));
        }
        wanted.push((
            root.param,
            root.param,
            root.path.clone(),
            root.write,
            Placement::Declared,
        ));
    }
    if wanted.is_empty() {
        return Err("provider start is refused: the path allow-list has no file roots".to_string());
    }
    let mut resolved: Vec<super::landlock_plan::AllowRoot> = Vec::with_capacity(wanted.len());
    for (param, label, path, write, placement) in wanted {
        if placement == Placement::Nested {
            ensure_nested_directory(data_dir, label)?;
        }
        let (dev, ino, held, real) = require_real_root(data_dir, label, &path, placement)?;
        // Seatbelt matches a resolved path, so a declared root is named by it.
        let path = if placement == Placement::Declared {
            real
        } else {
            path
        };
        resolved.push(super::landlock_plan::AllowRoot {
            name: param,
            path,
            dev,
            ino,
            held: Some(held),
            write,
        });
    }
    Ok(resolved)
}

/// Create each missing component of `relative` at mode 0700. A symlink or a
/// non-directory on that path is refused. Open each one without following a link, at 0700.
fn ensure_nested_directory(data_dir: &Path, relative: &str) -> Result<(), String> {
    let mut current = data_dir.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!(
                "provider start is refused: {relative} resolves outside the data directory"
            ));
        }
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "provider start is refused: {relative} is a symlink"
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(format!(
                    "provider start is refused: {relative} is not a directory. Replace it with a directory you own, then start Home again."
                ));
            }
            Ok(_) => elastos_common::localhost::private_dir(&current, relative, false)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                elastos_common::localhost::private_dir(&current, relative, true)?;
            }
            Err(err) => {
                return Err(format!(
                    "provider start is refused: {relative} could not be created: {err}"
                ));
            }
        }
    }
    Ok(())
}

/// A root one provider declares beyond its fixed roots: its parameter name,
/// an absolute directory, and whether the provider may write there. The plan
/// binds it to the device and inode checked; a sibling it does not name stays
/// outside both the Seatbelt profile and the Landlock rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredRoot {
    pub param: &'static str,
    pub path: PathBuf,
    pub write: bool,
}

/// Media writes only its supplied staging directory. Runtime owns the parent.
pub fn media_declared_roots(staging_root: &Path) -> Vec<DeclaredRoot> {
    vec![DeclaredRoot {
        param: "MediaStaging",
        path: staging_root.to_path_buf(),
        write: true,
    }]
}

/// The supplied tools directory contributes exactly two executable files.
pub fn media_declared_helpers(tools_root: &Path) -> super::child::Declared {
    super::child::Declared {
        helpers: vec![tools_root.join("ffmpeg"), tools_root.join("ffprobe")],
        tcp_connect: Vec::new(),
    }
}

pub(super) fn render_with_plan(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    data_dir: &Path,
    executable: &Path,
    landlock_abi: u32,
) -> Result<(HelperConfinement, super::landlock_plan::Plan), String> {
    render_declared_with_helpers_and_plan(
        provider,
        admitted,
        data_dir,
        &[],
        executable,
        landlock_abi,
        &super::child::Declared::default(),
    )
}

/// Compose identity-bound roots and exact helper files before either OS installs them.
pub(super) fn render_declared_with_helpers_and_plan(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    data_dir: &Path,
    declared: &[DeclaredRoot],
    executable: &Path,
    landlock_abi: u32,
    bindings: &super::child::Declared,
) -> Result<(HelperConfinement, super::landlock_plan::Plan), String> {
    bindings.check(admitted)?;
    if matches!(provider, RuntimeProviderId::Media) && !bindings.tcp_connect.is_empty() {
        return Err("media plan refused: media uses no TCP ports".into());
    }
    for helper in &bindings.helpers {
        let canonical_data = std::fs::canonicalize(data_dir).map_err(|e| e.to_string())?;
        if reaches_device_key(&canonical_data, helper)
            || helper.starts_with(canonical_data.join("identity"))
        {
            return Err("provider plan refused: helper reaches identity".into());
        }
    }
    let (mut confinement, mut plan) = render_declared_with_plan(
        provider,
        admitted,
        data_dir,
        declared,
        executable,
        landlock_abi,
    )?;
    if !bindings.helpers.is_empty() {
        confinement
            .seatbelt
            .push_str("(allow process-fork)\n(allow signal (target children))\n");
    }
    confinement
        .seatbelt
        .push_str(&super::macos_profile::render_declared(
            &bindings.helpers,
            &bindings.tcp_connect,
        ));
    for path in declared
        .iter()
        .filter(|_| admitted.admits("storage"))
        .map(|r| &r.path)
        .chain(bindings.helpers.iter())
    {
        for ancestor in metadata_literals(path.parent().ok_or("provider path has no parent")?)? {
            if !confinement.metadata.contains(&ancestor) {
                let index = confinement.metadata.len();
                confinement.seatbelt.push_str(&format!(
                    "(allow file-read-metadata (literal (param \"META_{index}\")))\n"
                ));
                confinement.metadata.push(ancestor);
            }
        }
    }
    for helper in &bindings.helpers {
        confinement.seatbelt.push_str(&format!(
            "(allow file-read* (literal \"{}\"))\n",
            helper.display()
        ));
    }
    #[cfg(target_os = "linux")]
    super::landlock_plan::bind_helpers(&mut plan, &bindings.helpers)?;
    #[cfg(target_os = "macos")]
    for helper in &bindings.helpers {
        let (file, dev, ino) = hold_macos_helper(helper)?;
        plan.rules.push(super::landlock_plan::PathRule(
            "HELPER_EXECUTABLE",
            helper.clone(),
            super::landlock_plan::BINARY,
        ));
        plan.file_pins.push(Some((dev, ino)));
        plan.held.push(Some(file));
    }
    confinement.landlock = plan.rules.clone();
    Ok((confinement, plan))
}

#[cfg(target_os = "macos")]
fn hold_macos_helper(helper: &Path) -> Result<(std::os::fd::OwnedFd, u64, u64), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(helper)
        .map_err(|_| "provider plan refused: cannot hold helper".to_string())?;
    let held = file.metadata().map_err(|e| e.to_string())?;
    let named = std::fs::symlink_metadata(helper).map_err(|e| e.to_string())?;
    if !held.is_file() || (held.dev(), held.ino()) != (named.dev(), named.ino()) {
        return Err("provider plan refused: helper changed during check".into());
    }
    if held.permissions().mode() & 0o111 == 0 {
        return Err("provider plan refused: helper has no execute bit".into());
    }
    Ok((file.into(), held.dev(), held.ino()))
}

pub(super) fn render_declared_with_plan(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    data_dir: &Path,
    declared: &[DeclaredRoot],
    executable: &Path,
    landlock_abi: u32,
) -> Result<(HelperConfinement, super::landlock_plan::Plan), String> {
    let storage = admitted.admits("storage");
    let executable_right = admitted.admits("bound-executable");
    let mut roots = if storage {
        resolve_roots(provider, data_dir, declared)?
    } else {
        Vec::new()
    };
    if reaches_device_key(data_dir, executable) {
        return Err(
            "provider start is refused: the executable path reaches identity/device.key"
                .to_string(),
        );
    }
    let names: Vec<(&str, bool)> = roots.iter().map(|root| (root.name, root.write)).collect();
    let chain = matches!(provider, RuntimeProviderId::Chain);
    // Chain's measured profile has no ancestor metadata. The data directory
    // stays out of the Seatbelt text, so identity/device.key stays unreadable.
    // A grant without storage has no file roots and no metadata literals.
    let mut metadata = if chain || !storage {
        Vec::new()
    } else {
        metadata_literals(data_dir)?
    };
    if matches!(provider, RuntimeProviderId::Object) && storage {
        // The auth-state walk stats `ElastOS` on the way to `ElastOS/System/Auth`.
        // That directory is not a root. A metadata literal lets the walk reject
        // a symlink there. It does not grant the other children of `ElastOS`.
        // Linux Landlock does not mediate stat, so the Landlock plan stays
        // `ElastOS/System` and still cannot exclude a child of a granted directory.
        let elast = data_dir.join("ElastOS");
        if !metadata.iter().any(|path| path == &elast) {
            metadata.push(elast);
        }
    }
    let mut seatbelt = super::macos_profile::render_path_allow_profile(
        &names,
        metadata.len(),
        chain,
        storage,
        executable_right,
    )?;
    if storage && matches!(provider, RuntimeProviderId::Localhost) {
        // After the ElastOS allow. Last-match Seatbelt denies the wallet
        // directory. An exec-only grant has no file root, so it does not get
        // this subpath. Linux Landlock cannot exclude that child; this line is
        // macOS only and is not a Landlock rule.
        seatbelt.push_str(LOCALHOST_WALLET_DENY);
    }
    if matches!(provider, RuntimeProviderId::Media) {
        seatbelt.push_str("(allow file-read* (literal \"/dev/null\"))\n");
    }
    let plan = super::landlock_plan::build_path_allow_plan(
        provider,
        admitted,
        &mut roots,
        executable,
        landlock_abi,
    )?;
    if plan
        .rules
        .iter()
        .any(|rule| reaches_device_key(data_dir, &rule.1))
    {
        return Err(
            "provider start is refused: the Landlock plan reaches identity/device.key".to_string(),
        );
    }
    Ok((
        HelperConfinement {
            seatbelt,
            landlock_abi: plan.abi,
            landlock_handled: plan.handled,
            landlock: plan.rules.clone(),
            metadata,
        },
        plan,
    ))
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    const EXE: &str = "/opt/elastos/helper-provider";

    fn render(
        component_key: &str,
        data_dir: &Path,
        executable: &Path,
        abi: u32,
    ) -> Result<super::HelperConfinement, String> {
        let provider = super::super::rights_table::RuntimeProviderId::path_allow(component_key)
            .ok_or_else(|| {
                format!(
                    "provider start is refused: component key \"{component_key}\" has no path allow-list"
                )
            })?;
        let admitted = super::super::rights::admit_runtime_grant(provider);
        Ok(super::render_with_plan(provider, &admitted, data_dir, executable, abi)?.0)
    }

    fn real_data_dir() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("data directory");
        for name in elastos_common::localhost::FILE_BACKED_ROOTS {
            std::fs::create_dir(tmp.path().join(name))
                .unwrap_or_else(|err| panic!("{name}: {err}"));
        }
        std::fs::create_dir(tmp.path().join("chain-provider")).expect("chain-provider");
        tmp
    }
    const WALLET_PROFILE: &str = "\
(version 1)
(deny default)
(deny network*)
(allow process-exec (literal (param \"PROVIDER_EXECUTABLE\")))
(allow file-read* (literal \"/\"))
(allow sysctl-read)
(allow file-read* (literal (param \"STORAGE_PARENT\")))
(allow file-read* file-write* (subpath (param \"STORAGE_ROOT\")))
";

    fn reaches(granted: &Path, secret: &Path) -> bool {
        !granted.is_absolute() || granted == Path::new("/") || secret.starts_with(granted)
    }

    fn quoted<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
        let rest = line.split_once(marker)?.1;
        Some(&rest[..rest.find('"')?])
    }

    #[test]
    fn localhost_object_and_chain_profiles_omit_device_key() {
        let held = real_data_dir();
        let data_dir = held.path();
        let executable = Path::new(EXE);
        let identity = data_dir.join("identity");
        let key = identity.join("device.key");
        let store = include_str!("../../../elastos-identity/src/store.rs");
        assert!(
            store.contains("data_dir.join(\"identity\").join(\"device.key\")"),
            "device.key path moved"
        );
        let auth = include_str!("../../../elastos-server/src/auth.rs");
        assert!(auth.contains("const AUTH_STATE_ROOT: &str = \"ElastOS/System/Auth\""));
        assert!(auth.contains("localhost://Users/"));
        assert!(auth.contains("localhost://UsersAI/"));
        let lifecycle = include_str!("../../../../../capsules/chain-provider/src/lifecycle.rs");
        assert!(lifecycle.contains(".join(\"chain-provider\")"));
        for name in ["ElastOS", "Users", "UsersAI"] {
            assert!(
                elastos_common::localhost::FILE_BACKED_ROOTS.contains(&name),
                "{name} left the file-backed roots"
            );
        }

        let cases: &[(&str, &[&str])] = &[
            (
                "localhost-provider",
                elastos_common::localhost::FILE_BACKED_ROOTS,
            ),
            (
                "object-provider",
                &["ElastOS_System", "Users", "UsersAI", "LibraryIndex"],
            ),
            ("chain-provider", &["chain-provider"]),
        ];
        let did = super::super::landlock_plan::build(
            super::super::rights_table::RuntimeProviderId::Did,
            &super::super::rights::admit_committed(
                super::super::rights_table::RuntimeProviderId::Did,
            ),
            &super::super::landlock_plan::Bindings {
                storage_root: "/provider/Did".into(),
                provider_executable: "/bin/Did".into(),
                storage_dev: 1,
                storage_ino: 1,
            },
            5,
        )
        .unwrap();
        let storage_mask = did
            .rules
            .iter()
            .find(|rule| rule.0 == "STORAGE_ROOT")
            .unwrap()
            .2;
        let binary_mask = did
            .rules
            .iter()
            .find(|rule| rule.0 == "PROVIDER_EXECUTABLE")
            .unwrap()
            .2;
        let did_loaders: Vec<_> = did
            .rules
            .iter()
            .filter(|rule| rule.0 == "LANDLOCK_LOADER_PATHS")
            .map(|rule| rule.1.clone())
            .collect();

        for (component_key, expected) in cases {
            assert!(
                super::super::rights_table::RuntimeProviderId::from_component_key(component_key)
                    .is_none(),
                "{component_key} stays outside single-root spawn_confined"
            );
            let rendered = render(component_key, data_dir, executable, 5)
                .unwrap_or_else(|err| panic!("{component_key}: {err}"));
            let chain = *component_key == "chain-provider";
            assert!(rendered
                .seatbelt
                .starts_with("(version 1)\n(deny default)\n(deny network*)\n"));
            if chain {
                assert!(rendered.seatbelt.contains(
                    "(allow network-outbound (remote unix-socket (literal \"/private/var/run/mDNSResponder\")) (remote ip))"
                ));
                assert!(rendered.seatbelt.contains(
                    "(allow file-read* (literal \"/var\") (literal \"/var/run/resolv.conf\"))"
                ));
                assert!(!rendered.seatbelt.contains("mach-lookup"));
                assert!(!rendered.seatbelt.contains("/etc"));
                assert!(
                    rendered.metadata.is_empty(),
                    "chain metadata would name the data directory"
                );
            } else {
                assert!(!rendered.seatbelt.contains("(allow network"));
                assert!(
                    !rendered.metadata.is_empty(),
                    "{component_key} metadata literals"
                );
                assert!(rendered.metadata.iter().any(|path| path == data_dir));
                if *component_key == "object-provider" {
                    assert!(
                        rendered
                            .metadata
                            .iter()
                            .any(|path| path == &data_dir.join("ElastOS")),
                        "object stats ElastOS itself so the auth walk can reject a symlink"
                    );
                }
            }
            assert!(rendered
                .metadata
                .iter()
                .all(|path| { path != Path::new("/") && path != &key && path != &identity }));
            assert!(!rendered
                .landlock
                .iter()
                .any(|rule| rendered.metadata.iter().any(|path| path == &rule.1)));
            assert!(!rendered
                .seatbelt
                .contains(data_dir.to_str().expect("data directory path")));
            assert!(!rendered.seatbelt.contains("identity"));
            assert!(!rendered.seatbelt.contains("STORAGE_ROOT"));
            assert!(!rendered.seatbelt.contains("STORAGE_PARENT"));
            assert_eq!(rendered.landlock_abi, did.abi);
            assert_eq!(rendered.landlock_handled, did.handled);

            let mut subpaths = Vec::new();
            let mut literals = Vec::new();
            for line in rendered.seatbelt.lines() {
                if let Some(name) = quoted(line, "(subpath (param \"") {
                    subpaths.push(name);
                } else if let Some(name) = quoted(line, "(literal (param \"") {
                    literals.push(name);
                } else if quoted(line, "(subpath \"").is_some() || line.contains("(subpath ") {
                    panic!("{component_key} subpath is not a named root: {line}");
                } else if let Some(path) = quoted(line, "(literal \"") {
                    let allowed = if chain {
                        path == "/"
                            || path == "/var"
                            || path == "/var/run/resolv.conf"
                            || path == "/private/var/run/mDNSResponder"
                    } else {
                        path == "/"
                    };
                    assert!(allowed, "{component_key} literal {path}");
                }
            }
            if *component_key == "localhost-provider" {
                assert!(
                    rendered
                        .seatbelt
                        .contains(super::LOCALHOST_WALLET_DENY.trim()),
                    "localhost macOS profile denies the wallet directory"
                );
                assert_eq!(
                    subpaths.last().copied(),
                    Some(super::LOCALHOST_WALLET_PARAM)
                );
                subpaths.pop();
                assert!(
                    rendered
                        .landlock
                        .iter()
                        .any(|rule| rule.1.ends_with("ElastOS")),
                    "Linux still grants ElastOS; Landlock cannot exclude the wallet child"
                );
                assert!(
                    !rendered
                        .landlock
                        .iter()
                        .any(|rule| rule.0 == super::LOCALHOST_WALLET_PARAM),
                    "the wallet deny is not a Landlock rule"
                );
            }
            if *component_key == "object-provider" {
                assert!(
                    rendered.landlock.iter().any(
                        |rule| rule.0 == "ElastOS_System" && rule.1.ends_with("ElastOS/System")
                    ),
                    "object grants ElastOS/System"
                );
                assert!(rendered
                    .seatbelt
                    .contains("(allow file-read* (subpath (param \"ElastOS_System\")))"));
                assert!(!rendered
                    .seatbelt
                    .contains("file-write* (subpath (param \"ElastOS_System\"))"));
                assert!(
                    !rendered
                        .landlock
                        .iter()
                        .any(|rule| rule.1 == data_dir.join("ElastOS")),
                    "object no longer grants all of ElastOS"
                );
            }
            assert_eq!(subpaths, *expected, "{component_key} seatbelt roots");
            assert_eq!(literals.first().copied(), Some("PROVIDER_EXECUTABLE"));
            if chain {
                assert_eq!(literals, ["PROVIDER_EXECUTABLE"]);
            } else {
                assert!(
                    literals.len() > 1
                        && literals
                            .iter()
                            .skip(1)
                            .all(|name| name.starts_with("META_")),
                    "{component_key} literals {literals:?}"
                );
            }
            for line in rendered.seatbelt.lines() {
                if line.contains("META_") {
                    assert!(line.contains("file-read-metadata"), "{line}");
                    assert!(!line.contains("file-read-data"), "{line}");
                    assert!(!line.contains("subpath"), "{line}");
                }
            }

            let (roots, rest): (Vec<_>, Vec<_>) = rendered.landlock.iter().partition(|rule| {
                rule.0 != "PROVIDER_EXECUTABLE"
                    && rule.0 != "LANDLOCK_LOADER_PATHS"
                    && rule.0 != "READ_ONLY_FILE"
            });
            let resolver: Vec<_> = rendered
                .landlock
                .iter()
                .filter(|rule| rule.0 == "READ_ONLY_FILE")
                .collect();
            if chain {
                const ALLOWED: &[&str] = &["/etc/nsswitch.conf", "/etc/hosts", "/etc/resolv.conf"];
                for rule in &resolver {
                    let path = rule.1.to_str().unwrap();
                    assert!(ALLOWED.contains(&path), "{path}");
                    assert_eq!(rule.2, 4, "{path}");
                    assert!(!rule.1.starts_with(data_dir));
                }
            } else {
                assert!(resolver.is_empty(), "{component_key} gained resolver files");
            }
            assert_eq!(roots.len(), expected.len(), "{component_key} root count");
            for (rule, name) in roots.iter().zip(expected.iter()) {
                let relative = match *name {
                    "ElastOS_System" => "ElastOS/System",
                    "LibraryIndex" => "ElastOS/SystemServices/Library",
                    other => other,
                };
                let path = data_dir.join(relative);
                assert_eq!(rule.0, *name, "{component_key}");
                assert_eq!(rule.1, path, "{component_key}");
                assert!(
                    rule.1.starts_with(data_dir) && rule.1 != data_dir,
                    "allow list grew to the whole data directory: {:?}",
                    rule.1
                );
                if *name == "ElastOS_System" {
                    assert_eq!(
                        rule.1.parent().and_then(|parent| parent.parent()),
                        Some(data_dir)
                    );
                } else if *name == "LibraryIndex" {
                    assert_eq!(
                        rule.1
                            .parent()
                            .and_then(|parent| parent.parent())
                            .and_then(|parent| parent.parent()),
                        Some(data_dir)
                    );
                } else {
                    assert_eq!(rule.1.parent(), Some(data_dir));
                }
                assert!(
                    !reaches(&rule.1, &key) && !reaches(&rule.1, &identity),
                    "{component_key} reaches the device key through {}",
                    rule.1.display()
                );
                let mask = if *name == "ElastOS_System" {
                    0xc
                } else {
                    storage_mask
                };
                assert_eq!(rule.2, mask, "{component_key} {name}");
            }
            let executable_rules: Vec<_> = rest
                .iter()
                .filter(|rule| rule.0 == "PROVIDER_EXECUTABLE")
                .collect();
            assert_eq!(executable_rules.len(), 1, "{component_key} executable");
            assert_eq!(executable_rules[0].1, executable);
            assert_eq!(executable_rules[0].2, binary_mask);
            let loaders: Vec<_> = rest
                .iter()
                .filter(|rule| rule.0 == "LANDLOCK_LOADER_PATHS")
                .map(|rule| rule.1.clone())
                .collect();
            assert_eq!(loaders, did_loaders, "{component_key} loaders");
            for rule in &rendered.landlock {
                assert!(
                    !reaches(&rule.1, &key) && !reaches(&rule.1, &identity),
                    "{component_key} Landlock rule {} reaches the device key",
                    rule.1.display()
                );
                assert_ne!(
                    rule.1, data_dir,
                    "allow list grew to the whole data directory"
                );
                if *component_key == "object-provider" {
                    let text = rule.1.to_string_lossy();
                    assert!(
                        !text.ends_with("SystemServices")
                            && !text.contains("SystemServices/Wallet")
                            && !text.contains("SystemServices/Content"),
                        "{component_key} granted {text}"
                    );
                }
            }
        }

        let wallet = super::super::macos_profile::render_macos_profile(
            super::super::rights_table::RuntimeProviderId::Wallet,
            &super::super::rights::admit_committed(
                super::super::rights_table::RuntimeProviderId::Wallet,
            ),
        );
        assert_eq!(
            wallet, WALLET_PROFILE,
            "wallet profile changed; single-root profiles stay byte-identical"
        );
        let oracle = include_str!("../../../../../capsules/wallet-provider/confine.sb");
        let oracle_rules: Vec<_> = oracle
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('('))
            .collect();
        let wallet_rules: Vec<_> = wallet
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('('))
            .collect();
        assert_eq!(wallet_rules, oracle_rules, "wallet profile left its oracle");

        let refused = render("wallet-provider", data_dir, executable, 5);
        assert!(refused.is_err(), "wallet stays on its single-root profile");
    }

    #[test]
    fn object_system_root_is_created_when_the_home_has_no_elastos_directory() {
        use std::os::unix::fs::PermissionsExt;
        let held = tempfile::tempdir().expect("data directory");
        let data = held.path();
        std::fs::create_dir(data.join("Users")).unwrap();
        std::fs::create_dir(data.join("UsersAI")).unwrap();
        assert!(!data.join("ElastOS").exists());
        let rendered = render("object-provider", data, Path::new(EXE), 5)
            .expect("a missing ElastOS/System is created");
        let system = data.join("ElastOS/System");
        let meta = std::fs::symlink_metadata(&system).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        let library = data.join("ElastOS/SystemServices/Library");
        let library_meta = std::fs::symlink_metadata(&library).unwrap();
        assert!(library_meta.is_dir());
        assert_eq!(library_meta.permissions().mode() & 0o777, 0o700);
        assert!(!data.join("ElastOS/SystemServices/Wallet").exists());
        assert!(rendered.landlock.iter().any(|rule| rule.1 == system));
        assert!(rendered.landlock.iter().any(|rule| rule.1 == library));
    }

    #[test]
    fn an_existing_library_index_is_narrowed_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let held = tempfile::tempdir().expect("data directory");
        let data = held.path();
        std::fs::create_dir(data.join("Users")).unwrap();
        std::fs::create_dir(data.join("UsersAI")).unwrap();
        let library = data.join("ElastOS/SystemServices/Library");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o755)).unwrap();
        render("object-provider", data, Path::new(EXE), 5).expect("existing Library is narrowed");
        let mode = |path: &std::path::Path| {
            std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        let services = data.join("ElastOS/SystemServices");
        assert_eq!(mode(&library), 0o700);
        assert_eq!(mode(&services), 0o700);
        std::fs::set_permissions(&services, std::fs::Permissions::from_mode(0o755)).unwrap();
        render("object-provider", data, Path::new(EXE), 5).expect("a second start narrows again");
        assert_eq!(mode(&library), 0o700);
        assert_eq!(mode(&services), 0o700);
        assert!(!data.join("ElastOS/SystemServices/Wallet").exists());
    }

    #[cfg(target_os = "macos")]
    fn seatbelt_defines(
        rendered: &super::HelperConfinement,
        data: &Path,
        wallet: &Path,
    ) -> Vec<(String, PathBuf)> {
        let mut names = Vec::new();
        for line in rendered.seatbelt.lines() {
            if let Some(name) = quoted(line, "(param \"") {
                if !names.iter().any(|seen| seen == name) {
                    names.push(name.to_string());
                }
            }
        }
        names
            .into_iter()
            .map(|name| {
                let path = if name == "ElastOS_System" {
                    data.join("ElastOS/System")
                } else if name == "LibraryIndex" {
                    data.join("ElastOS/SystemServices/Library")
                } else if name == "ELASTOS_WALLET" {
                    wallet.to_path_buf()
                } else if name == "PROVIDER_EXECUTABLE" {
                    PathBuf::from("/bin/cat")
                } else if let Some(rest) = name.strip_prefix("META_") {
                    rendered.metadata[rest.parse::<usize>().unwrap()].clone()
                } else {
                    data.join(&name)
                };
                (name, path)
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn sandboxed_cat(
        rendered: &super::HelperConfinement,
        defines: &[(String, PathBuf)],
        file: &Path,
    ) -> std::process::Output {
        let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
        command.arg("-p").arg(&rendered.seatbelt);
        for (name, path) in defines {
            command.arg("-D").arg(format!("{name}={}", path.display()));
        }
        command
            .arg("/bin/cat")
            .arg(file)
            .output()
            .expect("sandbox-exec")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn localhost_seatbelt_denies_the_wallet_directory() {
        let held = real_data_dir();
        let data = held.path();
        let note_dir = data.join("ElastOS/System");
        std::fs::create_dir_all(&note_dir).unwrap();
        let note = note_dir.join("note.txt");
        std::fs::write(&note, b"readable").unwrap();
        let wallet = super::localhost_wallet_dir(data);
        std::fs::create_dir_all(&wallet).unwrap();
        let secret = wallet.join("wallet-key.hex");
        std::fs::write(&secret, b"wallet-secret").unwrap();
        let data = std::fs::canonicalize(data).unwrap();
        let note = data.join("ElastOS/System/note.txt");
        let wallet = super::localhost_wallet_dir(&data);
        let secret = wallet.join("wallet-key.hex");
        let rendered = render("localhost-provider", &data, Path::new(EXE), 5).unwrap();
        let defines = seatbelt_defines(&rendered, &data, &wallet);
        let denied = sandboxed_cat(&rendered, &defines, &secret);
        assert!(
            !denied.status.success(),
            "wallet file was readable: {}",
            String::from_utf8_lossy(&denied.stdout)
        );
        assert_eq!(std::fs::read(&secret).unwrap(), b"wallet-secret");
        let allowed = sandboxed_cat(&rendered, &defines, &note);
        assert!(
            allowed.status.success(),
            "ElastOS/System/note.txt must stay readable: {} {}",
            String::from_utf8_lossy(&allowed.stderr),
            String::from_utf8_lossy(&allowed.stdout)
        );
        assert_eq!(allowed.stdout, b"readable");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn localhost_seatbelt_creates_a_missing_wallet_directory_and_denies_it() {
        use std::os::unix::fs::PermissionsExt;
        let held = real_data_dir();
        let data = std::fs::canonicalize(held.path()).unwrap();
        let note_dir = data.join("ElastOS/System");
        std::fs::create_dir_all(&note_dir).unwrap();
        let note = note_dir.join("note.txt");
        std::fs::write(&note, b"readable").unwrap();
        let wallet = super::localhost_wallet_dir(&data);
        assert!(!wallet.exists(), "the row starts with no wallet directory");
        let created = super::ensure_localhost_wallet_dir(&data).unwrap();
        assert_eq!(created, wallet);
        let meta = std::fs::symlink_metadata(&wallet).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        let secret = wallet.join("wallet-key.hex");
        std::fs::write(&secret, b"wallet-secret").unwrap();
        let rendered = render("localhost-provider", &data, Path::new(EXE), 5).unwrap();
        let defines = seatbelt_defines(&rendered, &data, &wallet);
        let denied = sandboxed_cat(&rendered, &defines, &secret);
        assert!(
            !denied.status.success(),
            "a created wallet directory stayed readable"
        );
        let allowed = sandboxed_cat(&rendered, &defines, &note);
        assert!(
            allowed.status.success(),
            "ElastOS/System/note.txt must stay readable: {}",
            String::from_utf8_lossy(&allowed.stderr)
        );
        let launcher = include_str!("os_entry.rs");
        assert!(
            launcher.contains("ensure_localhost_wallet_dir"),
            "deleting the macOS launch call leaves a missing wallet path able to abort sandbox-exec"
        );
    }

    #[test]
    fn a_root_that_is_a_symlink_to_data_dir_or_to_data_dir_identity_is_refused_at_render() {
        let providers: &[(&str, &str)] = &[
            ("localhost-provider", "ElastOS"),
            ("object-provider", "Users"),
            ("chain-provider", "chain-provider"),
        ];
        for (component, root_name) in providers {
            for to_identity in [false, true] {
                let held = real_data_dir();
                let data = held.path();
                std::fs::create_dir(data.join("identity")).expect("identity");
                let root = data.join(root_name);
                std::fs::remove_dir(&root).expect(root_name);
                let target = if to_identity {
                    data.join("identity")
                } else {
                    data.to_path_buf()
                };
                std::os::unix::fs::symlink(&target, &root).expect("symlink");
                let error = render(component, data, Path::new(EXE), 5)
                    .expect_err("a symlinked root must be refused at render");
                assert!(
                    error.contains(root_name) && error.contains("is a symlink"),
                    "{component} to_identity={to_identity}: {error}"
                );
            }
        }
    }

    fn old_home(parent: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let data = parent.join("data");
        std::fs::create_dir_all(data.join("ElastOS")).unwrap();
        for relative in [
            "ElastOS/kept.txt",
            "ElastOS/System/kept.txt",
            "chain-provider/kept.txt",
        ] {
            let path = data.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"kept-from-the-old-home").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        assert!(
            !data.join("UsersAI").exists(),
            "an old home has no UsersAI yet"
        );
        assert!(!data
            .join("capsules/localhost-provider/capsule.json")
            .exists());
        elastos_common::localhost::ensure_file_backed_roots(&data).unwrap();
        assert!(
            data.join("UsersAI").is_dir(),
            "Home creates the missing root"
        );
        data
    }

    fn assert_old_home_fenced(data: &std::path::Path) {
        use std::os::unix::fs::MetadataExt;
        for key in ["localhost-provider", "object-provider", "chain-provider"] {
            let rendered = render(key, data, Path::new(EXE), 5)
                .unwrap_or_else(|err| panic!("{key} at {}: {err}", data.display()));
            let file = match key {
                "chain-provider" => data.join("chain-provider/kept.txt"),
                "object-provider" => data.join("ElastOS/System/kept.txt"),
                _ => data.join("ElastOS/kept.txt"),
            };
            assert!(
                rendered
                    .landlock
                    .iter()
                    .any(|rule| file.starts_with(&rule.1) && rule.1 != data),
                "{key} plan does not cover {} in {:?}",
                file.display(),
                rendered.landlock
            );
        }
        for relative in [
            "ElastOS/kept.txt",
            "ElastOS/System/kept.txt",
            "chain-provider/kept.txt",
        ] {
            let path = data.join(relative);
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert_eq!(meta.mode() & 0o777, 0o640, "{}", path.display());
            assert_eq!(meta.uid(), super::current_user(), "{relative}");
            assert_eq!(std::fs::read(&path).unwrap(), b"kept-from-the-old-home");
        }
    }

    #[test]
    fn an_updated_home_fences_helpers_and_keeps_existing_files() {
        let held = tempfile::tempdir().unwrap();
        let data = old_home(held.path());
        assert_old_home_fenced(&data);

        let link_hold = tempfile::tempdir().unwrap();
        let link = link_hold.path().join("home");
        std::os::unix::fs::symlink(&data, &link).unwrap();
        assert_old_home_fenced(&link);

        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let tmp_data = old_home(tmp.path());
        let canonical = std::fs::canonicalize(&tmp_data).unwrap();
        assert!(
            canonical.starts_with("/tmp") || canonical.starts_with("/private/tmp"),
            "{}",
            canonical.display()
        );
        assert_old_home_fenced(&tmp_data);
    }

    /// A second writable volume. `cargo test` lists this ignored. Running it
    /// with `--ignored` fences that volume, or fails when the machine has none.
    /// `test-elastos` does not pass `--ignored`, and no CI job has a second
    /// volume, so this test stays unproved. The device comparison is
    /// `a_rendered_plan_with_a_changed_root_dev_is_refused`, which changes
    /// `root_dev` in a rendered plan and does not mount a volume.
    #[test]
    #[ignore = "needs a second writable volume; test-elastos lists this ignored and does not run it"]
    fn an_updated_home_on_another_volume_is_fenced() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root_dev = std::fs::metadata("/").unwrap().dev();
        let mut other = None;
        for mount in ["/dev/shm", "/Volumes", "/mnt", "/media"] {
            let mut candidates = vec![std::path::PathBuf::from(mount)];
            if let Ok(entries) = std::fs::read_dir(mount) {
                candidates.extend(entries.flatten().map(|entry| entry.path()));
            }
            for path in candidates {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if !meta.is_dir() || meta.dev() == root_dev {
                    continue;
                }
                let Ok(dir) = tempfile::tempdir_in(&path) else {
                    continue;
                };
                let probe = dir.path().join("mode-probe");
                if std::fs::write(&probe, b"mode").is_err() {
                    continue;
                }
                if std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o640)).is_err()
                {
                    continue;
                }
                let Ok(probed) = std::fs::symlink_metadata(&probe) else {
                    continue;
                };
                if probed.mode() & 0o777 != 0o640 {
                    continue;
                }
                eprintln!("other-volume {}", path.display());
                other = Some(dir);
                break;
            }
            if other.is_some() {
                break;
            }
        }
        let Some(dir) = other else {
            eprintln!("other-volume none");
            panic!("no second writable volume that keeps unix mode 0640; this test fails instead of passing");
        };
        let data = old_home(dir.path());
        let dev = std::fs::metadata(&data).unwrap().dev();
        assert_ne!(dev, root_dev, "the other volume is the boot volume");
        assert_old_home_fenced(&data);
        eprintln!("other-volume used {}", data.display());
    }

    #[test]
    fn a_missing_root_names_itself_and_what_to_do() {
        let held = real_data_dir();
        std::fs::remove_dir(held.path().join("UsersAI")).unwrap();
        let error = render("localhost-provider", held.path(), Path::new(EXE), 5)
            .expect_err("a missing root is refused");
        assert!(error.contains("UsersAI"), "{error}");
        assert!(
            error.contains("Create a directory named UsersAI"),
            "{error}"
        );
        assert!(error.contains("that you own"), "{error}");
        assert!(error.contains("start Home again"), "{error}");
    }

    #[test]
    fn a_root_that_is_not_a_directory_names_itself_and_what_to_do() {
        let held = real_data_dir();
        let root = held.path().join("Users");
        std::fs::remove_dir(&root).unwrap();
        std::fs::write(&root, b"not-a-directory").unwrap();
        let error = render("object-provider", held.path(), Path::new(EXE), 5)
            .expect_err("a file in place of a root is refused");
        assert!(error.contains("Users"), "{error}");
        assert!(
            error.contains("Replace it with a directory you own"),
            "{error}"
        );
        assert!(error.contains("start Home again"), "{error}");
    }

    #[test]
    fn a_root_owned_by_someone_else_names_itself_and_what_to_do() {
        use std::os::unix::fs::MetadataExt;
        let uid = super::current_user();
        let mut found = None;
        for (parent, name) in [
            ("/usr", "bin"),
            ("/usr", "lib"),
            ("/private", "etc"),
            ("/", "usr"),
        ] {
            let path = std::path::Path::new(parent).join(name);
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() == uid {
                continue;
            }
            found = Some((parent, name, path));
            break;
        }
        let (parent, name, path) =
            found.expect("this machine has no directory owned by another user");
        let error = super::require_real_root(
            std::path::Path::new(parent),
            name,
            &path,
            super::Placement::Child,
        )
        .expect_err("a root owned by someone else is refused");
        assert!(error.contains(name), "{error}");
        assert!(error.contains("not owned by the current user"), "{error}");
        assert!(
            error.contains(&format!("Give {name} to this user")),
            "{error}"
        );
        assert!(error.contains("start Home again"), "{error}");
    }

    /// A writable root under the data directory and a read-only root outside
    /// it, such as a site root. Each has an undeclared sibling beside it.
    struct Declared {
        _held: tempfile::TempDir,
        data: PathBuf,
        repo: PathBuf,
        site: PathBuf,
        repo_sibling: PathBuf,
        site_sibling: PathBuf,
    }

    fn declared_home() -> Declared {
        let held = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(held.path()).unwrap();
        let data = top.join("data");
        std::fs::create_dir_all(data.join("chain-provider")).unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"device-key").unwrap();
        let home = Declared {
            repo: data.join("ipfs-repo"),
            repo_sibling: data.join("ipfs-other"),
            site: top.join("site"),
            site_sibling: top.join("site-other"),
            data,
            _held: held,
        };
        for dir in [
            &home.repo,
            &home.repo_sibling,
            &home.site,
            &home.site_sibling,
        ] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("file.txt"), b"declared-test").unwrap();
        }
        home
    }

    fn declared_roots(home: &Declared) -> Vec<super::DeclaredRoot> {
        vec![
            super::DeclaredRoot {
                param: "IpfsRepo",
                path: home.repo.clone(),
                write: true,
            },
            super::DeclaredRoot {
                param: "SiteRoot",
                path: home.site.clone(),
                write: false,
            },
        ]
    }

    fn render_declared(
        home: &Declared,
        declared: &[super::DeclaredRoot],
    ) -> Result<(super::HelperConfinement, super::super::landlock_plan::Plan), String> {
        let provider = super::super::rights_table::RuntimeProviderId::Chain;
        let admitted = super::super::rights::admit_runtime_grant(provider);
        super::render_declared_with_plan(
            provider,
            &admitted,
            &home.data,
            declared,
            Path::new(EXE),
            5,
        )
    }

    /// Slice 5 acceptance. Each named root is in the plan once, bound to the
    /// device and inode of the directory checked, with read-only or
    /// read-write rights on both OS arms. No rule reaches an undeclared
    /// sibling, and a directory swapped in at a root's name fails the identity
    /// check both launchers run before the child starts.
    #[test]
    fn declared_roots_are_identity_bound_and_undeclared_siblings_stay_outside() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        let home = declared_home();
        let (confinement, plan) = render_declared(&home, &declared_roots(&home)).unwrap();
        let writable = plan.rules[0].2;
        for (param, path, write) in [
            ("IpfsRepo", &home.repo, true),
            ("SiteRoot", &home.site, false),
        ] {
            let index = plan
                .rules
                .iter()
                .position(|rule| rule.0 == param)
                .unwrap_or_else(|| panic!("{param} is not in the plan"));
            assert!(index < plan.root_dev.len(), "{param} has no identity");
            assert_eq!(&plan.rules[index].1, path, "{param} path");
            let meta = std::fs::metadata(path).unwrap();
            assert_eq!(
                (plan.root_dev[index], plan.root_ino[index]),
                (meta.dev(), meta.ino()),
                "{param} is bound to the directory checked"
            );
            // Landlock READ_FILE | READ_DIR for a read-only root.
            let mask = if write { writable } else { 4 | 8 };
            assert_eq!(plan.rules[index].2, mask, "{param} Landlock rights");
            let rights = if write {
                "file-read* file-write*"
            } else {
                "file-read*"
            };
            assert!(
                confinement
                    .seatbelt
                    .contains(&format!("(allow {rights} (subpath (param \"{param}\")))")),
                "{param} Seatbelt rights: {}",
                confinement.seatbelt
            );
        }
        let roots: Vec<&str> = plan
            .rules
            .iter()
            .filter(|rule| {
                !matches!(
                    rule.0,
                    "PROVIDER_EXECUTABLE" | "LANDLOCK_LOADER_PATHS" | "READ_ONLY_FILE"
                )
            })
            .map(|rule| rule.0)
            .collect();
        assert_eq!(roots, ["chain-provider", "IpfsRepo", "SiteRoot"]);
        assert_eq!(plan.root_dev.len(), roots.len());
        let subpaths: Vec<&str> = confinement
            .seatbelt
            .lines()
            .filter(|line| line.contains("(subpath (param"))
            .filter_map(|line| quoted(line, "(param \""))
            .collect();
        assert_eq!(subpaths, roots, "Seatbelt grants only the declared roots");
        let key = home.data.join("identity/device.key");
        for outside in [&home.repo_sibling, &home.site_sibling, &home.data, &key] {
            for rule in &plan.rules {
                assert!(
                    !reaches(&rule.1, outside),
                    "{} at {} reaches {}",
                    rule.0,
                    rule.1.display(),
                    outside.display()
                );
            }
        }
        let index = plan
            .rules
            .iter()
            .position(|rule| rule.0 == "IpfsRepo")
            .unwrap();
        let name = std::ffi::CString::new(home.repo.as_os_str().as_bytes()).unwrap();
        let pinned = |dev, ino| {
            super::super::root_pin::open_pinned_directory(
                &name,
                super::super::root_pin::DIRECTORY_OPEN_FLAGS,
                dev,
                ino,
            )
        };
        assert!(pinned(plan.root_dev[index], plan.root_ino[index]).is_ok());
        std::fs::rename(&home.repo, home.data.join("ipfs-aside")).unwrap();
        std::fs::create_dir(&home.repo).unwrap();
        assert!(
            pinned(plan.root_dev[index], plan.root_ino[index]).is_err(),
            "a directory swapped in at IpfsRepo's name passed the identity check"
        );
    }

    #[test]
    fn a_declared_root_at_or_above_the_data_directory_or_in_identity_is_refused() {
        let home = declared_home();
        let top = home.data.parent().unwrap().to_path_buf();
        let link = top.join("repo-link");
        std::os::unix::fs::symlink(&home.repo, &link).unwrap();
        let inside_identity = home.data.join("identity/peers");
        std::fs::create_dir(&inside_identity).unwrap();
        let cases: Vec<(&'static str, PathBuf, &str)> = vec![
            ("Whole", home.data.clone(), "reaches identity/device.key"),
            ("Above", top.clone(), "reaches identity/device.key"),
            (
                "Ident",
                home.data.join("identity"),
                "reaches identity/device.key",
            ),
            ("InIdent", inside_identity, "is in identity"),
            ("Link", link, "is a symlink"),
            ("Missing", top.join("absent"), "is missing"),
            ("Relative", PathBuf::from("site"), "not an absolute path"),
            ("chain-provider", home.site.clone(), "names a root twice"),
            (
                "PROVIDER_EXECUTABLE",
                home.site.clone(),
                "cannot be a Seatbelt",
            ),
            ("ELASTOS_WALLET", home.site.clone(), "cannot be a Seatbelt"),
            ("META_0", home.site.clone(), "cannot be a Seatbelt"),
            ("Bad/Name", home.site.clone(), "cannot be a Seatbelt"),
        ];
        for (param, path, expected) in cases {
            let declared = [super::DeclaredRoot {
                param,
                path,
                write: false,
            }];
            let error =
                render_declared(&home, &declared).expect_err(&format!("{param} must be refused"));
            assert!(error.contains(expected), "{param}: {error}");
        }
    }

    /// A refusal's remedy names where the directory belongs: a declared root
    /// names its own path, a fixed root names the data directory.
    #[test]
    fn refusal_remedies_name_where_the_root_belongs() {
        let home = declared_home();
        let top = home.data.parent().unwrap().to_path_buf();
        let missing = top.join("absent-site");
        let error =
            super::require_real_root(&home.data, "SiteRoot", &missing, super::Placement::Declared)
                .expect_err("a missing declared root is refused");
        assert!(
            error.contains(&format!("at {}", missing.display())),
            "{error}"
        );
        assert!(!error.contains("in the data directory"), "{error}");
        let file = top.join("site-file");
        std::fs::write(&file, b"x").unwrap();
        let error =
            super::require_real_root(&home.data, "SiteRoot", &file, super::Placement::Declared)
                .expect_err("a declared root that is a file is refused");
        assert!(error.contains(&format!("at {}", file.display())), "{error}");
        let fixed = home.data.join("NotThere");
        let error =
            super::require_real_root(&home.data, "NotThere", &fixed, super::Placement::Child)
                .expect_err("a missing fixed root is refused");
        assert!(error.contains("in the data directory"), "{error}");
    }

    /// The macOS arm: Seatbelt with the rendered profile reads both declared
    /// roots, writes only the writable one, and denies each sibling and the
    /// device key.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_seatbelt_reaches_declared_roots_and_denies_their_siblings() {
        let home = declared_home();
        let (confinement, plan) = render_declared(&home, &declared_roots(&home)).unwrap();
        let run = |executable: &str, target: &Path| {
            let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
            command.arg("-p").arg(&confinement.seatbelt);
            for rule in plan.rules.iter().take(plan.root_dev.len()) {
                command
                    .arg("-D")
                    .arg(format!("{}={}", rule.0, rule.1.display()));
            }
            for (index, path) in confinement.metadata.iter().enumerate() {
                command
                    .arg("-D")
                    .arg(format!("META_{index}={}", path.display()));
            }
            command
                .arg("-D")
                .arg(format!("PROVIDER_EXECUTABLE={executable}"))
                .arg(executable)
                .arg(target)
                .output()
                .expect("sandbox-exec")
                .status
                .success()
        };
        assert!(run("/bin/cat", &home.repo.join("file.txt")));
        assert!(run("/bin/cat", &home.site.join("file.txt")));
        for denied in [
            home.repo_sibling.join("file.txt"),
            home.site_sibling.join("file.txt"),
            home.data.join("identity/device.key"),
        ] {
            assert!(
                !run("/bin/cat", &denied),
                "{} was readable",
                denied.display()
            );
        }
        assert!(run("/usr/bin/touch", &home.repo.join("new.txt")));
        assert!(!run("/usr/bin/touch", &home.site.join("new.txt")));
        assert!(!home.site.join("new.txt").exists(), "SiteRoot is read-only");
    }
    #[test]
    fn exec_only_declared_roots_have_no_storage_metadata() {
        use super::super::{rights, rights_table};
        let provider = rights_table::RuntimeProviderId::Localhost;
        let row = rights_table::RIGHTS
            .iter()
            .find(|row| row.id == "bound-executable")
            .unwrap();
        let authority = serde_json::from_value(serde_json::json!({
            "reason": "runtime grant",
            "capabilities": [],
            "audit_events": [],
            "rights": [{ "id": row.id, "rules": row.rules }]
        }))
        .unwrap();
        let admitted = rights::check_rights_against_runtime_templates(
            provider,
            &authority,
            rights_table::RIGHTS,
        )
        .unwrap();
        let data = tempfile::tempdir().unwrap();
        let roots = [super::DeclaredRoot {
            param: "Ungranted",
            path: data.path().join("ungranted"),
            write: true,
        }];
        let (confinement, plan) = super::render_declared_with_helpers_and_plan(
            provider,
            &admitted,
            data.path(),
            &roots,
            Path::new(EXE),
            5,
            &super::super::child::Declared::default(),
        )
        .unwrap();
        assert!(confinement.metadata.is_empty());
        assert!(!confinement.seatbelt.contains("META_"));
        assert!(!confinement.seatbelt.contains("subpath"));
        assert!(plan.root_dev.is_empty());
    }

    #[test]
    fn media_manifest_and_plan_are_explicit() {
        let provider = super::super::rights_table::RuntimeProviderId::path_allow("media-provider")
            .expect("media has a declared plan identity");
        assert!(
            super::super::rights_table::RuntimeProviderId::from_component_key("media-provider")
                .is_none()
        );
        let admitted = super::super::rights::admit_committed(provider);
        assert!(admitted.admits("storage") && admitted.admits("bound-executable"));
    }

    #[test]
    fn media_real_os_plan() {
        media_probe(true);
    }

    #[test]
    fn media_plan_contract() {
        media_probe(false);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn media_held_helper_refuses_nonexecutable_and_fifo() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("helper");
        std::fs::write(&helper, b"helper").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            super::hold_macos_helper(&helper).unwrap_err(),
            "provider plan refused: helper has no execute bit"
        );
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (held, _, _) = super::hold_macos_helper(&helper).unwrap();
        use std::os::fd::AsRawFd;
        assert_ne!(
            unsafe { libc::fcntl(held.as_raw_fd(), libc::F_GETFL) } & libc::O_NONBLOCK,
            0
        );
        let fifo = temp.path().join("fifo");
        let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o700) }, 0);
        assert_eq!(
            super::hold_macos_helper(&fifo).unwrap_err(),
            "provider plan refused: helper changed during check"
        );
    }

    fn media_probe(enforce: bool) {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        let staging = data.join("media/session/staging");
        let tools = data.join("media/session/tools");
        let other = data.join("media/session/other");
        for dir in [&staging, &tools, &other, &data.join("identity")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let source = data.join("probe.c");
        let probe = data.join("probe");
        std::fs::write(&source, r#"
#include <fcntl.h>
#include <unistd.h>
#include <sys/wait.h>
int main(int n, char **v) {
 if(n==1) { char b; return read(0,&b,1)==0 ? 0 : 118; }
 if(v[1][0]=='x') { int d=open("/dev/null",O_RDONLY|O_CLOEXEC); if(d<0) return 116; int p=fork(),s; if(p==0) { if(dup2(d,0)<0) _exit(117); execl(v[2],v[2],(char*)0); _exit(111); } if(p<0) return 112; waitpid(p,&s,0); return WIFEXITED(s)?WEXITSTATUS(s):113; }
 int f=open(v[2],v[1][0]=='w'?O_WRONLY|O_CREAT:O_RDONLY,0600);
 if(f<0) return 114;
 if(v[1][0]=='w' && write(f,"ok",2)!=2) return 115;
 close(f); return 0;
}
"#).unwrap();
        let mut cc = std::process::Command::new("cc");
        #[cfg(all(target_os = "linux", target_env = "musl"))]
        cc.arg("-static");
        assert!(cc
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .status()
            .unwrap()
            .success());
        for name in ["ffmpeg", "ffprobe", "other"] {
            std::fs::copy(&probe, tools.join(name)).unwrap();
        }
        for path in [
            staging.join("input"),
            other.join("input"),
            data.join("media/session/config.json"),
            data.join("identity/device.key"),
        ] {
            std::fs::write(path, b"fixture").unwrap();
        }
        let provider =
            super::super::rights_table::RuntimeProviderId::path_allow("media-provider").unwrap();
        let admitted = super::super::rights::admit_committed(provider);
        let roots = super::media_declared_roots(&staging);
        let mut declared = super::media_declared_helpers(&tools);
        let build = |d: &super::super::child::Declared| {
            #[cfg(target_os = "linux")]
            {
                use std::os::fd::AsRawFd;
                let file = std::fs::File::open(&probe).unwrap();
                super::super::landlock_plan::with_interpreter_fd(file.as_raw_fd(), || {
                    super::render_declared_with_helpers_and_plan(
                        provider, &admitted, &data, &roots, &probe, 3, d,
                    )
                })
            }
            #[cfg(target_os = "macos")]
            super::render_declared_with_helpers_and_plan(
                provider, &admitted, &data, &roots, &probe, 3, d,
            )
        };
        let (confinement, plan) = build(&declared).unwrap();

        assert!(confinement
            .seatbelt
            .contains("(allow file-read* (literal \"/dev/null\"))"));
        assert!(!confinement
            .seatbelt
            .lines()
            .any(|line| line.contains("file-write") && line.contains("/dev/null")));
        let null_index = plan
            .rules
            .iter()
            .position(|r| r.0 == "READ_ONLY_FILE" && r.1 == Path::new("/dev/null"))
            .unwrap();
        assert_eq!(plan.rules[null_index].2, 4);
        assert_eq!(plan.rules.len(), plan.file_pins.len());
        assert_eq!(plan.rules.len(), plan.held.len());
        assert_eq!(plan.file_pins[null_index], None);
        let null =
            std::fs::File::from(plan.held[null_index].as_ref().unwrap().try_clone().unwrap());
        assert!(null.metadata().unwrap().file_type().is_char_device());

        assert_eq!(plan.root_dev.len(), 1, "media owns only staging");
        assert_eq!(plan.rules[0].1, staging);
        for denied in [
            &other,
            &data.join("media/session/config.json"),
            &data.join("identity/device.key"),
            &tools.join("other"),
        ] {
            assert!(
                plan.rules.iter().all(|r| !denied.starts_with(&r.1)),
                "{} is granted",
                denied.display()
            );
        }
        assert!(confinement.seatbelt.contains("(allow process-fork)"));
        assert!(confinement
            .seatbelt
            .contains("(allow signal (target children))"));
        for ancestor in [
            data.join("media"),
            data.join("media/session"),
            tools.clone(),
        ] {
            assert!(confinement.metadata.contains(&ancestor));
        }
        for helper in &declared.helpers {
            let index = plan
                .rules
                .iter()
                .position(|r| r.0 == "HELPER_EXECUTABLE" && &r.1 == helper)
                .unwrap();
            let file = std::fs::File::from(
                plan.held[index]
                    .as_ref()
                    .expect("held helper")
                    .try_clone()
                    .unwrap(),
            );
            let actual = file.metadata().unwrap();
            let named = std::fs::metadata(helper).unwrap();
            assert_eq!((actual.dev(), actual.ino()), (named.dev(), named.ino()));
            assert_eq!(plan.rules[index].2, super::super::landlock_plan::BINARY);
            assert!(!confinement
                .seatbelt
                .contains(&format!("(subpath \"{}\")", helper.display())));
        }
        let meta = std::fs::metadata(&staging).unwrap();
        assert_eq!(
            (plan.root_dev[0], plan.root_ino[0]),
            (meta.dev(), meta.ino())
        );
        #[cfg(target_os = "macos")]
        let run = |mode: &str, path: &Path| {
            let mut cmd = std::process::Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-p").arg(&confinement.seatbelt);
            for rule in plan.rules.iter().take(plan.root_dev.len()) {
                cmd.arg("-D")
                    .arg(format!("{}={}", rule.0, rule.1.display()));
            }
            for (i, path) in confinement.metadata.iter().enumerate() {
                cmd.arg("-D").arg(format!("META_{i}={}", path.display()));
            }
            let output = cmd
                .arg("-D")
                .arg(format!("PROVIDER_EXECUTABLE={}", probe.display()))
                .arg(&probe)
                .arg(mode)
                .arg(path)
                .output()
                .unwrap();
            if !output.stderr.is_empty() {
                eprintln!("{}", String::from_utf8_lossy(&output.stderr));
            }
            output.status.code()
        };
        #[cfg(target_os = "linux")]
        let run = |mode: &str, path: &Path| linux_media_probe(&plan, &probe, mode, path);
        #[cfg(target_os = "linux")]
        assert!(confinement.seatbelt.contains("process-fork"));
        if enforce {
            assert_eq!(run("r", Path::new("/dev/null")), Some(0));
            assert_eq!(run("w", Path::new("/dev/null")), Some(114));
            assert_eq!(run("r", &staging.join("input")), Some(0));
            assert_eq!(run("w", &staging.join("output")), Some(0));
            for name in ["ffmpeg", "ffprobe"] {
                assert_eq!(run("x", &tools.join(name)), Some(0));
            }
            for denied in [
                other.join("input"),
                data.join("media/session/config.json"),
                data.join("identity/device.key"),
            ] {
                assert_eq!(
                    run("r", &denied),
                    Some(114),
                    "{} readable",
                    denied.display()
                );
                assert_eq!(
                    run("w", &denied),
                    Some(114),
                    "{} writable",
                    denied.display()
                );
            }
            assert_eq!(run("x", &tools.join("other")), Some(111));
        }
        declared.tcp_connect.push(12345);
        assert!(build(&declared).is_err());
        declared.tcp_connect.clear();
        std::fs::set_permissions(
            data.join("identity/device.key"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let link = data.join("staging-link");
        std::os::unix::fs::symlink(&staging, &link).unwrap();
        let bad_root = [super::DeclaredRoot {
            path: link,
            ..roots[0].clone()
        }];
        assert!(super::render_declared_with_helpers_and_plan(
            provider, &admitted, &data, &bad_root, &probe, 3, &declared
        )
        .is_err());

        for bad in [
            data.join("identity/device.key"),
            tools.join("link"),
            tools.join("plain"),
        ] {
            if bad.ends_with("link") {
                std::os::unix::fs::symlink(tools.join("ffmpeg"), &bad).unwrap();
            }
            if bad.ends_with("plain") {
                std::fs::write(&bad, b"plain").unwrap();
                std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            declared.helpers = vec![bad];
            assert!(build(&declared).is_err());
        }
        let name = std::ffi::CString::new(staging.to_str().unwrap()).unwrap();
        std::fs::rename(&staging, data.join("old-staging")).unwrap();
        std::fs::create_dir(&staging).unwrap();
        assert!(super::super::root_pin::open_pinned_directory(
            &name,
            super::super::root_pin::DIRECTORY_OPEN_FLAGS,
            meta.dev(),
            meta.ino()
        )
        .is_err());
    }

    #[cfg(target_os = "linux")]
    fn linux_media_probe(
        plan: &super::super::landlock_plan::Plan,
        probe: &Path,
        mode: &str,
        path: &Path,
    ) -> Option<i32> {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        // The same path-beneath ABI as the installer, with the plan's held descriptors.
        let mut cmd = std::process::Command::new(probe);
        cmd.arg(mode).arg(path);
        let handled = plan.handled;
        let rules: Vec<_> = plan
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (
                    r.2,
                    plan.held[i]
                        .as_ref()
                        .expect("held plan rule")
                        .try_clone()
                        .unwrap(),
                )
            })
            .collect();
        unsafe {
            cmd.pre_exec(move || {
                #[repr(C)]
                struct Rules {
                    fs: u64,
                }
                #[repr(C, packed)]
                struct Rule {
                    access: u64,
                    fd: i32,
                }
                let attr = Rules { fs: handled };
                let fd = libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    &attr,
                    std::mem::size_of::<Rules>(),
                    0,
                ) as i32;
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                for (access, held) in &rules {
                    let attr = Rule {
                        access: *access,
                        fd: held.as_raw_fd(),
                    };
                    if libc::syscall(libc::SYS_landlock_add_rule, fd, 1, &attr, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::syscall(libc::SYS_landlock_restrict_self, fd, 0) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(fd);
                Ok(())
            });
        }
        cmd.status().expect("Landlock attached").code()
    }
}
