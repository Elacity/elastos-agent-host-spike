//! Engine-only plan construction. Runtime supplies the selected offer's weight.
//! The checked child installs this plan independently of provider storage.
use super::rights::{admit_engine, AdmittedRights};
use elastos_common::ProviderAuthority;
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

pub struct EngineInputs {
    pub copy: PathBuf,
    pub lib_dir: PathBuf,
    pub weight: PathBuf,
    pub bind_dir: PathBuf,
    pub netns: Netns,
    pub graphics: Option<Graphics>,
}

/// One start's own folder for the graphics code that macOS compiles for the engine.
#[derive(Clone, Debug)]
pub struct Graphics {
    pub dir: PathBuf,
    /// This start only makes that code. It gets no model file and no socket.
    pub making: bool,
}

impl Graphics {
    /// macOS keeps the compiled code in this folder of `dir`, and nothing else.
    pub const FOLDER: &'static str = "com.apple.metal";
}

/// Linux policy for the engine's private network namespace. Abstract Unix
/// sockets are per namespace, so the namespace is what keeps them from the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Netns {
    /// Tests only: the child takes the host's EPERM answer without asking
    /// the kernel. Production builds carry no such switch.
    pub deny_for_test: NetnsTestHook,
    #[cfg(test)]
    pub skip_unshare_for_test: bool,
}

#[cfg(test)]
pub type NetnsTestHook = bool;
#[cfg(not(test))]
pub type NetnsTestHook = ();

impl Netns {
    /// Tests inject the host EPERM answer. Production carries no such switch.
    #[cfg(test)]
    pub fn denied_for_test(self) -> bool {
        self.deny_for_test
    }

    /// Tests inject the host EPERM answer. Production carries no such switch.
    #[cfg(not(test))]
    pub fn denied_for_test(self) -> bool {
        let () = self.deny_for_test;
        false
    }

    /// `Some(EPERM)` refuses before unshare. `Some(0)` skips unshare so the
    /// parent can reject a shared namespace. `None` asks the kernel.
    pub fn test_override(self) -> Option<i32> {
        if self.denied_for_test() {
            return Some(libc::EPERM);
        }
        self.skip_unshare_override()
    }

    #[cfg(test)]
    fn skip_unshare_override(self) -> Option<i32> {
        if self.skip_unshare_for_test {
            Some(0)
        } else {
            None
        }
    }

    #[cfg(not(test))]
    fn skip_unshare_override(self) -> Option<i32> {
        let () = self.deny_for_test;
        None
    }
}

/// What Runtime observed of a started engine's network namespace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetworkIsolation {
    /// No namespace arm on this launch: the OS profile governs its sockets.
    #[default]
    NotApplicable,
    /// The engine is alone in its own network namespace.
    Private,
}

/// Whether a start was refused because this host gives no private namespace.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn host_gives_no_namespace(reason: &str) -> bool {
    reason.contains(NETWORK_ISOLATION_UNAVAILABLE)
        || reason.contains("namespace could not be created")
        || reason.contains("namespace id maps could not be written")
}

/// The named refusal when the host forbids the engine's private namespace.
pub const NETWORK_ISOLATION_UNAVAILABLE: &str = "engine network isolation unavailable on this host";

/// Linux permission failures are classified after the namespace attempt.
/// Each sentence keeps the private-namespace phrase and the id-map phrase, so
/// one refusal satisfies both the namespace requirement and the host classification.
#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
pub const APPARMOR_USERNS_REFUSAL: &str = "engine start refused: this Linux blocks unprivileged user namespaces (Ubuntu 24.04 AppArmor restriction); engine network isolation unavailable on this host; namespace id maps are refused; see docs/MODEL_PROVIDER.md for the sysctl or Runtime AppArmor profile fix";
#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
pub const USERNS_REFUSAL: &str = "engine start refused: this Linux blocks unprivileged user namespaces; engine network isolation unavailable on this host; namespace id maps are refused; see docs/MODEL_PROVIDER.md for how to allow ElastOS";

/// Hash-verified descriptors and receipt-admitted names; aliases share one copy.
pub(super) struct StagedLibraries {
    pub files: Vec<(fs::File, String)>,
    pub entries: Vec<(String, usize)>,
}

/// Render the checked executable and its locked private directory for both launch arms.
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
pub(super) fn with_copy(
    inputs: &EngineInputs,
    binary: &Path,
    lib_dir: &Path,
    staged: &StagedLibraries,
) -> Result<EngineInputs, String> {
    use super::checked_executable::digest_of;
    use elastos_common::program_copy::copy_program;
    use std::io::{Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let mut copies = std::collections::BTreeMap::new();
    for (name, index) in &staged.entries {
        if name.is_empty()
            || matches!(name.as_str(), "." | ".." | "provider" | ".copy-live.lock")
            || name.contains(['/', '\0'])
        {
            return Err("engine start refused: invalid library name".into());
        }
        let dest = lib_dir.join(name);
        if let Some(first) = copies.get(index) {
            fs::hard_link(first, &dest).map_err(|error| error.to_string())?;
        } else {
            let (held, digest) = staged
                .files
                .get(*index)
                .ok_or("engine start refused: library unavailable")?;
            let mut source = held.try_clone().map_err(|error| error.to_string())?;
            source
                .seek(SeekFrom::Start(0))
                .map_err(|error| error.to_string())?;
            let mut copy = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .mode(0o700)
                .open(&dest)
                .map_err(|error| error.to_string())?;
            copy_program(&mut source, &mut copy).map_err(|error| error.to_string())?;
            copy.seek(SeekFrom::Start(0))
                .map_err(|error| error.to_string())?;
            let copied = digest_of(&mut copy).map_err(|error| error.to_string())?;
            if format!("sha256:{}", hex::encode(copied)) != *digest {
                return Err("engine start refused: changed library copy digest".into());
            }
            copies.insert(*index, dest);
        }
    }
    #[cfg(target_os = "macos")]
    elastos_common::first_check::let_macos_check(copies.into_values());
    Ok(EngineInputs {
        copy: binary.into(),
        lib_dir: lib_dir.into(),
        weight: inputs.weight.clone(),
        bind_dir: inputs.bind_dir.clone(),
        netns: inputs.netns,
        graphics: inputs.graphics.clone(),
    })
}

/// One filesystem decision, ready for the later engine installer.
#[derive(Debug, PartialEq, Eq)]
pub struct EnginePathRule {
    pub name: &'static str,
    pub path: PathBuf,
    pub access: u64,
}

/// Validate the final Unix socket in bytes before submitting checked launch work.
pub(super) fn socket_path(bind_dir: &Path) -> Result<PathBuf, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = bind_dir.join("engine.sock");
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err("engine start refused: engine socket path contains NUL".into());
    }
    if bytes.len() >= 104 {
        return Err("engine start refused: engine socket path too long".into());
    }
    Ok(path)
}

/// Whether nobody else can put another folder in the place of one that we make here.
pub(super) fn keeps_an_owned_child(folder: &Path) -> Result<bool, String> {
    // Root-owned sticky ancestors (for example /private/tmp) protect each
    // owned child. Other ancestors must keep writes with their trusted owner.
    for parent in folder.ancestors() {
        let meta = checked_path("ENGINE_BIND parent", parent, true)?;
        let trusted_owner = meta.uid() == 0 || meta.uid() == unsafe { libc::geteuid() };
        let protected = meta.mode() & 0o022 == 0 || (meta.uid() == 0 && meta.mode() & 0o1000 != 0);
        if !trusted_owner || !protected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Create only this engine's bind directory; existing directories pass the same check.
pub fn ensure_bind_dir(path: &Path) -> Result<(), String> {
    socket_path(path)?;
    if !keeps_an_owned_child(path.parent().unwrap_or(path))? {
        return Err("engine start refused: ENGINE_BIND parent requires trusted ownership and protected writes".into());
    }
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(format!("engine start refused: ENGINE_BIND: {err}")),
    }
    let meta = checked_path("ENGINE_BIND", path, true)?;
    if meta.mode() & 0o7777 != 0o700 || meta.uid() != unsafe { libc::geteuid() } {
        return Err("engine start refused: ENGINE_BIND requires owner mode 0700".into());
    }
    Ok(())
}

fn checked_path(name: &str, path: &Path, directory: bool) -> Result<fs::Metadata, String> {
    let refused = || {
        format!(
            "engine start refused: {name} requires a canonical {}",
            if directory {
                "directory"
            } else {
                "regular file"
            }
        )
    };
    let meta = fs::symlink_metadata(path).map_err(|_| refused())?;
    if meta.file_type().is_symlink()
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
        || fs::canonicalize(path).map_err(|_| refused())? != path
    {
        return Err(refused());
    }
    Ok(meta)
}

fn checked_inputs(inputs: &EngineInputs, expected_weight: &Path) -> Result<(), String> {
    if inputs.weight != expected_weight {
        return Err("engine start refused: ENGINE_WEIGHT differs from the selected offer".into());
    }
    checked_path("ENGINE_COPY", &inputs.copy, false)?;
    checked_path("ENGINE_WEIGHT", &inputs.weight, false)?;
    checked_path("ENGINE_LIB_DIR", &inputs.lib_dir, true)?;
    for entry in fs::read_dir(&inputs.lib_dir)
        .map_err(|err| format!("engine start refused: ENGINE_LIB_DIR: {err}"))?
    {
        let entry = entry.map_err(|err| format!("engine start refused: ENGINE_LIB_DIR: {err}"))?;
        checked_path("ENGINE_LIB_DIR copy", &entry.path(), false)?;
    }
    if let Some(Graphics { dir, .. }) = &inputs.graphics {
        for folder in [dir.clone(), dir.join(Graphics::FOLDER)] {
            let meta = checked_path("graphics folder", &folder, true)?;
            if meta.mode() & 0o7777 != 0o700 || meta.uid() != unsafe { libc::geteuid() } {
                return Err(
                    "engine start refused: graphics folder is not the owner's alone".into(),
                );
            }
        }
    }
    ensure_bind_dir(&inputs.bind_dir)
}

fn bindings(inputs: &EngineInputs) -> [(&'static str, &Path); 4] {
    [
        ("ENGINE_COPY", &inputs.copy),
        ("ENGINE_LIB_DIR", &inputs.lib_dir),
        ("ENGINE_WEIGHT", &inputs.weight),
        ("ENGINE_BIND", &inputs.bind_dir),
    ]
}

fn literal(path: &Path) -> Result<String, String> {
    let path = path
        .to_str()
        .filter(|path| !path.contains(['"', '\\', '\n', '\r', '\0']))
        .ok_or("engine start refused: unrepresentable plan path")?;
    Ok(format!("\"{path}\""))
}

fn engine_row(admitted: &AdmittedRights) -> &super::rights_table::RightRow {
    admitted.rows()[0]
}

/// Render the engine row and the baseline measured by the checked-copy spike.
pub fn render_macos(
    authority: &ProviderAuthority,
    inputs: &EngineInputs,
    expected_weight: &Path,
) -> Result<String, String> {
    let admitted = admit_engine(authority)?;
    let provider_rights = super::rights::check_rights_against_runtime_templates(
        super::rights_table::RuntimeProviderId::Model,
        authority,
        super::rights_table::RIGHTS,
    )?;
    checked_inputs(inputs, expected_weight)?;
    let mut lines = vec![
        "(version 1)".into(),
        "(deny default)".into(),
        "(deny network*)".into(),
    ];
    let making = inputs.graphics.as_ref().is_some_and(|kept| kept.making);
    let unmade = |rule: &str| rule.contains("ENGINE_WEIGHT") || rule.contains("ENGINE_SOCKET");
    for rule in engine_row(&admitted).rules {
        if making && unmade(rule) {
            continue;
        }
        let mut rule = (*rule).to_string();
        for (name, path) in bindings(inputs) {
            rule = rule.replace(&format!("(param \"{name}\")"), &literal(path)?);
        }
        rule = rule.replace(
            "(param \"ENGINE_SOCKET\")",
            &literal(&socket_path(&inputs.bind_dir)?)?,
        );
        lines.push(rule);
    }
    // Seatbelt checks accept separately from bind/listen. The engine accepts
    // connections only at the Runtime-owned socket admitted by its engine row.
    if !making {
        lines.push(format!(
            "(allow network-inbound (literal {}))",
            literal(&socket_path(&inputs.bind_dir)?)?
        ));
    }
    if let Some(Graphics { dir, .. }) = &inputs.graphics {
        // macOS names the cache folder by its owner's user ID and asks this service for it.
        // The service answers more than that: the ID of any user number and back, whether a
        // user is in a group, and whether a user may use a service such as ssh. It gives no
        // names, no home folders and no list, and it makes and changes nothing.
        // No way without it was found; docs/MODEL_PROVIDER.md says what was tried.
        // The service that also makes folders stays closed: it would make one with any
        // name the engine asks for.
        let membership = "com.apple.system.opendirectoryd.membership";
        lines.push(format!(
            "(allow mach-lookup (global-name \"{membership}\"))"
        ));
        // The engine may ask whether its own folder is there, and may make, write and remove
        // files in one folder of it. It may not change a mode, a flag or an owner, so Runtime
        // can always remove it.
        let (own, code) = (literal(dir)?, literal(&dir.join(Graphics::FOLDER))?);
        lines.push(format!(
            "(allow file-read-metadata (literal \"/var\") (literal {own}))"
        ));
        lines.push(format!("(allow file-read* file-write-create file-write-data file-write-unlink (subpath {code}))"));
        // The folder itself stays: the engine cannot put a link in its place.
        lines.push(format!(
            "(deny file-write-create file-write-unlink (literal {code}))"
        ));
        // It writes its own files there, and gives no other file a name in it.
        lines.push("(deny file-link file-clone)".into());
    }
    for row in provider_rights
        .rows()
        .iter()
        .filter(|row| row.id == "model-gpu")
    {
        lines.extend(row.rules.iter().map(|rule| (*rule).to_string()));
    }
    lines.extend(
        [
            r#"(allow file-read* (subpath "/usr/lib") (subpath "/System/Library"))"#,
            // dyld reads the root directory before the image starts. The
            // checked-copy spike grants this literal and no path under it.
            r#"(allow file-read-data (literal "/"))"#,
            r#"(allow file-read* file-write-data (literal "/dev/null"))"#,
            r#"(allow file-read* (literal "/dev/urandom"))"#,
            "(allow sysctl-read)",
        ]
        .map(str::to_string),
    );
    let mut ancestors = BTreeSet::new();
    for (_, path) in bindings(inputs) {
        ancestors.extend(path.ancestors().skip(1));
    }
    ancestors.insert(&inputs.bind_dir);
    for ancestor in ancestors {
        lines.push(format!(
            "(allow file-read-metadata (literal {}))",
            literal(ancestor)?
        ));
    }
    Ok(lines.join("\n") + "\n")
}

/// Map only the admitted engine row. Kernel installation belongs to cutover.
pub fn build_landlock(
    authority: &ProviderAuthority,
    inputs: &EngineInputs,
    expected_weight: &Path,
) -> Result<Vec<EnginePathRule>, String> {
    let admitted = admit_engine(authority)?;
    checked_inputs(inputs, expected_weight)?;
    let row = engine_row(&admitted);
    let mut rules = Vec::new();
    for (name, path) in bindings(inputs) {
        let access = match name {
            "ENGINE_COPY" => 1 | 4,            // EXECUTE | READ_FILE
            "ENGINE_LIB_DIR" => 4 | 8,         // READ_FILE | READ_DIR
            "ENGINE_WEIGHT" => 4,              // READ_FILE
            "ENGINE_BIND" => 4 | 2 | (1 << 9), // READ_FILE | WRITE_FILE | MAKE_SOCK
            _ => unreachable!("Runtime-owned engine binding"),
        };
        if name == "ENGINE_BIND"
            || row
                .rules
                .iter()
                .any(|rule| rule.contains(&format!("(param \"{name}\")")))
        {
            rules.push(EnginePathRule {
                name,
                path: path.to_path_buf(),
                access,
            });
        }
    }
    Ok(rules)
}

#[cfg(all(test, not(elastos_unsupported_os_check)))]
#[path = "tests/engine_plan.rs"]
mod tests;
